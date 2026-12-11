//! Containment: which processes belong to an instance, and how they are
//! started and stopped as a group.

use std::collections::BTreeMap;
use std::fs::File;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::Error;

mod systemd;

pub use systemd::Systemd;

/// The environment variable that names the identity of the instance that a
/// process belongs to. Every implementation sets it on every command that it
/// starts.
pub const IDENTITY_VAR: &str = "BERTH_IDENTITY";

/// The environment variable that names the component that started a process.
pub const COMPONENT_VAR: &str = "BERTH_COMPONENT";

/// A command to start as a process of an instance.
pub struct Start<'a> {
    pub identity: &'a str,
    /// The component that the process belongs to within the instance.
    pub component: &'a str,
    /// The program and its arguments.
    pub command: &'a [String],
    /// The whole environment of the process, apart from the variables that
    /// containment adds. Nothing is inherited from the calling process.
    pub env: &'a BTreeMap<String, String>,
    pub cwd: &'a Path,
    /// The file that receives the process's output and errors. Its previous
    /// content is discarded, unless a process of the component is running:
    /// then the output is added after what the file holds.
    pub log: &'a Path,
}

/// A process that belongs to an instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    pub pid: u32,
    /// The component that started the process, when that is known.
    pub component: Option<String>,
}

/// What a memory limit covers under an implementation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryCoverage {
    /// The limit applies to every process of the instance together.
    WholeInstance,
    /// The implementation cannot limit memory. A component can still apply
    /// the limit to its own process, such as a maximum heap size.
    NotEnforced,
}

/// One way to keep the processes of an instance together.
///
/// Every implementation sets [`IDENTITY_VAR`] and [`COMPONENT_VAR`] on the
/// commands that it starts. In every implementation, `members` and `stop`
/// find processes by [`IDENTITY_VAR`], by a session or a process group that
/// they share with such a process, and, when systemd can be asked, in the
/// slice of the instance, so that one implementation finds what another
/// started.
pub trait Containment {
    /// Starts the command in the background, and returns its process id once
    /// the program is running. Does not wait for the command to finish.
    fn start(&self, start: &Start) -> Result<u32, Error>;

    /// Lists the processes of the instance `identity`.
    fn members(&self, identity: &str) -> Result<Vec<Member>, Error>;

    /// Stops the processes of the instance `identity`: those of `component`,
    /// or all of them when `component` is `None`. Sends each a termination
    /// signal, waits for up to `grace`, and then kills the ones that remain.
    /// Returns once none remains. Succeeds when there was nothing to stop.
    fn stop(&self, identity: &str, component: Option<&str>, grace: Duration)
    -> Result<(), Error>;

    /// Sets the memory limit of the instance `identity` to `bytes`, or
    /// removes the limit when `bytes` is `None`. Returns what the limit
    /// covers.
    fn limit_memory(&self, identity: &str, bytes: Option<u64>) -> Result<MemoryCoverage, Error>;

    /// What the person who starts an instance should know about this
    /// implementation on this machine, as one sentence, or `None` when there
    /// is nothing to say. `up` prints it.
    fn warning(&self) -> Option<String> {
        None
    }

    /// Which implementation this is. Components read the answer from the
    /// settings. Best effort unless the implementation says otherwise.
    fn kind(&self) -> Kind {
        Kind::BestEffort
    }
}

/// The implementations of [`Containment`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// [`Systemd`].
    KernelEnforced,
    /// [`BestEffort`].
    BestEffort,
}

impl Kind {
    /// The name of the implementation in the settings that hooks receive.
    pub fn name(self) -> &'static str {
        match self {
            Kind::KernelEnforced => "kernel-enforced",
            Kind::BestEffort => "best-effort",
        }
    }

    pub fn containment(self) -> Box<dyn Containment> {
        match self {
            Kind::KernelEnforced => Box::new(Systemd),
            Kind::BestEffort => Box::new(BestEffort),
        }
    }
}

/// Picks the implementation for this machine: kernel-enforced on Linux when
/// a systemd manager for the user's session, of version 254 or newer, answers
/// a process that has the environment `env`, and best effort otherwise.
pub fn detect(env: &BTreeMap<String, String>) -> Kind {
    if systemd::is_available(env) { Kind::KernelEnforced } else { Kind::BestEffort }
}

