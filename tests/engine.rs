//! The engine, through its programmatic entry point.

mod common;

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use berth::containment::{BestEffort, Containment, Member, MemoryCoverage, Start};
use berth::{Description, Error, Invocation};
use common::{Bystander, alive, argv, pid_from_file, plain_env, sh, wait_for};

/// A temporary worktree. Every process of its instance is stopped when the
/// value is dropped.
struct Worktree {
    dir: tempfile::TempDir,
    components: Vec<Description>,
}

impl Worktree {
    /// A worktree with one component, `web`, that runs `script` in a shell.
    fn with_web(script: &str) -> Worktree {
        Worktree {
            dir: tempfile::tempdir().unwrap(),
            components: vec![Description::process("web", sh(script))],
        }
    }

    fn root(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap()
    }

    fn identity(&self) -> String {
        berth::identity_for_root(&self.root())
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.root().join(relative)
    }

    fn try_run(&self, args: &[&str]) -> Result<String, Error> {
        run_in(Some(self.dir.path()), &self.components, args)
    }

    /// Runs berth in this worktree, and returns what it printed.
    fn run(&self, args: &[&str]) -> String {
        self.try_run(args).unwrap()
    }

    fn member_pids(&self) -> Vec<u32> {
        let members = BestEffort.members(&self.identity()).unwrap();
        members.iter().map(|member| member.pid).collect()
    }
}

impl Drop for Worktree {
    fn drop(&mut self) {
        // A test can have deleted the directory.
        if let Ok(root) = self.dir.path().canonicalize() {
            let _ = BestEffort.stop(&berth::identity_for_root(&root), None, Duration::ZERO);
        }
    }
}

