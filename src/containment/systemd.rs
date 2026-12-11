//! Kernel-enforced containment: the processes of an instance live in a
//! systemd slice of the user's manager, one scope per started command.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use super::{COMPONENT_VAR, Containment, IDENTITY_VAR, Kind, Member, MemoryCoverage, Start};
use crate::Error;

/// Containment by the kernel, through the systemd manager of the user's
/// session. Each command runs in a scope of its own, named for its
/// component, inside a slice named for the identity. A process cannot leave its control group, so
/// no descendant can leave the instance.
///
/// Needs a running systemd user session, of version 254 or newer.
pub struct Systemd;

/// The oldest version of systemd that [`Systemd`] works with.
const OLDEST_VERSION: u32 = 254;

/// True when a systemd manager for the user's session, of a version that
/// [`Systemd`] works with, answers a process that has the environment `env`.
pub(super) fn is_available(env: &BTreeMap<String, String>) -> bool {
    if !cfg!(target_os = "linux") {
        return false;
    }
    let version = run(Command::new("systemctl")
        .args(["--user", "show", "--property=Version", "--value"])
        .env_clear()
        .envs(env));
    let Ok(version) = version else {
        return false;
    };
    // A version reads like `259.9-0ubuntu0.1`.
    let major: String = version.chars().take_while(char::is_ascii_digit).collect();
    major.parse::<u32>().is_ok_and(|major| major >= OLDEST_VERSION)
}

/// How long `start` waits for systemd to move the new process into its scope.
const SCOPE_TIMEOUT: Duration = Duration::from_secs(10);

/// What `start` writes to the gate of a new process that is in its scope.
const GATE_OPEN: u8 = 1;

/// What `start` writes to the gate of a new process that is to end without
/// running its program.
const GATE_SHUT: u8 = 0;

/// How often `start` looks again at where the new process is.
const POLL: Duration = Duration::from_millis(5);

/// Held by `start` from before it creates the gate of a new process until
/// that process has left the gate, so that one process waits at a gate at a
/// time.
///
/// A process at its gate is a copy of this one, and holds every descriptor
/// that was open when it was created, until it becomes its program. Two
/// processes at their gates at once can each hold the writing end of the
/// other's gate. Then neither gate closes when this process dies, and both
/// wait for ever.
static ONE_AT_THE_GATE: Mutex<()> = Mutex::new(());

/// Escapes `text` for use as one part of a unit name. In a slice's name `-`
/// separates the levels of the hierarchy, so `-` is escaped too.
fn escape(text: &str) -> String {
    let mut escaped = String::new();
    for byte in text.bytes() {
        match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_' | b'.' | b':' => {
                escaped.push(byte as char);
            }
            _ => escaped.push_str(&format!("\\x{byte:02x}")),
        }
    }
    escaped
}

/// The name of the slice that holds the instance `identity`.
fn slice_name(identity: &str) -> String {
    format!("berth-{}.slice", escape(identity))
}

/// The name of the scope of the command number `number` of `component`,
/// counted from 1, among the commands of the component that run at one time.
/// The first has the component's name alone.
fn scope_name(identity: &str, component: &str, number: u32) -> String {
    let (identity, component) = (escape(identity), escape(component));
    match number {
        1 => format!("berth-{identity}-{component}.scope"),
        _ => format!("berth-{identity}-{component}-{number}.scope"),
    }
}

/// The component of the scope `unit` of the instance `identity`, or `None`
/// when the unit is not a scope of the instance.
fn component_of_scope(identity: &str, unit: &str) -> Option<String> {
    let rest = unit.strip_prefix(&format!("berth-{}-", escape(identity)))?.strip_suffix(".scope")?;
    // An escaped name holds no `-`, so one separates the name from a number.
    let name = rest.split_once('-').map_or(rest, |(name, _)| name);
    Some(unescape(name))
}

/// Runs `systemctl --user` with `args`, and returns its standard output.
fn systemctl(args: &[&str]) -> Result<String, Error> {
    run(Command::new("systemctl").arg("--user").args(args))
}

