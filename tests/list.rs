//! `list`, and the record of instances that `up` writes and `down` removes,
//! through the engine's entry point. The worktrees are real git worktrees.
//! The components are fake, and so is the containment, which lists the
//! processes that a test gave it for an identity.

mod common;

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;
use std::time::Duration;

use berth::containment::{Containment, Member, MemoryCoverage, Start};
use berth::{Data, Description, Error, Invocation};
use serde_json::json;

/// A containment that starts and stops nothing, and lists the members that a
/// test gave it, by identity.
#[derive(Default)]
struct Fake {
    members: RefCell<BTreeMap<String, Vec<Member>>>,
}

impl Containment for Fake {
    fn start(&self, start: &Start) -> Result<u32, Error> {
        panic!("a fake component started the process {:?}", start.command)
    }
    fn members(&self, identity: &str) -> Result<Vec<Member>, Error> {
        Ok(self.members.borrow().get(identity).cloned().unwrap_or_default())
    }
    fn stop(&self, _identity: &str, _component: Option<&str>, _grace: Duration) -> Result<(), Error> {
        Ok(())
    }
    fn limit_memory(&self, _identity: &str, _bytes: Option<u64>) -> Result<MemoryCoverage, Error> {
        Ok(MemoryCoverage::NotEnforced)
    }
}

fn git(dir: &Path, args: &[&str]) {
    let output = Command::new("git")
        .args(["-c", "user.name=berth", "-c", "user.email=berth@example.com"])
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("HOME", dir)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}: {output:?}");
}

/// The identity of the instance of the worktree at `root`.
fn identity(root: &Path) -> String {
    berth::identity_for_root(root)
}

/// A machine: a directory that holds the worktrees of a test, a state home
/// of its own, and the hooks that ran.
struct Machine {
    dir: tempfile::TempDir,
    containment: Fake,
    /// The hooks that ran since the last look, each as `HOOK NAME`.
    hooks: Rc<RefCell<Vec<String>>>,
    env: BTreeMap<String, String>,
}

impl Machine {
    fn new() -> Machine {
        let dir = tempfile::tempdir().unwrap();
        let mut env = common::plain_env();
        let state_home = dir.path().canonicalize().unwrap().join("state");
        env.insert("XDG_STATE_HOME".to_string(), state_home.to_str().unwrap().to_string());
        Machine { dir, containment: Fake::default(), hooks: Rc::default(), env }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(name)
    }

    /// Makes a repository whose main worktree is the directory `name`, and
    /// returns that worktree's root.
    fn repository(&self, name: &str) -> PathBuf {
        let root = self.path(name);
        std::fs::create_dir(&root).unwrap();
        git(&root, &["init", "--quiet"]);
        git(&root, &["commit", "--quiet", "--allow-empty", "-m", "first"]);
        root
    }

    /// Adds the directory `name` as a linked worktree of the repository of
    /// the worktree at `main`, and returns the new worktree's root.
    fn linked_worktree(&self, main: &Path, name: &str) -> PathBuf {
        let root = self.path(name);
        git(main, &["worktree", "add", "--quiet", "--detach", root.to_str().unwrap()]);
        root
    }