/// Containment without help from the kernel. Each command starts in its own
/// session and process group, and [`IDENTITY_VAR`] marks it as a member. A
/// process without the variable is a member while it shares a session or a
/// process group with a process that has the variable.
///
/// A descendant leaves the instance, so that `members` does not list it and
/// `stop` does not kill it, when it has removed the variable from its
/// environment and either leads a session and a process group of its own, or
/// has outlived every process of its session and its group that has the
/// variable.
pub struct BestEffort;

/// How often `stop` looks again at which members remain.
const POLL: Duration = Duration::from_millis(20);

/// How long `stop` goes on killing after the grace period before it reports
/// the processes that remain.
const KILL_TIMEOUT: Duration = Duration::from_secs(5);

impl Containment for BestEffort {
    fn start(&self, start: &Start) -> Result<u32, Error> {
        let mut command = command_of(start)?;
        // SAFETY: setsid is async-signal-safe, and the closure does nothing
        // else between fork and exec.
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = command.spawn().map_err(|e| cannot_spawn(start, &e))?;
        Ok(reaped_in_background(child))
    }

    fn members(&self, identity: &str) -> Result<Vec<Member>, Error> {
        members_of(identity)
    }

    fn stop(
        &self,
        identity: &str,
        component: Option<&str>,
        grace: Duration,
    ) -> Result<(), Error> {
        stop_members(identity, component, grace)
    }

    fn limit_memory(&self, _identity: &str, _bytes: Option<u64>) -> Result<MemoryCoverage, Error> {
        Ok(MemoryCoverage::NotEnforced)
    }
}

/// The error of a start of `start` that failed for `reason`.
fn cannot_start(start: &Start, reason: &dyn std::fmt::Display) -> Error {
    Error::new(format!("cannot start {}: {reason}", start.component))
}

/// The error of a start of `start` whose program did not run, because of
/// `error`.
fn cannot_spawn(start: &Start, error: &std::io::Error) -> Error {
    let program = start.command.first().map(String::as_str).unwrap_or_default();
    cannot_start(start, &format!("{program}: {error}"))
}

/// The command of `start`, as every implementation starts it: with the
/// environment of `start` and the two variables of containment, in the
/// directory, without input, and with its output and errors in the log.
fn command_of(start: &Start) -> Result<Command, Error> {
    let (program, args) =
        start.command.split_first().ok_or_else(|| cannot_start(start, &"the command is empty"))?;
    let log = open_log(start)
        .map_err(|e| cannot_start(start, &format!("cannot write {}: {e}", start.log.display())))?;
    let errors = log.try_clone().map_err(|e| cannot_start(start, &e))?;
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
    Ok(command)
}

/// Returns the process id of `child`, and reaps the child if it exits while
/// this process is still alive, so that it does not remain as a zombie.
fn reaped_in_background(mut child: std::process::Child) -> u32 {
    let pid = child.id();
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    pid
}

/// Opens the log of `start` for a new process. Every process appends, so
/// that two processes of one component do not overwrite each other. The file
/// starts over when no process of the component is running.
fn open_log(start: &Start) -> std::io::Result<File> {
    let log = File::options().create(true).append(true).open(start.log)?;
    let members = members_of(start.identity).map_err(|e| std::io::Error::other(e.to_string()))?;
    if !members.iter().any(|member| member.component.as_deref() == Some(start.component)) {
        log.set_len(0)?;
    }
    Ok(log)
}

/// Lists the processes of the instance `identity`, whichever implementation
/// started them.
fn members_of(identity: &str) -> Result<Vec<Member>, Error> {
    members_in(identity, systemd::slice_dir(identity).as_deref())
}

/// Lists the processes that have the identity variable of `identity`, and
/// those in the control group at `slice`.
fn members_in(identity: &str, slice: Option<&Path>) -> Result<Vec<Member>, Error> {
    let mut members = processes_with_identity(identity)?;
    // The slice also holds a process that removed the variable from its
    // environment.
    for member in slice.map(|slice| systemd::slice_members(identity, slice)).unwrap_or_default() {
        if !members.iter().any(|known| known.pid == member.pid) {
            members.push(member);
        }
    }
    Ok(members)
}

/// Stops the members of the instance `identity` as [`Containment::stop`]
/// describes, whichever implementation started them.
fn stop_members(identity: &str, component: Option<&str>, grace: Duration) -> Result<(), Error> {
    let slice = systemd::slice_dir(identity);
    kill_members(identity, slice.as_deref(), component, grace)?;
    if let Some(slice) = &slice {
        systemd::remove_empty_units(identity, slice, component);
    }
    Ok(())
}