fn run(command: &mut Command) -> Result<String, Error> {
    let program = command.get_program().to_string_lossy().into_owned();
    let output = command
        .stdin(Stdio::null())
        .output()
        .map_err(|e| Error::new(format!("cannot run {program}: {e}")))?;
    if !output.status.success() {
        let errors = String::from_utf8_lossy(&output.stderr);
        return Err(Error::new(format!("{program} failed: {}", errors.trim())));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// The inverse of [`escape`].
fn unescape(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut unescaped = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        let hex = bytes[at..]
            .strip_prefix(b"\\x")
            .and_then(|rest| rest.get(..2))
            .and_then(|digits| u8::from_str_radix(std::str::from_utf8(digits).ok()?, 16).ok());
        match hex {
            Some(byte) => {
                unescaped.push(byte);
                at += 4;
            }
            None => {
                unescaped.push(bytes[at]);
                at += 1;
            }
        }
    }
    String::from_utf8_lossy(&unescaped).into_owned()
}

/// The directory of the control group of the unit `unit`, or `None` when the
/// unit has no control group or systemd cannot be asked.
fn cgroup_dir(unit: &str) -> Option<PathBuf> {
    let path = systemctl(&["show", "--property=ControlGroup", "--value", unit]).ok()?;
    let path = path.trim_end_matches('\n');
    if path.is_empty() {
        return None;
    }
    let dir = Path::new("/sys/fs/cgroup").join(path.trim_start_matches('/'));
    dir.is_dir().then_some(dir)
}

/// Lists the processes in the control group at `dir` and in the groups below
/// it. Skips zombies.
fn processes_under(dir: &Path) -> Vec<u32> {
    let mut pids: Vec<u32> = std::fs::read_to_string(dir.join("cgroup.procs"))
        .unwrap_or_default()
        .lines()
        .filter_map(|line| line.parse().ok())
        .filter(|pid| !is_zombie(*pid))
        .collect();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            pids.extend(processes_under(&entry.path()));
        }
    }
    pids
}

fn is_zombie(pid: u32) -> bool {
    // The state is the first field after the parenthesized command name.
    std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
        stat.rsplit_once(')').is_some_and(|(_, rest)| rest.trim_start().starts_with('Z'))
    })
}

/// The directory of the control group of the slice of the instance
/// `identity`, or `None` when the slice does not exist or systemd cannot be
/// asked.
pub(super) fn slice_dir(identity: &str) -> Option<PathBuf> {
    cgroup_dir(&slice_name(identity))
}

/// Lists the processes in the slice of the instance `identity`, whose control
/// group is at `slice`, each with the component of its scope.
pub(super) fn slice_members(identity: &str, slice: &Path) -> Vec<Member> {
    let mut members = Vec::new();
    for (name, dir) in directories_in(slice) {
        let component = component_of_scope(identity, &name);
        for pid in processes_under(&dir) {
            members.push(Member { pid, component: component.clone() });
        }
    }
    members
}

/// The directories in `dir`, each with its name.
fn directories_in(dir: &Path) -> Vec<(String, PathBuf)> {
    let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
    entries
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .map(|entry| (entry.file_name().to_string_lossy().into_owned(), entry.path()))
        .collect()
}

/// Removes the units that the stopped processes of the instance `identity`
/// leave behind: the scopes of `component`, or the whole slice when
/// `component` is `None`. `slice` is the control group of the slice. Leaves
/// alone a unit that still holds a process. Does nothing when systemd cannot
/// be asked.
pub(super) fn remove_empty_units(identity: &str, slice: &Path, component: Option<&str>) {
    let Some(component) = component else {
        return remove_if_empty(&slice_name(identity));
    };
    // The first scope can outlast its control group for a moment.
    let mut scopes = vec![scope_name(identity, component, 1)];
    for (name, _) in directories_in(slice) {
        if component_of_scope(identity, &name).as_deref() == Some(component) && !scopes.contains(&name) {
            scopes.push(name);
        }
    }
    scopes.iter().for_each(|scope| remove_if_empty(scope));
}

fn remove_if_empty(unit: &str) {
    if cgroup_dir(unit).is_none_or(|dir| processes_under(&dir).is_empty()) {
        let _ = systemctl(&["stop", unit]);
    }
}

/// The most commands of one component that can run at one time.
const MOST_SCOPES: u32 = 64;

