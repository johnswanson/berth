//! What berth shows of the configuration layers: the layers that apply in
//! `status`, the layer and file of each component and the projects in
//! `--help`, the file of a default option in `up`, and the failure of `up`
//! when nothing is configured. Every test here has its own temporary home,
//! which holds the user directory and the worktree. No test starts a process.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use berth::container::{Output, Runner};
use berth::containment::{Containment, Member, MemoryCoverage, Start};
use berth::{Clock, Description, Error, Invocation};
use serde_json::json;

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
        panic!("a test of the shown layers waited")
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
    /// The components of berth itself for the fixture's invocations.
    built_in: Vec<Description>,
    containment: Recording,
    containers: NoContainers,
}

impl Fixture {
    fn new() -> Fixture {
        let fixture = Fixture {
            home: tempfile::tempdir().unwrap(),
            built_in: Vec::new(),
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
        let env = BTreeMap::from([("HOME".to_string(), self.home().to_str().unwrap().to_string())]);
        let mut out = Vec::new();
        let result = berth::run(Invocation {
            args: &args,
            root: Some(root),
            components: &self.built_in,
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

/// A fixture with a repository file, a config file of the user directory,
/// the project `mine`, which names the worktree's root, and the project
/// `other`, which names another path. Each defines one component, in a file
/// named after the component: `api`, `tools`, `web`, and `elsewhere`.
fn with_every_kind_of_layer() -> Fixture {
    let fixture = Fixture::new();
    fixture.in_repository("berth.toml", "components = [\"api.lua\"]\n");
    fixture.in_repository("api.lua", &process("api", ""));
    fixture.in_user_directory("config.toml", "components = [\"tools.lua\"]\n");
    fixture.in_user_directory("tools.lua", &process("tools", ""));
    fixture.project_here("mine", "components = [\"web.lua\"]\n");
    fixture.in_project("mine", "web.lua", &process("web", ""));
    fixture.in_project("other", "config.toml", "paths = [\"/srv/other\"]\ncomponents = [\"elsewhere.lua\"]\n");
    fixture.in_project("other", "elsewhere.lua", &process("elsewhere", ""));
    fixture
}

#[test]
fn status_json_lists_the_layers_that_apply_with_kind_name_and_config_file() {
    let fixture = with_every_kind_of_layer();

    let status: serde_json::Value = serde_json::from_str(&fixture.run(&["status", "--json"]).unwrap()).unwrap();

    let (root, user_dir) = (fixture.root(), fixture.home().join(".config/berth"));
    assert_eq!(
        status["layers"],
        json!([
            { "kind": "repository", "name": null, "config_file": root.join("berth.toml") },
            { "kind": "user", "name": null, "config_file": user_dir.join("config.toml") },
            { "kind": "project", "name": "mine", "config_file": user_dir.join("projects/mine/config.toml") },
        ])
    );
}

#[test]
fn status_text_has_one_line_for_each_layer_that_applies_with_the_home_as_a_tilde() {
    let fixture = with_every_kind_of_layer();

    let status = fixture.run(&["status"]).unwrap();

    let lines: Vec<&str> = status.lines().filter(|line| line.starts_with("layer")).collect();
    assert_eq!(
        lines,
        [
            "layer repository: ~/work/app/berth.toml",
            "layer user: ~/.config/berth/config.toml",
            "layer project mine: ~/.config/berth/projects/mine/config.toml",
        ],
        "{status}"
    );
    assert!(status.lines().nth(2).unwrap().starts_with("layer repository"), "{status}");
}

#[test]
fn status_says_that_no_layer_applies_and_does_not_fail() {
    let fixture = Fixture::new();
    fixture.in_project("other", "config.toml", "paths = [\"/srv/other\"]\n");

    let status = fixture.run(&["status"]).unwrap();
    assert_eq!(status.lines().nth(2), Some("layers: none"), "{status}");
    let json: serde_json::Value = serde_json::from_str(&fixture.run(&["status", "--json"]).unwrap()).unwrap();
    assert_eq!(json["layers"], json!([]));
}

/// Lua source of a component that only adds the options `--edition` and
/// `--token`.
const SETTINGS: &str = "return {\n\
       name = 'settings',\n\
       options = { { name = 'edition' }, { name = 'token' } },\n\
     }\n";

#[test]
fn up_names_the_config_file_that_gives_each_default_option() {
    let fixture = with_every_kind_of_layer();
    fixture.in_repository(
        "berth.toml",
        "components = [\"api.lua\", \"settings.lua\"]\n\
         default_options = [\"--edition\", \"ee\", \"--token\", \"pro\", \"--without\", \"tools\"]\n",
    );
    fixture.in_repository("settings.lua", SETTINGS);
    fixture.in_user_directory(
        "config.toml",
        "components = [\"tools.lua\"]\ndefault_options = [\"--edition\", \"oss\"]\n",
    );
    fixture.project_here("mine", "components = [\"web.lua\"]\ndefault_options = [\"--without\", \"web\"]\n");

    let out = fixture.run(&["up"]).unwrap();

    assert_eq!(
        out,
        "from ~/work/app/berth.toml: --without tools\n\
         from ~/.config/berth/projects/mine/config.toml: --without web\n\
         from ~/.config/berth/config.toml: --edition oss\n\
         from ~/work/app/berth.toml: --token pro\n\
         api: started\n"
    );
}

/// The message of `up` when nothing is configured for the fixture's worktree.
const NOTHING_CONFIGURED: &str = "nothing is configured for this repository: no configuration that applies to \
     ~/work/app defines a component. Configuration can go in any of three places:\n\
     \x20 ~/work/app/berth.toml, for everyone who uses the repository\n\
     \x20 ~/.config/berth/config.toml, for you in every repository\n\
     \x20 ~/.config/berth/projects/NAME/config.toml, for you in the repositories that the project names";

#[test]
fn up_fails_and_writes_nothing_when_no_layer_applies() {
    let fixture = Fixture::new();

    assert_eq!(fixture.error(&["up"]), NOTHING_CONFIGURED);

    assert!(!fixture.root().join(".berth").exists(), "up made the instance directory");
    assert!(!fixture.home().join(".config").exists(), "up made the user directory");
    assert_eq!(fixture.calls(), Vec::<String>::new());
}

#[test]
fn up_fails_when_the_layers_that_apply_define_no_component_and_those_of_berth_do_not_count() {
    let mut fixture = Fixture::new();
    fixture.built_in = vec![berth::mise::component()];
    assert_eq!(fixture.error(&["up"]), NOTHING_CONFIGURED);

    // Each kind of layer applies, and none lists a component file.
    fixture.in_repository("berth.toml", "default_options = [\"--with\", \"mise\"]\n");
    fixture.in_user_directory("config.toml", "container_program = \"podman\"\n");
    fixture.project_here("mine", "instance_dir = \"instance\"\n");
    // A project that defines a component, and is for another worktree.
    fixture.in_project("other", "config.toml", "paths = [\"/srv/other\"]\ncomponents = [\"web.lua\"]\n");
    fixture.in_project("other", "web.lua", &process("web", ""));

    // With a project in the user directory, the message says where to see
    // whether it applies.
    let with_projects = format!(
        "{NOTHING_CONFIGURED}\nberth --help lists your projects, and says whether each applies to this worktree."
    );
    assert_eq!(fixture.error(&["up"]), with_projects);
    assert_eq!(fixture.error(&["up", "--with", "mise"]), with_projects);

    assert!(!fixture.root().join(".berth").exists(), "up made the default instance directory");
    assert!(!fixture.root().join("instance").exists(), "up made the instance directory");
    assert_eq!(fixture.calls(), Vec::<String>::new());

    // One component of a layer is enough.
    fixture.project_here("mine", "components = [\"web.lua\"]\n");
    fixture.in_project("mine", "web.lua", &process("web", ""));
    assert_eq!(fixture.run(&["up"]).unwrap(), "from ~/work/app/berth.toml: --with mise\nmise: started\nweb: started\n");
}

#[test]
fn stop_down_and_status_never_say_that_nothing_is_configured() {
    let mut fixture = Fixture::new();
    fixture.built_in = vec![berth::mise::component()];

    let status = fixture.run(&["status"]).unwrap();
    assert!(status.ends_with("layers: none\nevery component is off\nprocesses: none\n"), "{status}");
    assert!(fixture.run(&["status", "--json"]).is_ok());
    assert!(fixture.run(&["stop"]).unwrap().starts_with("stopped app-"));
    assert!(fixture.run(&["down"]).unwrap().starts_with("removed app-"));
    assert_eq!(fixture.calls(), ["kill every process", "kill every process"]);

    // The same with a layer that applies and defines no component.
    fixture.in_repository("berth.toml", "");
    for command in ["status", "stop", "down"] {
        assert!(fixture.run(&[command]).is_ok(), "{command}");
    }
}

#[test]
fn stop_kills_the_processes_of_an_instance_whose_configuration_is_gone() {
    let fixture = with_every_kind_of_layer();
    fixture.run(&["up"]).unwrap();
    for file in [fixture.root().join("berth.toml"), fixture.home().join(".config/berth")] {
        match file.is_dir() {
            true => std::fs::remove_dir_all(file).unwrap(),
            false => std::fs::remove_file(file).unwrap(),
        }
    }
    fixture.containment.calls.borrow_mut().clear();

    assert!(fixture.run(&["stop"]).unwrap().starts_with("stopped app-"));
    assert_eq!(fixture.calls(), ["kill every process"]);
    assert_eq!(fixture.error(&["up"]), NOTHING_CONFIGURED);
}
