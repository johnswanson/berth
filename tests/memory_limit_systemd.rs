//! `--memory-limit` under the kernel-enforced containment, with a real
//! process in a real slice. The test does nothing on a machine without a
//! usable systemd manager for the user's session.

mod common;

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use berth::containment::{Containment, Systemd};
use berth::{Description, Invocation};
use common::{alive, argv, plain_env, wait_for};
use serde_json::json;

/// True when the user's systemd manager answers, and is version 254 or newer.
/// Says so on standard error when it returns false, because the caller then
/// tests nothing.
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
        eprintln!("skipped: no systemd manager of version 254 or newer for the user's session");
    }
    usable
}

/// The directory of the control group of the slice that holds `pid`, a
/// process in a scope of the slice.
fn slice_of(pid: u32) -> PathBuf {
    let text = std::fs::read_to_string(format!("/proc/{pid}/cgroup")).unwrap();
    let scope = format!("/sys/fs/cgroup{}", text.trim_end().rsplit_once("::").unwrap().1);
    Path::new(&scope).parent().unwrap().to_path_buf()
}

/// The value of the property `property` of the user unit `unit`.
fn unit_property(unit: &str, property: &str) -> String {
    let output = std::process::Command::new("systemctl")
        .args(["--user", "show", "--value", "--property", property, unit])
        .output()
        .unwrap();
    String::from_utf8(output.stdout).unwrap().trim_end().to_string()
}

/// Stops the processes of an identity and removes its memory limit when the
/// value is dropped.
struct Cleanup(String);

impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = Systemd.stop(&self.0, None, Duration::ZERO);
        let _ = Systemd.limit_memory(&self.0, None);
    }
}

#[test]
fn under_systemd_up_sets_the_limit_on_the_slice_of_the_instance_and_none_removes_it() {
    if !systemd_is_usable() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let identity = berth::identity_for_root(&root);
    let _cleanup = Cleanup(identity.clone());
    let slice_unit = format!("berth-{}.slice", identity.replace('-', "\\x2d"));

    let pid = Rc::new(Cell::new(0));
    let started = pid.clone();
    let web = Description::named("web").hook("start", move |helpers, _| {
        started.set(helpers.start_process("web", &argv(&["sleep", "30"]))?);
        Ok(json!(null))
    });
    let env = plain_env();
    let run = |args: &[&str]| {
        let mut out = Vec::new();
        berth::run(Invocation {
            args: &argv(args),
            root: Some(&root),
            components: std::slice::from_ref(&web),
            env: &env,
            containment: &Systemd,
            out: &mut out,
            machine: berth::Machine::default(),
        })
        .unwrap();
        String::from_utf8(out).unwrap()
    };
    let limit = |pid: u32| std::fs::read_to_string(slice_of(pid).join("memory.max")).unwrap();

    // 256M cannot harm the machine: it only caps this slice, which holds one
    // `sleep`.
    let out = run(&["up", "--memory-limit", "256M"]);
    assert_eq!(out, "web: started\n");
    assert_eq!(limit(pid.get()), "268435456\n");

    let first = pid.get();
    run(&["up", "--memory-limit", "none"]);
    assert_eq!(limit(pid.get()), "max\n");
    assert_eq!(unit_property(&slice_unit, "MemoryMax"), "infinity");

    run(&["stop"]);
    wait_for("the processes to die", || !alive(first) && !alive(pid.get()));
    assert_eq!(unit_property(&slice_unit, "ActiveState"), "inactive");
}