/// Asks systemd to create a scope in `slice` around the process `pid`, and
/// returns once the process is in the scope. The scope is the first of the
/// scopes of `component` that holds no process.
fn move_into_scope(pid: u32, slice: &str, identity: &str, component: &str) -> Result<(), Error> {
    let create = |scope: &str| run(Command::new("busctl").args([
        "--user",
        "call",
        "org.freedesktop.systemd1",
        "/org/freedesktop/systemd1",
        "org.freedesktop.systemd1.Manager",
        "StartTransientUnit",
        "ssa(sv)a(sa(sv))",
        scope,
        "fail",
        "3",
        "PIDs",
        "au",
        "1",
        &pid.to_string(),
        "Slice",
        "s",
        slice,
        // Without this, a scope whose process was killed for its memory use
        // stays behind as a failed unit, and its name cannot be used again.
        "CollectMode",
        "s",
        "inactive-or-failed",
        "0",
    ]));
    let holds_a_process =
        |scope: &str| cgroup_dir(scope).is_some_and(|dir| !processes_under(&dir).is_empty());
    let mut number = 1;
    let scope = loop {
        let scope = scope_name(identity, component, number);
        if create(&scope).is_ok() {
            break scope;
        }
        if holds_a_process(&scope) && number < MOST_SCOPES {
            // Another command of the component runs in this scope.
            number += 1;
            continue;
        }
        // A scope whose processes are gone can outlast them for a moment,
        // and holds the name meanwhile.
        remove_if_empty(&scope);
        create(&scope)?;
        break scope;
    };
    let scope = scope.as_str();
    // The call returns when systemd has queued the job, which is before the
    // process moves.
    let expected = format!("/{slice}/{scope}");
    let deadline = Instant::now() + SCOPE_TIMEOUT;
    loop {
        let cgroup = std::fs::read_to_string(format!("/proc/{pid}/cgroup")).unwrap_or_default();
        if cgroup.lines().any(|line| line.ends_with(&expected)) {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(Error::new(format!("systemd did not move process {pid} into {scope}")));
        }
        std::thread::sleep(POLL);
    }
}

impl Containment for Systemd {
    fn start(&self, start: &Start) -> Result<u32, Error> {
        let fail = |reason: &dyn std::fmt::Display| {
            Error::new(format!("cannot start {}: {reason}", start.component))
        };
        let (program, args) =
            start.command.split_first().ok_or_else(|| fail(&"the command is empty"))?;
        let log = super::open_log(start)
            .map_err(|e| fail(&format!("cannot write {}: {e}", start.log.display())))?;
        let errors = log.try_clone().map_err(|e| fail(&e))?;
        let slice = slice_name(start.identity);

        let _one_at_the_gate =
            ONE_AT_THE_GATE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);

        // The new process reports its pid, and then waits at the gate until
        // it is in its scope. So the program never runs outside the scope,
        // and nothing that it starts can be outside either.
        let (mut report_reader, report_writer) = std::io::pipe().map_err(|e| fail(&e))?;
        let (gate_reader, mut gate_writer) = std::io::pipe().map_err(|e| fail(&e))?;
        let report_fd = report_writer.as_raw_fd();
        let gate_fd = gate_reader.as_raw_fd();
        let gate_writer_fd = gate_writer.as_raw_fd();

        let mut command = Command::new(program);
        command
            .args(args)
            .env_clear()
            .envs(start.env)
            .env(IDENTITY_VAR, start.identity)
            .env(COMPONENT_VAR, start.component)
            .current_dir(start.cwd)
            .stdin(Stdio::null())
            .stdout(log)
            .stderr(errors);
        // SAFETY: the closure calls only async-signal-safe functions, and
        // does not allocate.
        unsafe {
            command.pre_exec(move || {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                // The gate reports its closing only once no process holds
                // the end that is written to.
                libc::close(gate_writer_fd);
                let pid = (libc::getpid() as u32).to_ne_bytes();
                if libc::write(report_fd, pid.as_ptr().cast(), pid.len()) != pid.len() as isize {
                    return Err(std::io::Error::last_os_error());
                }
                let mut answer = GATE_SHUT;
                loop {
                    match libc::read(gate_fd, (&raw mut answer).cast(), 1) {
                        1 if answer == GATE_OPEN => return Ok(()),
                        // The process is in no scope. The gate closes
                        // without an answer when this process's parent dies.
                        0 | 1 => return Err(std::io::Error::from_raw_os_error(libc::ECANCELED)),
                        _ => {
                            let error = std::io::Error::last_os_error();
                            if error.raw_os_error() != Some(libc::EINTR) {
                                return Err(error);
                            }
                        }
                    }
                }
            });
        }