    /// The components of every worktree: `web` and `db`. Each has a start
    /// hook, and a status hook that says that the component runs when the
    /// instance saved a state for it.
    fn components(&self) -> Vec<Description> {
        let component = |name: &'static str| {
            let mut description = Description::named(name);
            for hook in ["start", "stop", "status", "ready"] {
                let hooks = self.hooks.clone();
                description = description.hook(hook, move |_, context| {
                    hooks.borrow_mut().push(format!("{hook} {name}"));
                    Ok(match hook {
                        "start" => json!({ "started": name }),
                        "status" if context["state"].is_null() => json!({ "state": "stopped" }),
                        "status" => json!({ "state": "running" }),
                        "ready" => json!(true),
                        _ => Data::Null,
                    })
                });
            }
            description
        };
        vec![component("web"), component("db")]
    }

    /// Runs berth with the current directory in the worktree at `root`, or
    /// in no worktree, and returns what it printed and its result.
    fn try_run(&self, root: Option<&Path>, args: &[&str]) -> (String, Result<(), Error>) {
        let mut out = Vec::new();
        let result = berth::run(Invocation {
            args: &common::argv(args),
            root,
            components: &self.components(),
            env: &self.env,
            containment: &self.containment,
            out: &mut out,
            machine: berth::Machine { port_is_free: Some(&|_| true), ..Default::default() },
        });
        (String::from_utf8(out).unwrap(), result)
    }

    /// Runs berth in the worktree at `root`, and returns what it printed.
    fn run(&self, root: &Path, args: &[&str]) -> String {
        let (out, result) = self.try_run(Some(root), args);
        result.unwrap_or_else(|error| panic!("berth {args:?} failed: {error}\n{out}"));
        out
    }

    /// Runs berth in no worktree, and returns what it printed.
    fn run_outside(&self, args: &[&str]) -> String {
        let (out, result) = self.try_run(None, args);
        result.unwrap_or_else(|error| panic!("berth {args:?} failed: {error}\n{out}"));
        out
    }

    /// Gives the instance of the worktree at `root` one process of the
    /// component `component`.
    fn give_process(&self, root: &Path, pid: u32, component: &str) {
        let member = Member { pid, component: Some(component.to_string()) };
        self.containment.members.borrow_mut().entry(identity(root)).or_default().push(member);
    }
}

/// The lines of `listed` as the words of each line, so that a test does not
/// depend on the width of a column.
fn lines(listed: &str) -> Vec<String> {
    listed.lines().map(|line| line.split_whitespace().collect::<Vec<_>>().join(" ")).collect()
}

#[test]
fn list_shows_the_instances_of_the_repository_and_list_all_shows_every_instance() {
    let machine = Machine::new();
    let app = machine.repository("app");
    let feature = machine.linked_worktree(&app, "feature");
    let other = machine.repository("other");
    for root in [&app, &feature, &other] {
        machine.run(root, &["up"]);
    }

    let line = |root: &Path| format!("{} {} running: db, web", identity(root), root.display());
    assert_eq!(lines(&machine.run(&app, &["list"])), [line(&app), line(&feature)]);
    assert_eq!(lines(&machine.run(&feature, &["list"])), [line(&app), line(&feature)]);
    assert_eq!(lines(&machine.run(&other, &["list"])), [line(&other)]);
    assert_eq!(lines(&machine.run(&app, &["list", "--all"])), [line(&app), line(&feature), line(&other)]);
}

#[test]
fn a_stopped_instance_is_listed_as_stopped() {
    let machine = Machine::new();
    let app = machine.repository("app");
    machine.run(&app, &["up"]);
    machine.run(&app, &["stop"]);

    assert_eq!(machine.run(&app, &["list"]), format!("{}  {}  stopped\n", identity(&app), app.display()));
}

#[test]
fn an_instance_with_a_process_is_running_though_its_state_names_no_component() {
    let machine = Machine::new();
    let app = machine.repository("app");
    machine.run(&app, &["up"]);
    machine.run(&app, &["stop"]);
    machine.give_process(&app, 4242, "web");

    assert_eq!(
        machine.run(&app, &["list"]),
        format!("{}  {}  running: web\n", identity(&app), app.display())
    );
}

#[test]
fn the_columns_of_the_lines_are_aligned() {
    let machine = Machine::new();
    let app = machine.repository("app");
    let feature = machine.linked_worktree(&app, "feature-with-a-long-name");
    machine.run(&app, &["up"]);
    machine.run(&feature, &["up"]);
    machine.run(&app, &["stop"]);

    let listed = machine.run(&app, &["list"]);

    let starts: Vec<_> = listed.lines().map(|line| line.find("running").or(line.find("stopped"))).collect();
    assert_eq!(starts[0], starts[1], "{listed}");
    assert!(listed.lines().all(|line| line == line.trim_end()), "{listed:?}");
}

