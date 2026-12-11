//! The project layers: a directory `projects/NAME` in the user directory, with
//! a `config.toml` that says which worktrees it applies to, through the
//! engine's entry point. Every test here has its own temporary home, which
//! holds the user directory and the worktree, and no test starts a process.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use berth::container::{Output, Runner};
use berth::containment::{Containment, Member, MemoryCoverage, Start};
use berth::{Clock, Error, Invocation};

/// A containment that starts nothing. It records each command that it is
/// asked to start, answers with the process id 4242, and records each stop.
#[derive(Default)]
struct Recording {
    calls: Rc<RefCell<Vec<String>>>,
}

impl Containment for Recording {
    fn start(&self, start: &Start) -> Result<u32, Error> {
        self.calls
            .borrow_mut()
            .push(format!("start {}: {}", start.component, start.command.join(" ")));
        Ok(4242)
    }
    fn members(&self, _identity: &str) -> Result<Vec<Member>, Error> {
        Ok(Vec::new())
    }
    fn stop(&self, _identity: &str, component: Option<&str>, _grace: Duration) -> Result<(), Error> {
        self.calls.borrow_mut().push(format!("kill {}", component.unwrap_or("every process")));
        Ok(())
    }
    fn limit_memory(&self, _identity: &str, _bytes: Option<u64>) -> Result<MemoryCoverage, Error> {
        Ok(MemoryCoverage::NotEnforced)
    }
}

/// A clock for commands that never wait.
struct NoWaits;

impl Clock for NoWaits {
    fn now(&self) -> Duration {
        Duration::ZERO
    }
    fn sleep(&self, _duration: Duration) {
        panic!("a test of the project layers waited")
    }
}

/// A container program that has no containers. It records the program of
/// each command that it is asked to run.
#[derive(Default)]
struct NoContainers {
    programs: RefCell<Vec<String>>,
}

impl Runner for NoContainers {
    fn run(&self, command: &[String]) -> Result<Output, Error> {
        self.programs.borrow_mut().push(command[0].clone());
        Ok(Output { success: true, stdout: String::new(), stderr: String::new() })
    }
    fn stream(
        &self,
        command: &[String],
        _line: &mut dyn FnMut(&str) -> Result<(), Error>,
    ) -> Result<bool, Error> {
        self.programs.borrow_mut().push(command[0].clone());
        Ok(true)
    }
}

/// Lua source of a component `name` that starts the process `name`, with
/// `fields` as its other fields.
fn process(name: &str, fields: &str) -> String {
    format!(
        "return {{\n\
           name = '{name}',\n\
           {fields}\n\
           start = function(context) return {{ pid = berth.start_process('{name}', {{ '{name}' }}) }} end,\n\
           stop = function(context) berth.stop_processes('{name}') end,\n\
         }}\n"
    )
}

/// A temporary home. It holds the user directory, `.config/berth`, and the
/// worktree, `work/app`.
struct Fixture {
    home: tempfile::TempDir,
    containment: Recording,
    containers: NoContainers,
}

impl Fixture {
    fn new() -> Fixture {
        let fixture = Fixture {
            home: tempfile::tempdir().unwrap(),
            containment: Recording::default(),
            containers: NoContainers::default(),
        };
        std::fs::create_dir_all(fixture.root()).unwrap();
        fixture
    }

    /// The canonical path of the home.
    fn home(&self) -> PathBuf {
        self.home.path().canonicalize().unwrap()
    }

    /// The canonical path of the worktree's root.
    fn root(&self) -> PathBuf {
        self.home().join("work/app")
    }

    /// Writes `content` to the file `name` in the worktree, and returns the
    /// file's path.
    fn in_repository(&self, name: &str, content: &str) -> PathBuf {
        write(&self.root().join(name), content)
    }

    /// Writes `content` to the file `name` in the user directory, and returns
    /// the file's path.
    fn in_user_directory(&self, name: &str, content: &str) -> PathBuf {
        write(&self.home().join(".config/berth").join(name), content)
    }

    /// Writes `content` to the file `name` of the project `project`, and
    /// returns the file's path.
    fn in_project(&self, project: &str, name: &str, content: &str) -> PathBuf {
        self.in_user_directory(&format!("projects/{project}/{name}"), content)
    }

    /// Writes the config file of the project `project`: a `paths` field that
    /// holds the worktree's root, and then `fields`. Returns the file's path.
    fn project_here(&self, project: &str, fields: &str) -> PathBuf {
        let config = format!("paths = [{:?}]\n{fields}", self.root().to_str().unwrap());
        self.in_project(project, "config.toml", &config)
    }

    /// The calls that the containment received.
    fn calls(&self) -> Vec<String> {
        self.containment.calls.borrow().clone()
    }

    /// Runs berth in the worktree `root`, with the fixture's home as `HOME`,
    /// and returns what it printed with its result. Every port is free, so
    /// that no test probes a port of the machine.
    fn run_in(&self, root: &Path, args: &[&str]) -> (String, Result<(), Error>) {
        let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        let env =
            BTreeMap::from([("HOME".to_string(), self.home().to_str().unwrap().to_string())]);
        let mut out = Vec::new();
        let result = berth::run(Invocation {
            args: &args,
            root: Some(root),
            components: &[],
            env: &env,
            containment: &self.containment,
            out: &mut out,
            machine: berth::Machine {
                clock: Some(&NoWaits),
                port_is_free: Some(&|_| true),
                containers: Some(&self.containers),
            },
        });
        (String::from_utf8(out).unwrap(), result)
    }

