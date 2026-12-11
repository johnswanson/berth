//! The containment interface, with real processes.

mod common;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use berth::containment::{BestEffort, Containment, Member, MemoryCoverage, Start, Systemd};
use common::{Bystander, alive, pid_from_file, plain_env, sh, wait_for};

/// The implementation that a test runs against.
type Implementation = &'static dyn Containment;

/// Defines each named test once for every implementation.
macro_rules! for_each_implementation {
    ($($test:ident,)*) => {
        mod best_effort {
            $(
                #[test]
                fn $test() {
                    super::$test(&berth::containment::BestEffort);
                }
            )*
        }

        mod systemd {
            $(
                #[test]
                fn $test() {
                    if super::systemd_is_usable() {
                        super::$test(&berth::containment::Systemd);
                    }
                }
            )*
        }
    };
}

/// True when this machine can run the kernel-enforced implementation: the
/// user's systemd manager answers, and is version 254 or newer. Says so on
/// standard error when it returns false, because the caller then tests
/// nothing.
fn systemd_is_usable() -> bool {
    let version = std::process::Command::new("systemctl")
        .args(["--user", "show", "--property=Version", "--value"])
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| {
            let text = String::from_utf8_lossy(&output.stdout).into_owned();
            let digits: String = text.chars().take_while(char::is_ascii_digit).collect();
            digits.parse::<u32>().ok()
        });
    let usable = version.is_some_and(|version| version >= 254);
    if !usable {
        eprintln!("skipped: no systemd user session of version 254 or newer");
    }
    usable
}

for_each_implementation! {
    a_started_command_leads_its_own_session_and_process_group,
    a_started_command_gets_the_identity_variable_the_given_environment_and_the_directory,
    output_and_errors_go_to_the_log_and_the_log_starts_over_on_each_start,
    a_command_that_cannot_be_started_is_an_error,
    members_are_the_processes_of_the_identity_each_with_its_component,
    stop_kills_every_descendant_and_nothing_else,
    stop_asks_first_so_a_well_behaved_process_shuts_down_cleanly,
    stop_forces_a_process_that_ignores_the_request_once_the_grace_period_ends,
    one_component_can_be_stopped_alone,
    a_component_can_start_a_second_process_and_the_log_keeps_the_output_of_the_first,
    stop_succeeds_when_nothing_is_running,
}

/// A temporary directory with an identity of its own. Every process of that
/// identity is stopped when the value is dropped.
struct Instance {
    containment: Implementation,
    dir: tempfile::TempDir,
    identity: String,
    env: BTreeMap<String, String>,
}

