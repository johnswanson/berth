//! A rerun of `up` and `restart NAME` on an instance with real processes.

mod common;

use std::path::{Path, PathBuf};
use std::time::Duration;

use berth::containment::{BestEffort, Containment};
use berth::{Description, Invocation};
use common::{alive, argv, pid_from_file, plain_env, sh, wait_for};

/// A temporary worktree with two process components, `db` and `web`. Each
/// writes its pid to `NAME.pid` and sleeps, and has no restart value hook.
/// Every process of the instance is stopped when the value
/// is dropped.
struct Worktree {
    dir: tempfile::TempDir,
    components: Vec<Description>,
}

impl Worktree {
    fn new() -> Worktree {
        let component = |name: &str| {
            Description::process(name, sh(&format!("echo $$ > {name}.pid; exec sleep 30")))
        };
        Worktree {
            dir: tempfile::tempdir().unwrap(),
            components: vec![component("db"), component("web")],
        }
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.dir.path().join(relative)
    }

    fn identity(&self) -> String {
        berth::identity_for_root(&self.dir.path().canonicalize().unwrap())
    }

    /// Runs berth in this worktree, and returns what it printed.
    fn run(&self, args: &[&str]) -> String {
        self.run_with(&self.components, args)
    }

    /// Runs berth in this worktree with `components` as its components, and
    /// returns what it printed.
    fn run_with(&self, components: &[Description], args: &[&str]) -> String {
        let mut out = Vec::new();
        berth::run(Invocation {
            args: &argv(args),
            root: Some(self.dir.path()),
            components,
            env: &plain_env(),
            containment: &BestEffort,
            out: &mut out,
            machine: berth::Machine::default(),
        })
        .unwrap();
        String::from_utf8(out).unwrap()
    }

    /// Runs `up`, and returns the pids of `db` and `web`.
    fn up(&self) -> (u32, u32) {
        self.run(&["up"]);
        (pid_from_file(&self.path("db.pid")), pid_from_file(&self.path("web.pid")))
    }
}

impl Drop for Worktree {
    fn drop(&mut self) {
        let _ = BestEffort.stop(&self.identity(), None, Duration::ZERO);
    }
}

fn forget(file: &Path) {
    std::fs::remove_file(file).unwrap();
}

#[test]
fn up_without_a_running_component_stops_its_process_and_leaves_the_others_running() {
    let worktree = Worktree::new();
    let (db, web) = worktree.up();

    let output = worktree.run(&["up", "--without", "web"]);

    assert_eq!(output, "web: stopped\ndb: unchanged\n");
    assert!(!alive(web));
    assert!(alive(db));
    let members = BestEffort.members(&worktree.identity()).unwrap();
    assert_eq!(members.iter().map(|member| member.pid).collect::<Vec<_>>(), [db]);
}

#[test]
fn restart_replaces_the_process_of_one_component_and_leaves_the_others_running() {
    let worktree = Worktree::new();
    let (db, web) = worktree.up();
    forget(&worktree.path("web.pid"));

    let output = worktree.run(&["restart", "web"]);

    assert_eq!(output, "web: restarted\n");
    let restarted = pid_from_file(&worktree.path("web.pid"));
    assert_ne!(restarted, web);
    assert!(!alive(web));
    assert!(alive(db) && alive(restarted));
    wait_for("two members", || BestEffort.members(&worktree.identity()).unwrap().len() == 2);
}

#[test]
fn up_stops_the_process_of_a_component_that_is_no_longer_defined_and_leaves_the_others_running() {
    let worktree = Worktree::new();
    let (db, web) = worktree.up();

    let output = worktree.run_with(&worktree.components[..1], &["up"]);

    assert_eq!(output, "web: stopped\ndb: unchanged\n");
    assert!(!alive(web));
    assert!(alive(db));
    let state = std::fs::read_to_string(worktree.path(".berth/state.json")).unwrap();
    assert!(!state.contains("web"), "{state}");
}