        let (moved, spawned) = std::thread::scope(|threads| {
            // `spawn` returns only when the program runs, so the move into
            // the scope happens on another thread.
            let mover = threads.spawn(move || -> Result<(), Error> {
                let mut pid = [0u8; 4];
                if report_reader.read_exact(&mut pid).is_err() {
                    // No process was created.
                    return Ok(());
                }
                let moved = move_into_scope(u32::from_ne_bytes(pid), &slice, start.identity, start.component);
                // The answer is written in both cases. To close the gate is
                // not enough to turn the process away. The process sees the
                // closing only once no process that another thread created
                // meanwhile holds the gate, and such a process can itself
                // wait for this one to end.
                let answer = if moved.is_ok() { GATE_OPEN } else { GATE_SHUT };
                let answered = gate_writer.write_all(&[answer]);
                moved?;
                answered.map_err(|e| Error::new(e.to_string()))
            });
            let spawned = command.spawn();
            // Lets the other thread see that no pid will come, when no
            // process was created.
            drop(report_writer);
            (mover.join().expect("the thread does not panic"), spawned)
        });
        moved.map_err(|e| fail(&e))?;
        let mut child = spawned.map_err(|e| fail(&format!("{program}: {e}")))?;
        let pid = child.id();
        // Reap the child if it exits while this process is still alive, so
        // that it does not remain as a zombie.
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        Ok(pid)
    }

    fn members(&self, identity: &str) -> Result<Vec<Member>, Error> {
        super::members_of(identity)
    }

    fn stop(
        &self,
        identity: &str,
        component: Option<&str>,
        grace: Duration,
    ) -> Result<(), Error> {
        super::stop_members(identity, component, grace)
    }

    fn limit_memory(&self, identity: &str, bytes: Option<u64>) -> Result<MemoryCoverage, Error> {
        let slice = slice_name(identity);
        let fail = |e: Error| Error::new(format!("cannot limit the memory of {identity}: {e}"));
        match bytes {
            // The setting lasts until the next boot, whether or not the
            // slice exists yet.
            Some(bytes) => {
                let limit = format!("MemoryMax={bytes}");
                systemctl(&["set-property", "--runtime", &slice, &limit]).map_err(fail)?;
            }
            None => {
                let limit = systemctl(&["show", "--property=MemoryMax", "--value", &slice])
                    .map_err(fail)?;
                // Reverting makes systemd read every unit file again, so it
                // is done only when there is a limit to remove.
                if limit.trim() != "infinity" {
                    systemctl(&["revert", &slice]).map_err(fail)?;
                }
            }
        }
        Ok(MemoryCoverage::WholeInstance)
    }

    fn warning(&self) -> Option<String> {
        let uid = unsafe { libc::getuid() }.to_string();
        let lingering = run(Command::new("loginctl").args(["show-user", &uid, "--property=Linger", "--value"]));
        // No warning when logind cannot be asked.
        lingering_warning(&lingering.ok()?)
    }

    fn kind(&self) -> Kind {
        Kind::KernelEnforced
    }
}

/// The warning for a user whose `Linger` property logind prints as
/// `lingering`: `None` unless the property says that the user has no
/// lingering.
fn lingering_warning(lingering: &str) -> Option<String> {
    (lingering.trim() == "no").then(|| {
        "systemd stops the instance when your last login session ends, because your user has no \
         lingering: run loginctl enable-linger to keep instances running after you log out"
            .to_string()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_warning_names_the_command_only_for_a_user_without_lingering() {
        let warning = lingering_warning("no\n").expect("a warning");
        assert!(warning.contains("run loginctl enable-linger"), "{warning}");
        assert_eq!(lingering_warning("yes\n"), None);
        assert_eq!(lingering_warning(""), None);
    }
}