fn kill_members(
    identity: &str,
    slice: Option<&Path>,
    component: Option<&str>,
    grace: Duration,
) -> Result<(), Error> {
    let own_pid = std::process::id();
    let remaining = || -> Result<Vec<u32>, Error> {
        Ok(members_in(identity, slice)?
            .into_iter()
            .filter(|member| component.is_none() || member.component.as_deref() == component)
            // A berth that an instance's own process runs must live to
            // finish the stop.
            .filter(|member| member.pid != own_pid)
            .map(|member| member.pid)
            .collect())
    };

    let mut asked = Vec::new();
    let deadline = Instant::now() + grace;
    loop {
        let pids = remaining()?;
        if pids.is_empty() {
            return Ok(());
        }
        if Instant::now() >= deadline {
            break;
        }
        // A member that appeared since the last look is asked too.
        for pid in pids {
            if !asked.contains(&pid) {
                signal(pid, libc::SIGTERM);
                asked.push(pid);
            }
        }
        std::thread::sleep(POLL.min(deadline.saturating_duration_since(Instant::now())));
    }

    let deadline = Instant::now() + KILL_TIMEOUT;
    loop {
        let pids = remaining()?;
        if pids.is_empty() {
            return Ok(());
        }
        if Instant::now() >= deadline {
            let pids: Vec<String> = pids.iter().map(u32::to_string).collect();
            return Err(Error::new(format!(
                "cannot kill these processes of {identity}: {}",
                pids.join(", ")
            )));
        }
        for pid in pids {
            signal(pid, libc::SIGKILL);
        }
        std::thread::sleep(POLL);
    }
}

fn signal(pid: u32, signal: libc::c_int) {
    // A failure means that the process is already gone, which is the goal.
    unsafe { libc::kill(pid as libc::pid_t, signal) };
}

/// Lists the processes whose environment sets [`IDENTITY_VAR`] to `identity`,
/// and the processes that share a session or a process group with one of
/// those: a descendant that removed the variable stays in the session of
/// its command unless it starts a session of its own. Such a process has the
/// component of the process that it shares with. Sees only the processes of
/// the current user, and skips zombies.
#[cfg(target_os = "linux")]
fn processes_with_identity(identity: &str) -> Result<Vec<Member>, Error> {
    /// A process, with its process group and its session.
    struct Process {
        pid: u32,
        group: u32,
        session: u32,
    }

    let entries = std::fs::read_dir("/proc")
        .map_err(|e| Error::new(format!("cannot list processes: cannot read /proc: {e}")))?;
    let mut marked: Vec<(Process, Option<String>)> = Vec::new();
    let mut others: Vec<Process> = Vec::new();
    for entry in entries.flatten() {
        let Some(pid) = entry.file_name().to_str().and_then(|name| name.parse::<u32>().ok())
        else {
            continue;
        };
        // Unreadable for another user's process.
        let Ok(environ) = std::fs::read(entry.path().join("environ")) else {
            continue;
        };
        // The fields after the parenthesized command name: the state, the
        // parent, the process group, the session.
        let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else {
            continue;
        };
        let mut fields = stat.rsplit_once(')').map(|(_, rest)| rest).unwrap_or_default().split_whitespace();
        if fields.next().is_none_or(|state| state == "Z") {
            continue;
        }
        let mut number = || fields.next().and_then(|field| field.parse::<u32>().ok());
        let (Some(_parent), Some(group), Some(session)) = (number(), number(), number()) else {
            continue;
        };
        let process = Process { pid, group, session };
        let value_of = |name: &str| {
            environ.split(|byte| *byte == 0).find_map(|variable| {
                let value = variable.strip_prefix(name.as_bytes())?.strip_prefix(b"=")?;
                Some(String::from_utf8_lossy(value).into_owned())
            })
        };
        if value_of(IDENTITY_VAR).as_deref() == Some(identity) {
            marked.push((process, value_of(COMPONENT_VAR)));
        } else {
            others.push(process);
        }
    }
    let mut members: Vec<Member> = Vec::new();
    for other in others {
        let shares = |(process, _): &&(Process, Option<String>)| {
            process.session == other.session || process.group == other.group
        };
        if let Some((_, component)) = marked.iter().find(shares) {
            members.push(Member { pid: other.pid, component: component.clone() });
        }
    }
    members.extend(marked.into_iter().map(|(process, component)| Member { pid: process.pid, component }));
    Ok(members)
}

#[cfg(not(target_os = "linux"))]
fn processes_with_identity(_identity: &str) -> Result<Vec<Member>, Error> {
    Err(Error::new(
        "cannot list processes: berth can read process environments only on Linux so far",
    ))
}
