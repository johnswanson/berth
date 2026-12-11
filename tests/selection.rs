//! Which containment implementation berth picks for the machine it runs on.

mod common;

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use berth::containment::{Kind, Start, detect};
use common::{plain_env, sh};

/// Held by each test while it writes a program and runs it, because running
/// a file fails while a process that another thread forked still holds the
/// file open for writing.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

fn one_at_a_time() -> MutexGuard<'static, ()> {
    ONE_AT_A_TIME.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// A directory with a `systemctl` that runs `script`, and an environment
/// whose `PATH` holds only that directory.
fn machine_whose_systemctl_runs(script: &str) -> (tempfile::TempDir, BTreeMap<String, String>) {
    let dir = tempfile::tempdir().unwrap();
    let program = dir.path().join("systemctl");
    std::fs::write(&program, format!("#!/bin/sh\n{script}\n")).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    let env = BTreeMap::from([("PATH".to_string(), dir.path().display().to_string())]);
    (dir, env)
}

#[test]
fn a_user_session_of_systemd_254_or_newer_gets_kernel_enforced_containment() {
    let _guard = one_at_a_time();
    for version in ["254", "254.1-1", "259.9-0ubuntu0.1", "1000~rc1"] {
        let (_dir, env) = machine_whose_systemctl_runs(&format!("echo {version}"));
        assert_eq!(detect(&env), Kind::KernelEnforced, "version {version}");
    }
}

#[test]
fn the_user_manager_is_the_one_that_is_asked_for_its_version() {
    let _guard = one_at_a_time();
    let (dir, env) = machine_whose_systemctl_runs("echo \"$@\" > \"${0%/*}/arguments\"");

    detect(&env);

    let arguments = std::fs::read_to_string(dir.path().join("arguments")).unwrap();
    assert_eq!(arguments, "--user show --property=Version --value\n");
}

#[test]
fn an_older_systemd_gets_best_effort_containment() {
    let _guard = one_at_a_time();
    for version in ["253", "253.9-1", "249", "99"] {
        let (_dir, env) = machine_whose_systemctl_runs(&format!("echo {version}"));
        assert_eq!(detect(&env), Kind::BestEffort, "version {version}");
    }
}

#[test]
fn a_machine_without_a_reachable_user_session_gets_best_effort_containment() {
    let _guard = one_at_a_time();
    // What systemctl does when it cannot reach the user's manager.
    let (_dir, env) = machine_whose_systemctl_runs(
        "echo 'Failed to connect to user scope bus' >&2; echo 259; exit 1",
    );
    assert_eq!(detect(&env), Kind::BestEffort);

    let (_dir, env) = machine_whose_systemctl_runs("echo unknown");
    assert_eq!(detect(&env), Kind::BestEffort);
}

#[test]
fn a_machine_without_systemd_gets_best_effort_containment() {
    let _guard = one_at_a_time();
    let empty = tempfile::tempdir().unwrap();
    let env = BTreeMap::from([("PATH".to_string(), empty.path().display().to_string())]);
    assert_eq!(detect(&env), Kind::BestEffort);
}

#[test]
fn the_session_is_found_through_the_given_environment_not_the_callers() {
    let _guard = one_at_a_time();
    // The real systemctl, without the variables that lead to the session.
    assert_eq!(detect(&plain_env()), Kind::BestEffort);
}

/// The control group of the process that `kind`'s implementation starts.
fn cgroup_of_a_process_started_under(kind: Kind) -> String {
    let dir = tempfile::tempdir().unwrap();
    let identity = berth::identity_for_root(dir.path());
    let containment = kind.containment();
    let pid = containment
        .start(&Start {
            identity: &identity,
            component: "web",
            command: &sh("exec sleep 30"),
            env: &plain_env(),
            cwd: dir.path(),
            log: &dir.path().join("web.log"),
        })
        .unwrap();
    let cgroup = std::fs::read_to_string(format!("/proc/{pid}/cgroup")).unwrap();
    containment.stop(&identity, None, Duration::ZERO).unwrap();
    cgroup
}

#[test]
fn each_kind_gives_its_implementation() {
    let _guard = one_at_a_time();
    let own = std::fs::read_to_string("/proc/self/cgroup").unwrap();
    assert_eq!(cgroup_of_a_process_started_under(Kind::BestEffort), own);

    let real_env: BTreeMap<String, String> = std::env::vars().collect();
    if detect(&real_env) == Kind::KernelEnforced {
        let cgroup = cgroup_of_a_process_started_under(Kind::KernelEnforced);
        assert!(cgroup.trim_end().ends_with("-web.scope"), "{cgroup}");
    } else {
        eprintln!("skipped: no systemd user session of version 254 or newer");
    }
}
