//! The containment interface, with real processes.

mod common;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use berth::containment::{BestEffort, Containment, MemoryCoverage, Start};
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
    };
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