#[test]
fn an_instance_whose_worktree_was_deleted_is_listed_with_the_mark() {
    let machine = Machine::new();
    let app = machine.repository("app");
    let feature = machine.linked_worktree(&app, "feature");
    machine.run(&app, &["up"]);
    machine.run(&feature, &["up"]);
    machine.run(&app, &["stop"]);
    std::fs::remove_dir_all(&feature).unwrap();

    let expected = [
        format!("{} {} stopped", identity(&app), app.display()),
        format!("{} {} stopped (the worktree is deleted)", identity(&feature), feature.display()),
    ];
    assert_eq!(lines(&machine.run(&app, &["list"])), expected);
    assert_eq!(lines(&machine.run_outside(&["list", "--all"])), expected);

    // Its processes outlive the directory.
    machine.give_process(&feature, 77, "db");
    assert_eq!(
        lines(&machine.run(&app, &["list"]))[1],
        format!("{} {} running: db (the worktree is deleted)", identity(&feature), feature.display())
    );
}

#[test]
fn an_instance_whose_directory_was_deleted_by_hand_stays_listed() {
    let machine = Machine::new();
    let app = machine.repository("app");
    machine.run(&app, &["up"]);
    std::fs::remove_dir_all(app.join(".berth")).unwrap();

    assert_eq!(machine.run(&app, &["list"]), format!("{}  {}  stopped\n", identity(&app), app.display()));
}

#[test]
fn down_takes_the_instance_off_the_list() {
    let machine = Machine::new();
    let app = machine.repository("app");
    let feature = machine.linked_worktree(&app, "feature");
    machine.run(&app, &["up"]);
    machine.run(&feature, &["up"]);

    machine.run(&feature, &["down"]);

    assert_eq!(
        machine.run(&app, &["list", "--all"]),
        format!("{}  {}  running: db, web\n", identity(&app), app.display())
    );
    machine.run(&app, &["down"]);
    assert_eq!(machine.run(&app, &["list", "--all"]), "no instances\n");
    assert_eq!(machine.run(&app, &["list"]), "this repository has no instances\n");
}

#[test]
fn down_takes_the_instance_of_a_deleted_worktree_off_the_list() {
    let machine = Machine::new();
    let app = machine.repository("app");
    machine.run(&app, &["up"]);
    std::fs::remove_dir_all(&app).unwrap();

    machine.run_outside(&["--worktree", app.to_str().unwrap(), "down"]);

    assert_eq!(machine.run_outside(&["list", "--all"]), "no instances\n");
}

#[test]
fn id_names_the_instance_that_list_printed_from_outside_every_worktree() {
    let machine = Machine::new();
    let app = machine.repository("app");
    let feature = machine.linked_worktree(&app, "feature");
    machine.run(&app, &["up"]);
    machine.run(&feature, &["up"]);
    let listed = machine.run_outside(&["list", "--all"]);
    let printed = listed.lines().nth(1).unwrap().split_whitespace().next().unwrap().to_string();

    let status: Data = serde_json::from_str(&machine.run_outside(&["--id", &printed, "status", "--json"])).unwrap();

    assert_eq!(status["identity"], json!(identity(&feature)));
    assert_eq!(status["root"], json!(feature));
    assert_eq!(status["components"]["web"]["state"], json!("running"));
}

#[test]
fn id_and_worktree_list_the_repository_of_an_instance_whose_worktree_was_deleted() {
    let machine = Machine::new();
    let app = machine.repository("app");
    let feature = machine.linked_worktree(&app, "feature");
    let other = machine.repository("other");
    for root in [&app, &feature, &other] {
        machine.run(root, &["up"]);
    }
    std::fs::remove_dir_all(&feature).unwrap();

    let expected = [
        format!("{} {} running: db, web", identity(&app), app.display()),
        format!("{} {} stopped (the worktree is deleted)", identity(&feature), feature.display()),
    ];
    assert_eq!(lines(&machine.run_outside(&["--id", &identity(&feature), "list"])), expected);
    assert_eq!(lines(&machine.run_outside(&["--worktree", feature.to_str().unwrap(), "list"])), expected);
}

#[test]
fn worktree_list_fails_for_a_deleted_path_that_has_no_record() {
    let machine = Machine::new();
    let app = machine.repository("app");
    machine.run(&app, &["up"]);
    let gone = machine.path("gone");

    let (out, result) = machine.try_run(None, &["--worktree", gone.to_str().unwrap(), "list"]);

    assert_eq!(out, "");
    assert_eq!(
        result.unwrap_err().to_string(),
        format!(
            "{} is not the root of a git worktree, so it has no repository whose instances to list: \
             berth list --all lists every instance",
            gone.display()
        )
    );
}