impl Instance {
    fn new(containment: Implementation) -> Instance {
        let dir = tempfile::tempdir().unwrap();
        let identity = berth::identity_for_root(dir.path());
        Instance { containment, dir, identity, env: plain_env() }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn start(&self, component: &str, command: &[String]) -> u32 {
        self.containment
            .start(&Start {
                identity: &self.identity,
                component,
                command,
                env: &self.env,
                cwd: self.dir.path(),
                log: &self.path(&format!("{component}.log")),
            })
            .unwrap()
    }

    fn member_pids(&self) -> Vec<u32> {
        let members = self.containment.members(&self.identity).unwrap();
        members.iter().map(|member| member.pid).collect()
    }

    fn stop(&self, grace: Duration) {
        self.containment.stop(&self.identity, None, grace).unwrap();
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        let _ = self.containment.stop(&self.identity, None, Duration::ZERO);
        let _ = self.containment.limit_memory(&self.identity, None);
    }
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

const GRACE: Duration = Duration::from_secs(10);

fn a_started_command_leads_its_own_session_and_process_group(containment: Implementation) {
    let instance = Instance::new(containment);
    let pid = instance.start("web", &sh("exec sleep 30"));

    let pid = pid as libc::pid_t;
    assert_eq!(unsafe { libc::getsid(pid) }, pid);
    assert_eq!(unsafe { libc::getpgid(pid) }, pid);
    assert_ne!(unsafe { libc::getsid(0) }, pid);
}

fn a_started_command_gets_the_identity_variable_the_given_environment_and_the_directory(containment: Implementation) {
    let mut instance = Instance::new(containment);
    instance.env.insert("GREETING".into(), "hello".into());
    instance.start(
        "web",
        &sh("echo $BERTH_IDENTITY $GREETING ${HOME-no-home}; pwd; echo done"),
    );

    let log = instance.path("web.log");
    wait_for("the command's output", || read(&log).ends_with("done\n"));
    let cwd = instance.dir.path().canonicalize().unwrap();
    assert_eq!(
        read(&log),
        format!("{} hello no-home\n{}\ndone\n", instance.identity, cwd.display())
    );
}

fn output_and_errors_go_to_the_log_and_the_log_starts_over_on_each_start(containment: Implementation) {
    let instance = Instance::new(containment);
    let log = instance.path("web.log");

    instance.start("web", &sh("echo first; echo oops >&2; echo done"));
    wait_for("the first run's output", || read(&log).ends_with("done\n"));
    assert_eq!(read(&log), "first\noops\ndone\n");

    instance.start("web", &sh("echo second; echo done"));
    wait_for("the second run's output", || read(&log).contains("second"));
    wait_for("the second run's end", || read(&log).ends_with("done\n"));
    assert_eq!(read(&log), "second\ndone\n");
}

fn a_command_that_cannot_be_started_is_an_error(containment: Implementation) {
    let instance = Instance::new(containment);
    let error = containment
        .start(&Start {
            identity: &instance.identity,
            component: "web",
            command: &common::argv(&["/no/such/program"]),
            env: &instance.env,
            cwd: instance.dir.path(),
            log: &instance.path("web.log"),
        })
        .unwrap_err();
    assert!(error.to_string().contains("/no/such/program"), "{error}");
}

fn members_are_the_processes_of_the_identity_each_with_its_component(containment: Implementation) {
    let instance = Instance::new(containment);
    let other = Instance::new(containment);
    let bystander = Bystander::in_dir(instance.dir.path());

    let web = instance.start("web", &sh("sleep 30 & echo $! > child.pid; wait"));
    let child = pid_from_file(&instance.path("child.pid"));
    let worker = instance.start("worker", &sh("exec sleep 30"));
    let foreign = other.start("web", &sh("exec sleep 30"));

    let mut members: Vec<(u32, Option<String>)> = containment
        .members(&instance.identity)
        .unwrap()
        .into_iter()
        .map(|member| (member.pid, member.component))
        .collect();
    members.sort();
    let mut expected = vec![
        (web, Some("web".to_string())),
        (child, Some("web".to_string())),
        (worker, Some("worker".to_string())),
    ];
    expected.sort();
    assert_eq!(members, expected);
    assert!(!instance.member_pids().contains(&bystander.pid()));
    assert!(!instance.member_pids().contains(&foreign));
}

fn stop_kills_every_descendant_and_nothing_else(containment: Implementation) {
    let instance = Instance::new(containment);
    let other = Instance::new(containment);
    // Runs in the instance's directory, with a command line like a member's.
    let bystander = Bystander::in_dir(instance.dir.path());
    let foreign = other.start("web", &sh("exec sleep 30"));

    let parent = instance.start(
        "web",
        &sh("sleep 30 & echo $! > grandchild.pid
             setsid sleep 30 & echo $! > escaped.pid
             wait"),
    );
    let grandchild = pid_from_file(&instance.path("grandchild.pid"));
    // A descendant that left the parent's session and process group.
    let escaped = pid_from_file(&instance.path("escaped.pid"));
    wait_for("the descendant to lead its own session", || {
        let sid = unsafe { libc::getsid(escaped as libc::pid_t) };
        sid == escaped as libc::pid_t
    });
    assert!(alive(parent) && alive(grandchild) && alive(escaped));

    instance.stop(GRACE);

    assert_eq!(instance.member_pids(), Vec::<u32>::new());
    wait_for("the parent to die", || !alive(parent));
    wait_for("the grandchild to die", || !alive(grandchild));
    wait_for("the escaped descendant to die", || !alive(escaped));
    assert!(alive(bystander.pid()), "stop killed an unrelated process");
    assert!(alive(foreign), "stop killed a process of another instance");
}

fn stop_asks_first_so_a_well_behaved_process_shuts_down_cleanly(containment: Implementation) {
    let instance = Instance::new(containment);
    instance.start(
        "web",
        &sh("trap 'echo clean > farewell; exit 0' TERM; echo ready > ready; sleep 30 & wait"),
    );
    wait_for("the trap to be set", || instance.path("ready").exists());

    let started = Instant::now();
    instance.stop(GRACE);

    assert_eq!(read(&instance.path("farewell")), "clean\n");
    assert!(started.elapsed() < Duration::from_secs(5), "stop waited out the grace period");
}

fn stop_forces_a_process_that_ignores_the_request_once_the_grace_period_ends(containment: Implementation) {
    let instance = Instance::new(containment);
    let pid = instance.start("web", &sh("trap '' TERM; echo ready > ready; sleep 30 & wait"));
    wait_for("the trap to be set", || instance.path("ready").exists());

    let grace = Duration::from_millis(400);
    let started = Instant::now();
    instance.stop(grace);

    assert!(started.elapsed() >= grace, "stop forced before the grace period ended");
    wait_for("the stubborn process to die", || !alive(pid));
    assert_eq!(instance.member_pids(), Vec::<u32>::new());
}

fn one_component_can_be_stopped_alone(containment: Implementation) {
    let instance = Instance::new(containment);
    let web = instance.start("web", &sh("exec sleep 30"));
    let worker = instance.start("worker", &sh("exec sleep 30"));

    containment.stop(&instance.identity, Some("web"), GRACE).unwrap();

    wait_for("web to die", || !alive(web));
    assert_eq!(instance.member_pids(), vec![worker]);
}

fn a_component_can_start_a_second_process_and_the_log_keeps_the_output_of_the_first(containment: Implementation) {
    let instance = Instance::new(containment);
    let log = instance.path("web.log");
    let first = instance.start(
        "web",
        &sh("echo first; until [ -e go ]; do sleep 0.02; done; echo later; exec sleep 30"),
    );
    wait_for("the first process's output", || read(&log) == "first\n");
    let worker = instance.start("worker", &sh("exec sleep 30"));

    let second = instance.start("web", &sh("echo second; exec sleep 30"));

    // The first process writes after the second, and overwrites nothing.
    wait_for("the second process's output", || read(&log).ends_with("second\n"));
    std::fs::write(instance.path("go"), "").unwrap();
    wait_for("the later output of the first process", || read(&log).ends_with("later\n"));
    assert_eq!(read(&log), "first\nsecond\nlater\n");
    let mut members = containment.members(&instance.identity).unwrap();
    members.sort_by_key(|member| member.pid);
    let mut expected = vec![
        Member { pid: first, component: Some("web".to_string()) },
        Member { pid: worker, component: Some("worker".to_string()) },
        Member { pid: second, component: Some("web".to_string()) },
    ];
    expected.sort_by_key(|member| member.pid);
    assert_eq!(members, expected);

    containment.stop(&instance.identity, Some("web"), GRACE).unwrap();

    assert_eq!(instance.member_pids(), vec![worker]);
}

fn stop_succeeds_when_nothing_is_running(containment: Implementation) {
    let instance = Instance::new(containment);
    instance.stop(GRACE);
}

#[test]
fn best_effort_containment_does_not_enforce_a_memory_limit() {
    let instance = Instance::new(&BestEffort);
    let coverage = BestEffort.limit_memory(&instance.identity, Some(1 << 30)).unwrap();
    assert_eq!(coverage, MemoryCoverage::NotEnforced);
}

/// The path of the control group of `pid`, as the kernel reports it.
fn cgroup_of(pid: u32) -> String {
    let text = std::fs::read_to_string(format!("/proc/{pid}/cgroup")).unwrap();
    text.trim_end().rsplit_once("::").unwrap().1.to_string()
}

#[test]
fn under_systemd_a_command_runs_in_a_scope_named_for_its_component_in_the_slice_of_the_identity() {
    if !systemd_is_usable() {
        return;
    }
    let instance = Instance::new(&Systemd);
    // Has a `-` from the temporary directory's name, such as `.tmpAbC-1a2b3c4d`.
    let identity = instance.identity.replace('-', "\\x2d");

    let web = instance.start("web", &sh("exec sleep 30"));
    let worker = instance.start("app-worker", &sh("sleep 30 & echo $! > child.pid; wait"));
    let child = pid_from_file(&instance.path("child.pid"));

    let slice = format!("/berth.slice/berth-{identity}.slice");
    assert!(
        cgroup_of(web).ends_with(&format!("{slice}/berth-{identity}-web.scope")),
        "{}",
        cgroup_of(web)
    );
    let worker_scope = format!("{slice}/berth-{identity}-app\\x2dworker.scope");
    assert!(cgroup_of(worker).ends_with(&worker_scope), "{}", cgroup_of(worker));
    assert!(cgroup_of(child).ends_with(&worker_scope), "{}", cgroup_of(child));
}

#[test]
fn under_systemd_a_descendant_without_the_identity_variable_is_still_a_member_and_dies_on_stop() {
    if !systemd_is_usable() {
        return;
    }
    let instance = Instance::new(&Systemd);
    let bystander = Bystander::in_dir(instance.dir.path());
    instance.start(
        "app-db",
        &sh("env -u BERTH_IDENTITY -u BERTH_COMPONENT setsid sleep 30 & echo $! > escaped.pid
             wait"),
    );
    let escaped = pid_from_file(&instance.path("escaped.pid"));
    wait_for("the descendant to lead its own session", || {
        unsafe { libc::getsid(escaped as libc::pid_t) == escaped as libc::pid_t }
    });
    wait_for("the descendant to drop the variable", || {
        let environ = std::fs::read(format!("/proc/{escaped}/environ")).unwrap_or_default();
        !environ.is_empty() && !String::from_utf8_lossy(&environ).contains("BERTH_IDENTITY")
    });

    let members = Systemd.members(&instance.identity).unwrap();
    let found = members.iter().find(|member| member.pid == escaped);
    assert_eq!(found.and_then(|member| member.component.as_deref()), Some("app-db"));

    instance.stop(GRACE);

    wait_for("the escaped descendant to die", || !alive(escaped));
    assert!(alive(bystander.pid()), "stop killed an unrelated process");
}

#[test]
fn under_best_effort_a_descendant_without_the_identity_variable_is_a_member_while_its_session_has_a_marked_process() {
    let instance = Instance::new(&BestEffort);
    let bystander = Bystander::in_dir(instance.dir.path());
    let web = instance.start(
        "web",
        &sh("env -i \"$(command -v sleep)\" 30 & echo $! > cleared.pid
             wait"),
    );
    let cleared = pid_from_file(&instance.path("cleared.pid"));
    wait_for("the descendant to clear its environment", || {
        std::fs::read_link(format!("/proc/{cleared}/exe")).is_ok_and(|exe| exe.ends_with("sleep"))
            && std::fs::read(format!("/proc/{cleared}/environ")).is_ok_and(|environ| environ.is_empty())
    });

    let mut members = BestEffort.members(&instance.identity).unwrap();
    members.sort_by_key(|member| member.pid);
    let mut expected = vec![
        Member { pid: web, component: Some("web".to_string()) },
        Member { pid: cleared, component: Some("web".to_string()) },
    ];
    expected.sort_by_key(|member| member.pid);
    assert_eq!(members, expected);

    instance.stop(GRACE);

    wait_for("the descendant to die", || !alive(cleared));
    assert!(alive(bystander.pid()), "stop killed an unrelated process");
}

#[test]
fn a_process_started_under_best_effort_is_listed_and_stopped_under_systemd() {
    if !systemd_is_usable() {
        return;
    }
    let instance = Instance::new(&BestEffort);
    let web = instance.start("web", &sh("exec sleep 30"));

    let members = Systemd.members(&instance.identity).unwrap();
    assert_eq!(members, vec![Member { pid: web, component: Some("web".to_string()) }]);
    Systemd.stop(&instance.identity, None, GRACE).unwrap();

    wait_for("the process to die", || !alive(web));
}

#[test]
fn processes_started_under_systemd_are_listed_and_stopped_under_best_effort() {
    if !systemd_is_usable() {
        return;
    }
    let instance = Instance::new(&Systemd);
    let web = instance.start(
        "web",
        &sh("env -u BERTH_IDENTITY -u BERTH_COMPONENT sleep 30 & echo $! > unmarked.pid; wait"),
    );
    // Only the slice shows that this one belongs to the instance.
    let unmarked = pid_from_file(&instance.path("unmarked.pid"));
    wait_for("the descendant to drop the variable", || {
        let environ = std::fs::read(format!("/proc/{unmarked}/environ")).unwrap_or_default();
        !environ.is_empty() && !String::from_utf8_lossy(&environ).contains("BERTH_IDENTITY")
    });

    let mut members = BestEffort.members(&instance.identity).unwrap();
    members.sort_by_key(|member| member.pid);
    let mut expected = vec![
        Member { pid: web, component: Some("web".to_string()) },
        Member { pid: unmarked, component: Some("web".to_string()) },
    ];
    expected.sort_by_key(|member| member.pid);
    assert_eq!(members, expected);
    BestEffort.stop(&instance.identity, None, GRACE).unwrap();

    wait_for("the process to die", || !alive(web));
    wait_for("the descendant to die", || !alive(unmarked));
}

/// The value of the property `property` of the user unit `unit`.
fn unit_property(unit: &str, property: &str) -> String {
    let output = std::process::Command::new("systemctl")
        .args(["--user", "show", "--value", "--property", property, unit])
        .output()
        .unwrap();
    String::from_utf8(output.stdout).unwrap().trim_end().to_string()
}

#[test]
fn stop_leaves_no_unit_of_the_instance_behind() {
    if !systemd_is_usable() {
        return;
    }
    let instance = Instance::new(&Systemd);
    let slice = format!("berth-{}.slice", instance.identity.replace('-', "\\x2d"));
    instance.start("web", &sh("exec sleep 30"));
    assert_eq!(unit_property(&slice, "ActiveState"), "active");

    instance.start("web", &sh("exec sleep 30"));
    let scopes = || {
        let pattern = format!("berth-{}-*.scope", instance.identity.replace('-', "\\x2d"));
        let output = std::process::Command::new("systemctl")
            .args(["--user", "list-units", "--all", "--plain", "--no-legend", &pattern])
            .output()
            .unwrap();
        String::from_utf8(output.stdout).unwrap().lines().count()
    };
    assert_eq!(scopes(), 2);

    instance.stop(GRACE);

    assert_eq!(scopes(), 0);
    assert_eq!(unit_property(&slice, "ActiveState"), "inactive");
    assert_eq!(unit_property(&slice, "ControlGroup"), "");
}

#[test]
fn under_systemd_a_memory_limit_covers_the_whole_instance_and_can_be_removed() {
    if !systemd_is_usable() {
        return;
    }
    let instance = Instance::new(&Systemd);
    let web = instance.start("web", &sh("exec sleep 30"));
    let slice = format!("/sys/fs/cgroup{}", cgroup_of(web));
    let slice = Path::new(&slice).parent().unwrap().to_path_buf();
    let limit = || read(&slice.join("memory.max"));
    assert_eq!(limit(), "max\n");

    let coverage = Systemd.limit_memory(&instance.identity, Some(256 << 20)).unwrap();
    assert_eq!(coverage, MemoryCoverage::WholeInstance);
    assert_eq!(limit(), "268435456\n");

    Systemd.limit_memory(&instance.identity, None).unwrap();
    assert_eq!(limit(), "max\n");
}

#[test]
fn under_systemd_a_memory_limit_set_before_the_first_start_holds_for_what_starts_later() {
    if !systemd_is_usable() {
        return;
    }
    let instance = Instance::new(&Systemd);
    Systemd.limit_memory(&instance.identity, Some(256 << 20)).unwrap();

    let web = instance.start("web", &sh("exec sleep 30"));

    let slice = format!("/sys/fs/cgroup{}", cgroup_of(web));
    let slice = Path::new(&slice).parent().unwrap().to_path_buf();
    assert_eq!(read(&slice.join("memory.max")), "268435456\n");
    Systemd.limit_memory(&instance.identity, None).unwrap();
}

#[test]
fn under_systemd_a_command_that_cannot_get_its_scope_never_runs() {
    if !systemd_is_usable() {
        return;
    }
    let instance = Instance::new(&Systemd);
    let first = instance.start("web", &sh("exec sleep 30"));

    // systemd refuses a unit whose name is longer than 255 bytes.
    let long = "w".repeat(300);
    let error = Systemd
        .start(&Start {
            identity: &instance.identity,
            component: &long,
            command: &sh("echo ran > second-ran; exec sleep 30"),
            env: &instance.env,
            cwd: instance.dir.path(),
            log: &instance.path("second.log"),
        })
        .unwrap_err();

    assert!(error.to_string().starts_with(&format!("cannot start {long}: ")), "{error}");
    assert_eq!(instance.member_pids(), vec![first]);
    assert!(!instance.path("second-ran").exists());
}

/// The children of this process that have not yet become another program.
fn children_before_exec() -> Vec<u32> {
    let own = std::fs::read_link("/proc/self/exe").unwrap();
    let mut pids = Vec::new();
    for task in std::fs::read_dir("/proc/self/task").unwrap().flatten() {
        let children = read(&task.path().join("children"));
        for pid in children.split_whitespace().filter_map(|pid| pid.parse::<u32>().ok()) {
            if std::fs::read_link(format!("/proc/{pid}/exe")).is_ok_and(|exe| exe == own) {
                pids.push(pid);
            }
        }
    }
    pids
}

#[test]
fn under_systemd_starts_on_many_threads_at_once_all_return() {
    if !systemd_is_usable() {
        return;
    }
    const ROUNDS: usize = 20;
    let (done, all_done) = std::sync::mpsc::channel();
    for thread in 0..8 {
        let done = done.clone();
        std::thread::spawn(move || {
            let instance = Instance::new(&Systemd);
            instance.start("web", &sh("exec sleep 30"));
            for round in 0..ROUNDS {
                let (component, command) = if thread % 2 == 0 {
                    // Fails: systemd refuses a unit with so long a name.
                    ("w".repeat(300), sh("exec sleep 30"))
                } else {
                    (format!("worker{round}"), sh("true"))
                };
                let started = Systemd.start(&Start {
                    identity: &instance.identity,
                    component: &component,
                    command: &command,
                    env: &instance.env,
                    cwd: instance.dir.path(),
                    log: &instance.path("round.log"),
                });
                assert_eq!(started.is_ok(), thread % 2 == 1, "{started:?}");
            }
            drop(instance);
            done.send(()).unwrap();
        });
    }
    drop(done);

    let deadline = Instant::now() + Duration::from_secs(60);
    for _ in 0..8 {
        let left = deadline.saturating_duration_since(Instant::now());
        if all_done.recv_timeout(left).is_err() {
            // Either a thread panicked, or the starts wait on each other
            // for ever. The waiting processes would outlive the test.
            let stuck = children_before_exec();
            for pid in &stuck {
                unsafe { libc::kill(*pid as libc::pid_t, libc::SIGKILL) };
            }
            panic!("a start failed or did not return; killed the waiting processes {stuck:?}");
        }
    }
}

#[test]
fn under_systemd_the_warning_says_how_to_enable_lingering_exactly_when_the_user_has_none() {
    if !systemd_is_usable() {
        return;
    }
    // logind keeps one file for each user that has lingering.
    let uid = unsafe { libc::getuid() };
    let name = String::from_utf8(
        std::process::Command::new("id").args(["-un", &uid.to_string()]).output().unwrap().stdout,
    )
    .unwrap();
    let lingers = Path::new("/var/lib/systemd/linger").join(name.trim()).exists();

    let warning = Systemd.warning();

    match warning {
        None => assert!(lingers, "no warning, and the user has no lingering"),
        Some(warning) => {
            assert!(!lingers, "{warning}");
            assert!(warning.contains("loginctl enable-linger"), "{warning}");
        }
    }
}

#[test]
fn best_effort_containment_has_no_warning() {
    assert_eq!(BestEffort.warning(), None);
}