fn run_in(root: Option<&Path>, components: &[Description], args: &[&str]) -> Result<String, Error> {
    let mut out = Vec::new();
    berth::run(Invocation {
        args: &argv(args),
        root,
        components,
        env: &plain_env(),
        containment: &BestEffort,
        out: &mut out,
        machine: berth::Machine::default(),
    })?;
    Ok(String::from_utf8(out).unwrap())
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

fn git(dir: &Path, args: &[&str]) -> bool {
    Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("HOME", dir)
        .output()
        .unwrap()
        .status
        .success()
}

#[test]
fn up_starts_the_component_and_returns_while_it_runs() {
    let worktree = Worktree::with_web("echo $$ > web.pid; exec sleep 30");

    let started = Instant::now();
    let output = worktree.run(&["up"]);

    assert!(started.elapsed() < Duration::from_secs(5), "up waited for the component");
    assert_eq!(output, "web: started\n");
    let pid = pid_from_file(&worktree.path("web.pid"));
    assert!(alive(pid));
    assert_eq!(worktree.member_pids(), vec![pid]);
}

#[test]
fn the_component_is_told_the_identity_of_its_worktree() {
    let worktree = Worktree::with_web("echo $BERTH_IDENTITY > identity; exec sleep 30");
    worktree.run(&["up"]);

    wait_for("the component to write the identity", || {
        read(&worktree.path("identity")).ends_with('\n')
    });
    let identity = read(&worktree.path("identity"));
    // A temporary directory's name has no character that is replaced.
    let root = worktree.root();
    let name = root.file_name().unwrap().to_str().unwrap();
    let (prefix, hash) = identity.trim_end().rsplit_once('-').unwrap();
    assert_eq!(prefix, name);
    assert_eq!(hash.len(), 8);
    assert!(hash.chars().all(|c| c.is_ascii_hexdigit()));
    assert_eq!(identity.trim_end(), worktree.identity());
}

#[test]
fn status_reports_the_component_as_stopped_then_running_then_stopped() {
    let worktree = Worktree::with_web("exec sleep 30");
    let state = |status: String| status.lines().find(|line| line.starts_with("web: ")).map(str::to_string);

    assert_eq!(state(worktree.run(&["status"])).as_deref(), Some("web: stopped"));
    worktree.run(&["up"]);
    assert_eq!(state(worktree.run(&["status"])).as_deref(), Some("web: running, ready"));
    worktree.run(&["stop"]);
    assert_eq!(state(worktree.run(&["status"])).as_deref(), Some("web: stopped"));
}

#[test]
fn status_reports_a_component_that_exited_on_its_own_as_stopped() {
    let worktree = Worktree::with_web("exit 0");
    worktree.run(&["up"]);

    wait_for("the component to exit", || worktree.member_pids().is_empty());
    let status = worktree.run(&["status"]);
    assert!(status.starts_with(&format!("instance {}\n", worktree.identity())), "{status}");
    assert!(status.contains("\nweb: stopped\n"), "{status}");
}

#[test]
fn stop_kills_the_component_and_its_descendants_and_nothing_else_in_the_worktree() {
    let worktree = Worktree::with_web("sleep 30 & echo $! > grandchild.pid; echo $$ > web.pid; wait");
    // Same directory and same command line as the instance's own process.
    let bystander = Bystander::in_dir(&worktree.root());
    worktree.run(&["up"]);
    let web = pid_from_file(&worktree.path("web.pid"));
    let grandchild = pid_from_file(&worktree.path("grandchild.pid"));
    assert!(alive(web) && alive(grandchild));

    let output = worktree.run(&["stop"]);

    assert_eq!(output, format!("stopped {}\n", worktree.identity()));
    wait_for("the component to die", || !alive(web));
    wait_for("the grandchild to die", || !alive(grandchild));
    assert!(alive(bystander.pid()), "stop killed an unrelated process in the worktree");
}

#[test]
fn stop_keeps_the_instance_directory_except_the_state() {
    let worktree = Worktree::with_web("echo hello; exec sleep 30");
    worktree.run(&["up"]);
    let log = worktree.path(".berth/logs/web.log");
    wait_for("the log", || read(&log) == "hello\n");
    assert!(worktree.path(".berth/state.json").exists());

    worktree.run(&["stop"]);

    assert!(!worktree.path(".berth/state.json").exists());
    assert_eq!(read(&log), "hello\n");
}

#[test]
fn stop_works_when_nothing_was_started() {
    let worktree = Worktree::with_web("exec sleep 30");
    assert_eq!(worktree.run(&["stop"]), format!("stopped {}\n", worktree.identity()));
}

#[test]
fn the_log_starts_over_each_time_the_component_starts() {
    let worktree = Worktree::with_web("echo run $$; exec sleep 30");
    let log = worktree.path(".berth/logs/web.log");

    worktree.run(&["up"]);
    let first = worktree.member_pids()[0];
    wait_for("the first run's log", || read(&log) == format!("run {first}\n"));
    worktree.run(&["stop"]);
    worktree.run(&["up"]);

    let second = worktree.member_pids()[0];
    assert_ne!(first, second);
    wait_for("a log that holds only the second run", || read(&log) == format!("run {second}\n"));
}

#[test]
fn the_component_runs_in_the_root_with_the_callers_environment() {
    let worktree = Worktree::with_web("echo $GREETING ${HOME-no-home}; pwd; echo done; exec sleep 30");
    let mut env = plain_env();
    env.insert("GREETING".to_string(), "hello".to_string());

    berth::run(Invocation {
        args: &argv(&["up"]),
        root: Some(worktree.dir.path()),
        components: &worktree.components,
        env: &env,
        containment: &BestEffort,
        out: &mut Vec::new(),
        machine: berth::Machine::default(),
    })
    .unwrap();

    let log = worktree.path(".berth/logs/web.log");
    wait_for("the component's output", || read(&log).ends_with("done\n"));
    assert_eq!(read(&log), format!("hello no-home\n{}\ndone\n", worktree.root().display()));
}

#[test]
fn up_leaves_a_running_component_alone() {
    let worktree = Worktree::with_web("exec sleep 30");
    worktree.run(&["up"]);
    let before = worktree.member_pids();

    assert_eq!(worktree.run(&["up"]), "web: unchanged\n");
    assert_eq!(worktree.member_pids(), before);
}

#[test]
fn up_fails_with_a_message_that_names_the_component_that_cannot_start() {
    let mut worktree = Worktree::with_web("exec sleep 30");
    worktree.components = vec![Description::process("web", argv(&["/no/such/program"]))];

    let error = worktree.try_run(&["up"]).unwrap_err().to_string();

    assert!(error.contains("web") && error.contains("/no/such/program"), "{error}");
    assert!(!error.contains('\n'), "{error}");
}

#[test]
fn up_makes_version_control_ignore_the_instance_directory() {
    let worktree = Worktree::with_web("exec sleep 30");
    assert!(git(&worktree.root(), &["init", "-q"]));
    assert!(!git(&worktree.root(), &["check-ignore", "-q", ".berth/state.json"]));

    worktree.run(&["up"]);
    worktree.run(&["stop"]);
    worktree.run(&["up"]);

    assert!(git(&worktree.root(), &["check-ignore", "-q", ".berth/state.json"]));
    let exclude = read(&worktree.path(".git/info/exclude"));
    assert_eq!(exclude.matches("/.berth/").count(), 1, "{exclude}");
}

#[test]
fn up_in_a_linked_worktree_makes_version_control_ignore_its_instance_directory() {
    let main = tempfile::tempdir().unwrap();
    let mut worktree = Worktree::with_web("exec sleep 30");
    worktree.dir = tempfile::tempdir().unwrap();
    assert!(git(main.path(), &["init", "-q"]));
    assert!(git(
        main.path(),
        &["-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "-q", "--allow-empty", "-m", "first"]
    ));
    let linked = worktree.dir.path().join("linked");
    assert!(git(main.path(), &["worktree", "add", "-q", linked.to_str().unwrap()]));

    run_in(Some(&linked), &worktree.components, &["up"]).unwrap();
    let identity = berth::identity_for_root(&linked.canonicalize().unwrap());
    BestEffort.stop(&identity, None, Duration::ZERO).unwrap();

    assert!(git(&linked, &["check-ignore", "-q", ".berth/state.json"]));
    assert!(linked.join(".git").is_file(), "berth replaced the worktree's .git file");
}

#[test]
fn up_works_in_a_directory_that_is_not_under_version_control() {
    let worktree = Worktree::with_web("exec sleep 30");
    worktree.run(&["up"]);
    assert!(!worktree.path(".git").exists());
    assert_eq!(worktree.member_pids().len(), 1);
}

#[test]
fn a_leading_worktree_option_points_the_command_at_another_worktree() {
    let here = Worktree::with_web("exec sleep 30");
    let there = Worktree::with_web("exec sleep 30");
    let there_root = there.root();
    let there_root = there_root.to_str().unwrap();

    here.run(&["--worktree", there_root, "up"]);

    assert_eq!(there.member_pids().len(), 1);
    assert!(there.path(".berth").is_dir());
    assert_eq!(here.member_pids(), Vec::<u32>::new());
    assert!(!here.path(".berth").exists());
    let status = here.run(&["--worktree", there_root, "status"]);
    assert!(status.starts_with(&format!("instance {}\n", there.identity())), "{status}");
    assert!(status.contains("\nweb: running, ready\n"), "{status}");
    here.run(&[&format!("--worktree={there_root}"), "stop"]);
    assert_eq!(there.member_pids(), Vec::<u32>::new());
}

#[test]
fn a_command_outside_any_worktree_fails_unless_it_names_a_worktree() {
    let worktree = Worktree::with_web("exec sleep 30");

    let error = run_in(None, &worktree.components, &["status"]).unwrap_err().to_string();
    assert_eq!(
        error,
        "the current directory is not in a git worktree: run berth in one, or name one with --worktree PATH"
    );

    let root = worktree.root();
    let output = run_in(None, &worktree.components, &["--worktree", root.to_str().unwrap(), "status"]);
    let output = output.unwrap();
    assert!(output.starts_with(&format!("instance {}\n", worktree.identity())), "{output}");
    assert!(output.contains("\nweb: stopped\n"), "{output}");
}

#[test]
fn root_is_an_unknown_option() {
    let here = Worktree::with_web("exec sleep 30");
    let there = Worktree::with_web("exec sleep 30");
    let there_root = there.root();
    let there_root = there_root.to_str().unwrap();
    for args in [&["--root", there_root, "status"][..], &[&format!("--root={there_root}"), "status"]] {
        let error = here.try_run(args).unwrap_err().to_string();
        assert_eq!(error, "invalid option '--root' (see berth --help)", "{args:?}");
        let error = run_in(None, &there.components, args).unwrap_err().to_string();
        assert_eq!(error, "invalid option '--root' (see berth --help)", "{args:?}");
    }
}

#[test]
fn a_root_that_is_not_a_directory_is_an_error_that_names_it() {
    let worktree = Worktree::with_web("exec sleep 30");
    for command in [&["up"][..], &["logs", "web"], &["restart", "web"]] {
        let args = [&["--worktree", "/no/such/worktree"], command].concat();
        let error = worktree.try_run(&args).unwrap_err();
        assert_eq!(error.to_string(), "/no/such/worktree is not a directory", "{command:?}");
    }
    let file = worktree.path("file");
    std::fs::write(&file, "").unwrap();
    for command in ["up", "status", "stop", "down"] {
        let error = worktree.try_run(&["--worktree", file.to_str().unwrap(), command]).unwrap_err();
        assert_eq!(error.to_string(), format!("{} is not a directory", file.display()), "{command}");
    }
}

#[test]
fn status_stop_and_down_act_on_the_instance_of_a_root_that_was_deleted() {
    let worktree = Worktree::with_web("exec sleep 30");
    let (root, identity) = (worktree.root(), worktree.identity());
    worktree.run(&["up"]);
    let pids = worktree.member_pids();
    assert_eq!(pids.len(), 1);
    // Stops the instance when an assertion below fails.
    struct Stopped(String);
    impl Drop for Stopped {
        fn drop(&mut self) {
            let _ = BestEffort.stop(&self.0, None, Duration::ZERO);
        }
    }
    let _stopped = Stopped(identity.clone());
    std::fs::remove_dir_all(&root).unwrap();
    let run = |command: &str| {
        run_in(None, &worktree.components, &["--worktree", root.to_str().unwrap(), command]).unwrap()
    };

    let status = run("status");
    assert!(status.starts_with(&format!("instance {identity}\n")), "{status}");
    assert!(status.contains(&format!("\n  {} web\n", pids[0])), "{status}");

    assert_eq!(run("stop"), format!("stopped {identity}\n"));
    assert!(!alive(pids[0]));
    assert!(run("down").starts_with(&format!("removed {identity}")));
    assert!(!root.exists());
}

#[test]
fn bad_arguments_fail_with_one_line_and_start_nothing() {
    let worktree = Worktree::with_web("exec sleep 30");
    for (args, expected) in [
        (&["launch"][..], "unknown command \"launch\""),
        (&[][..], "no command given"),
        (&["up", "--frobnicate"][..], "--frobnicate"),
        (&["up", "extra"][..], "extra"),
        (&["--worktree"][..], "--worktree"),
    ] {
        let error = worktree.try_run(args).unwrap_err().to_string();
        assert!(error.contains(expected), "{args:?}: {error}");
        assert!(!error.contains('\n'), "{args:?}: {error}");
    }
    assert_eq!(worktree.member_pids(), Vec::<u32>::new());
    assert!(!worktree.path(".berth").exists());
}

/// A containment that starts nothing and records each call to `stop`.
#[derive(Default)]
struct Recording {
    stops: RefCell<Vec<(String, Option<String>, Duration)>>,
}

impl Containment for Recording {
    fn start(&self, _start: &Start) -> Result<u32, Error> {
        Ok(1)
    }
    fn members(&self, _identity: &str) -> Result<Vec<Member>, Error> {
        Ok(Vec::new())
    }
    fn stop(&self, identity: &str, component: Option<&str>, grace: Duration) -> Result<(), Error> {
        let call = (identity.to_string(), component.map(str::to_string), grace);
        self.stops.borrow_mut().push(call);
        Ok(())
    }
    fn limit_memory(&self, _identity: &str, _bytes: Option<u64>) -> Result<MemoryCoverage, Error> {
        Ok(MemoryCoverage::NotEnforced)
    }
}

#[test]
fn stop_stops_the_component_and_then_the_whole_instance_with_a_grace_period_of_ten_seconds() {
    let worktree = Worktree::with_web("exec sleep 30");
    let containment = Recording::default();

    berth::run(Invocation {
        args: &argv(&["stop"]),
        root: Some(worktree.dir.path()),
        components: &worktree.components,
        env: &BTreeMap::new(),
        containment: &containment,
        out: &mut Vec::new(),
        machine: berth::Machine::default(),
    })
    .unwrap();

    assert_eq!(
        containment.stops.into_inner(),
        vec![
            (worktree.identity(), Some("web".to_string()), Duration::from_secs(10)),
            (worktree.identity(), None, Duration::from_secs(10)),
        ]
    );
}