#[test]
fn id_overrides_the_worktree_of_the_current_directory_for_every_command() {
    let machine = Machine::new();
    let app = machine.repository("app");
    let feature = machine.linked_worktree(&app, "feature");
    machine.run(&app, &["up"]);
    machine.run(&feature, &["up"]);
    machine.hooks.take();
    let id = identity(&feature);

    machine.run(&app, &["--id", &id, "restart", "web"]);
    assert_eq!(machine.hooks.take(), ["stop web", "start web"]);
    machine.run(&app, &["--id", &id, "stop"]);
    machine.run(&app, &["--id", &id, "up", "--without", "db"]);

    assert_eq!(
        lines(&machine.run(&app, &["--id", &id, "list"])),
        [
            format!("{} {} running: db, web", identity(&app), app.display()),
            format!("{id} {} running: web", feature.display()),
        ]
    );
}

#[test]
fn id_down_removes_the_instance_of_a_deleted_worktree_and_takes_it_off_the_list() {
    let machine = Machine::new();
    let app = machine.repository("app");
    let feature = machine.linked_worktree(&app, "feature");
    machine.run(&app, &["up"]);
    machine.run(&feature, &["up"]);
    std::fs::remove_dir_all(&feature).unwrap();
    let id = identity(&feature);
    let status: Data = serde_json::from_str(&machine.run_outside(&["--id", &id, "status", "--json"])).unwrap();
    assert_eq!(status["root"], json!(feature));

    machine.run_outside(&["--id", &id, "down"]);

    assert_eq!(
        machine.run_outside(&["list", "--all"]),
        format!("{}  {}  running: db, web\n", identity(&app), app.display())
    );
    let (_, result) = machine.try_run(None, &["--id", &id, "status"]);
    assert!(result.unwrap_err().to_string().starts_with("no instance has the identity"));
}

#[test]
fn an_identity_without_a_record_and_a_prefix_of_an_identity_fail_and_name_list_all() {
    let machine = Machine::new();
    let app = machine.repository("app");
    machine.run(&app, &["up"]);
    let id = identity(&app);
    let no_instance = |given: &str| {
        format!(
            "no instance has the identity \"{given}\": berth list --all lists every instance with its \
             identity, and --id takes a whole identity"
        )
    };

    for given in ["other-00000000", "app", &id[..id.len() - 1], "", "../instances/app"] {
        for command in ["status", "down", "list"] {
            let (out, result) = machine.try_run(Some(&app), &["--id", given, command]);
            assert_eq!(out, "");
            assert_eq!(result.unwrap_err().to_string(), no_instance(given));
        }
    }
    // The instance of the current worktree was not acted on.
    assert_eq!(machine.run(&app, &["list"]), format!("{id}  {}  running: db, web\n", app.display()));
}

#[test]
fn id_together_with_worktree_fails() {
    let machine = Machine::new();
    let app = machine.repository("app");
    machine.run(&app, &["up"]);
    let (id, path) = (identity(&app), app.to_str().unwrap());

    for args in [["--id", &id, "--worktree", path, "status"], ["--worktree", path, "--id", &id, "status"]] {
        let (out, result) = machine.try_run(None, &args);
        assert_eq!(out, "");
        assert_eq!(
            result.unwrap_err().to_string(),
            "--id and --worktree both name an instance: give one of them (see berth --help)"
        );
    }
}

#[test]
fn id_fails_with_the_reason_without_a_state_home() {
    let mut machine = Machine::new();
    let app = machine.repository("app");
    machine.run(&app, &["up"]);
    machine.env.remove("XDG_STATE_HOME");
    machine.env.remove("HOME");

    let (_, result) = machine.try_run(Some(&app), &["--id", &identity(&app), "status"]);

    assert_eq!(
        result.unwrap_err().to_string(),
        format!(
            "cannot find the instance \"{}\": berth keeps its record of instances under XDG_STATE_HOME, or \
             under .local/state in HOME, and the environment gives neither an absolute XDG_STATE_HOME nor a HOME",
            identity(&app)
        )
    );
}