    /// Runs berth in the fixture's worktree, and returns what it printed.
    fn run(&self, args: &[&str]) -> Result<String, Error> {
        let (out, result) = self.run_in(&self.root(), args);
        result.map(|()| out)
    }

    /// The message of the error that the command fails with.
    fn error(&self, args: &[&str]) -> String {
        self.run(args).expect_err("the command succeeded").to_string()
    }

    /// The file `name` of the instance directory `.berth`, as JSON.
    fn saved(&self, name: &str) -> serde_json::Value {
        let text = std::fs::read_to_string(self.root().join(".berth").join(name)).unwrap();
        serde_json::from_str(&text).unwrap()
    }
}

fn write(path: &Path, content: &str) -> PathBuf {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, content).unwrap();
    path.to_path_buf()
}

#[test]
fn a_project_whose_path_is_the_worktree_root_applies_and_its_files_are_relative_to_its_directory() {
    let fixture = Fixture::new();
    fixture.project_here(
        "app",
        "components = [\"dev/web.lua\"]\nport_mapper = \"dev/ports.lua\"\n",
    );
    fixture.in_project("app", "dev/web.lua", &process("web", "ports = { 'http' },"));
    fixture.in_project("app", "dev/ports.lua", "return { port = function() return 4100 end }\n");

    assert_eq!(fixture.run(&["up"]).unwrap(), "web: started\n");

    assert_eq!(fixture.calls(), ["start web: web"]);
    assert_eq!(fixture.saved("ports.json")["web"]["http"]["port"], 4100);
}

#[test]
fn a_path_pattern_can_start_with_the_home_and_hold_a_wildcard_within_one_segment() {
    for (pattern, applies) in [
        ("~/work/app", true),
        ("~/work/*", true),
        ("~/*/a*p", true),
        ("~/work", false),
        ("~/*", false),
        ("~/work/*/app", false),
    ] {
        let fixture = Fixture::new();
        fixture.in_project(
            "app",
            "config.toml",
            &format!("paths = [\"/srv/elsewhere\", \"{pattern}\"]\ncomponents = [\"web.lua\"]\n"),
        );
        fixture.in_project("app", "web.lua", &process("web", ""));

        fixture.run(&["up"]).unwrap();

        let started = if applies { vec!["start web: web"] } else { vec![] };
        assert_eq!(fixture.calls(), started, "the pattern {pattern}");
    }
}

#[test]
fn a_project_with_neither_remotes_nor_paths_is_an_error_that_names_its_config_file() {
    for fields in ["", "remotes = []\npaths = []\n"] {
        let fixture = Fixture::new();
        let config =
            fixture.in_project("app", "config.toml", &format!("{fields}components = [\"web.lua\"]\n"));
        fixture.in_project("app", "web.lua", &process("web", ""));

        assert_eq!(
            fixture.error(&["up"]),
            format!(
                "{}: a project needs at least one entry in the field \"remotes\" or in the field \
                 \"paths\", to say which worktrees it applies to",
                config.display()
            ),
            "with the fields {fields:?}"
        );
        // The project applies to no worktree, so none of its files load.
        assert!(fixture.run_in(&fixture.root(), &["--help"]).0.ends_with("\nComponents:\n  none are loaded\n"));
    }
}

#[test]
fn a_project_with_only_remotes_is_valid_and_does_not_apply() {
    let fixture = Fixture::new();
    fixture.in_project(
        "app",
        "config.toml",
        "remotes = [\"git@github.com:example/app.git\"]\ncomponents = [\"web.lua\"]\n",
    );
    fixture.in_project("app", "web.lua", &process("web", ""));

    fixture.run(&["up"]).unwrap();

    assert_eq!(fixture.calls(), [] as [&str; 0]);
}

#[test]
fn a_field_of_a_project_other_than_the_config_fields_remotes_and_paths_is_an_error() {
    let fixture = Fixture::new();
    let config = fixture.project_here("app", "remotes = []\nurls = [\"example.com/app\"]\n");

    assert_eq!(
        fixture.error(&["up"]),
        format!(
            "{}: unknown field \"urls\" (the fields are: components, container_program, \
             default_options, instance_dir, paths, port_mapper, remotes)",
            config.display()
        )
    );
}

#[test]
fn a_project_accepts_every_config_field_and_the_users_config_file_takes_no_match_field() {
    let fixture = Fixture::new();
    fixture.project_here(
        "app",
        "remotes = [\"https://example.com/app\"]\n\
         components = []\n\
         default_options = []\n\
         instance_dir = \"local\"\n\
         port_mapper = \"ports.lua\"\n\
         container_program = \"podman\"\n",
    );
    fixture.in_project("app", "ports.lua", "return { port = function() return 4100 end }\n");
    fixture.run(&["up"]).unwrap();

    let config = fixture.in_user_directory("config.toml", "paths = [\"/srv/app\"]\n");
    assert_eq!(
        fixture.error(&["up"]),
        format!(
            "{}: unknown field \"paths\" (the fields are: components, container_program, \
             default_options, instance_dir, port_mapper)",
            config.display()
        )
    );
}

#[test]
fn a_path_pattern_that_is_neither_absolute_nor_starts_with_the_home_is_an_error() {
    for pattern in ["work/app", "~ada/work/app", "./app", ""] {
        let fixture = Fixture::new();
        let config = fixture.in_project("app", "config.toml", &format!("paths = [\"{pattern}\"]\n"));

        assert_eq!(
            fixture.error(&["up"]),
            format!(
                "{}: the field \"paths\": the pattern \"{pattern}\" must be an absolute path, or a \
                 path from the home directory that starts with \"~/\"",
                config.display()
            )
        );
    }
}