#[test]
fn the_usage_text_describes_id_and_help_needs_no_record() {
    let machine = Machine::new();

    let help = machine.run_outside(&["--id", "none-00000000", "--help"]);

    for line in [
        "Usage: berth [--worktree PATH | --id IDENTITY] COMMAND [OPTIONS]",
        "  --id IDENTITY    Act on the instance with the identity IDENTITY, as berth",
    ] {
        assert!(help.lines().any(|found| found == line), "{line:?} is missing from:\n{help}");
    }
}

#[test]
fn only_up_writes_the_record() {
    let machine = Machine::new();
    let app = machine.repository("app");
    machine.run(&app, &["up"]);
    let records = machine.path("state").join("berth/instances");
    let record = records.join(format!("{}.json", identity(&app)));
    assert_eq!(
        serde_json::from_str::<Data>(&std::fs::read_to_string(&record).unwrap()).unwrap(),
        json!({ "root": app, "instance_dir": app.join(".berth"), "git_dir": app.join(".git") })
    );
    std::fs::remove_file(&record).unwrap();

    machine.run(&app, &["status"]);
    machine.run(&app, &["restart", "web"]);
    std::fs::create_dir(app.join(".berth/logs")).unwrap();
    std::fs::write(app.join(".berth/logs/web.log"), "").unwrap();
    machine.run(&app, &["logs", "web"]);
    machine.run(&app, &["stop"]);

    assert_eq!(std::fs::read_dir(&records).unwrap().count(), 0);
    assert_eq!(machine.run(&app, &["list", "--all"]), "no instances\n");
}

#[test]
fn list_outside_a_worktree_fails_and_names_list_all_which_works_there() {
    let machine = Machine::new();
    let app = machine.repository("app");
    machine.run(&app, &["up"]);

    let (out, result) = machine.try_run(None, &["list"]);
    assert_eq!(out, "");
    assert_eq!(
        result.unwrap_err().to_string(),
        "the current directory is not in a git worktree, so it has no repository whose instances to list: \
         berth list --all lists every instance"
    );

    assert_eq!(
        machine.run_outside(&["list", "--all"]),
        format!("{}  {}  running: db, web\n", identity(&app), app.display())
    );
}

#[test]
fn list_json_prints_an_array_with_one_object_for_each_instance() {
    let machine = Machine::new();
    let app = machine.repository("app");
    let feature = machine.linked_worktree(&app, "feature");
    machine.run(&app, &["up"]);
    machine.run(&feature, &["up"]);
    machine.run(&feature, &["stop"]);
    machine.give_process(&app, 4242, "web");

    let listed: Data = serde_json::from_str(&machine.run(&app, &["list", "--json"])).unwrap();

    assert_eq!(
        listed,
        json!([
            {
                "identity": identity(&app),
                "root": app,
                "instance_dir": app.join(".berth"),
                "state": "running",
                "components": ["db", "web"],
                "processes": [{ "pid": 4242, "component": "web" }],
            },
            {
                "identity": identity(&feature),
                "root": feature,
                "instance_dir": feature.join(".berth"),
                "state": "stopped",
                "components": [],
                "processes": [],
            },
        ])
    );
    let all: Data = serde_json::from_str(&machine.run_outside(&["list", "--all", "--json"])).unwrap();
    assert_eq!(all, listed);
    machine.run(&app, &["down"]);
    machine.run(&feature, &["down"]);
    assert_eq!(machine.run_outside(&["list", "--json", "--all"]), "[]\n");
}

#[test]
fn list_reads_the_saved_state_from_the_instance_directory_that_the_config_file_names() {
    let mut machine = Machine::new();
    let config_home = machine.path("config");
    std::fs::create_dir_all(config_home.join("berth")).unwrap();
    std::fs::write(config_home.join("berth/config.toml"), "instance_dir = \"local/dev-instance\"\n").unwrap();
    machine.env.insert("XDG_CONFIG_HOME".to_string(), config_home.to_str().unwrap().to_string());
    let app = machine.repository("app");
    machine.run(&app, &["up"]);
    assert!(!app.join(".berth").exists());

    let listed: Data = serde_json::from_str(&machine.run(&app, &["list", "--json"])).unwrap();

    assert_eq!(listed[0]["instance_dir"], json!(app.join("local/dev-instance")));
    // The fake containment gives the instance no process, so the state is
    // from the saved state alone.
    assert_eq!(listed[0]["state"], json!("running"));
    assert_eq!(listed[0]["components"], json!(["db", "web"]));
}

#[test]
fn up_does_its_work_and_then_fails_when_the_record_cannot_be_written() {
    let mut machine = Machine::new();
    let app = machine.repository("app");
    let file = machine.path("file");
    std::fs::write(&file, "").unwrap();
    machine.env.insert("XDG_STATE_HOME".to_string(), file.to_str().unwrap().to_string());

    let (out, result) = machine.try_run(Some(&app), &["up"]);

    assert_eq!(out, "web: started\ndb: started\n");
    let error = result.unwrap_err().to_string();
    let records = file.join("berth/instances");
    assert!(
        error.starts_with(&format!(
            "the instance is up, and berth list will not show it: cannot create {}: ",
            records.display()
        )),
        "{error}"
    );
    assert!(machine.run(&app, &["status"]).contains("web: running, ready\n"));
}

#[test]
fn without_a_state_home_up_succeeds_and_list_fails_with_the_reason() {
    let mut machine = Machine::new();
    let app = machine.repository("app");
    machine.env.remove("XDG_STATE_HOME");

    machine.run(&app, &["up"]);
    machine.run(&app, &["down"]);
    machine.run(&app, &["up"]);

    for args in [&["list"][..], &["list", "--all"]] {
        let (out, result) = machine.try_run(Some(&app), args);
        assert_eq!(out, "");
        assert_eq!(
            result.unwrap_err().to_string(),
            "cannot list the instances: berth keeps its record of instances under XDG_STATE_HOME, or under \
             .local/state in HOME, and the environment gives neither an absolute XDG_STATE_HOME nor a HOME"
        );
    }
}

#[test]
fn the_state_home_is_under_home_unless_xdg_state_home_holds_an_absolute_path() {
    let mut machine = Machine::new();
    let app = machine.repository("app");
    let home = machine.path("home");
    machine.env.insert("XDG_STATE_HOME".to_string(), "relative/state".to_string());
    machine.env.insert("HOME".to_string(), home.to_str().unwrap().to_string());

    machine.run(&app, &["up"]);

    let record = home.join(".local/state/berth/instances").join(format!("{}.json", identity(&app)));
    assert!(record.is_file(), "{}", record.display());
    assert_eq!(machine.run(&app, &["list"]), format!("{}  {}  running: db, web\n", identity(&app), app.display()));
}

#[test]
fn list_runs_no_component_hook() {
    let machine = Machine::new();
    let app = machine.repository("app");
    machine.run(&app, &["up"]);
    assert!(!machine.hooks.take().is_empty());

    for args in [&["list"][..], &["list", "--all"], &["list", "--json"]] {
        machine.run(&app, args);
    }

    assert_eq!(machine.hooks.take(), Vec::<String>::new());
}

#[test]
fn list_takes_its_own_options_only() {
    let machine = Machine::new();
    let app = machine.repository("app");

    let (_, result) = machine.try_run(Some(&app), &["status", "--all"]);
    assert_eq!(result.unwrap_err().to_string(), "invalid option '--all' (see berth --help)");
    let (_, result) = machine.try_run(Some(&app), &["list", "--wait"]);
    assert_eq!(result.unwrap_err().to_string(), "invalid option '--wait' (see berth --help)");
}

#[test]
fn the_usage_text_describes_list() {
    let machine = Machine::new();

    let help = machine.run_outside(&["--help"]);

    for line in [
        "  list    List the instances of the repository of the worktree, one line for",
        "Options of list:",
        "  --all                  List the instances of every repository. Works",
    ] {
        assert!(help.lines().any(|found| found == line), "{line:?} is missing from:\n{help}");
    }
}
