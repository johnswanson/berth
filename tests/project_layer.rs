//! The project layers: a directory `projects/NAME` in the user directory, with
//! a `config.toml` that says which worktrees it applies to, through the
//! engine's entry point. Every test here has its own temporary home, which
//! holds the user directory and the worktree. No test starts a process but
//! git, which the tests of the remote match run without the network.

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
    /// The `PATH` of the invocation's environment, when it has one.
    path: Option<String>,
    containment: Recording,
    containers: NoContainers,
}

impl Fixture {
    fn new() -> Fixture {
        let fixture = Fixture {
            home: tempfile::tempdir().unwrap(),
            path: None,
            containment: Recording::default(),
            containers: NoContainers::default(),
        };
        std::fs::create_dir_all(fixture.root()).unwrap();
        fixture
    }

    /// A fixture whose worktree is the main worktree of a new git repository,
    /// and whose invocations have the `PATH` of the test, so that berth finds
    /// git.
    fn in_git_repository() -> Fixture {
        let fixture = Fixture::new().with_path(&std::env::var("PATH").unwrap());
        git(&fixture.root(), &["init", "--quiet"]);
        fixture
    }

    /// The fixture, with `path` as the `PATH` of its invocations.
    fn with_path(mut self, path: &str) -> Fixture {
        self.path = Some(path.to_string());
        self
    }

    /// Writes the config file of the project `project`: a `remotes` field
    /// that holds `url`, and the component file `web.lua`, whose component
    /// `web` starts the process `web`.
    fn project_of_remote(&self, project: &str, url: &str) {
        let config = format!("remotes = [{url:?}]\ncomponents = [\"web.lua\"]\n");
        self.in_project(project, "config.toml", &config);
        self.in_project(project, "web.lua", &process("web", ""));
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
        let mut env =
            BTreeMap::from([("HOME".to_string(), self.home().to_str().unwrap().to_string())]);
        env.extend(self.path.iter().map(|path| ("PATH".to_string(), path.clone())));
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

/// Runs git in the directory `dir` with the arguments `args`, with no
/// configuration but the repository's and with a fixed author, and panics
/// when git fails.
fn git(dir: &Path, args: &[&str]) {
    let output = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "Ada")
        .env("GIT_AUTHOR_EMAIL", "ada@example.com")
        .env("GIT_COMMITTER_NAME", "Ada")
        .env("GIT_COMMITTER_EMAIL", "ada@example.com")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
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

        // Without the project, nothing is configured.
        assert_eq!(fixture.run(&["up"]).is_ok(), applies);

        let started = if applies { vec!["start web: web"] } else { vec![] };
        assert_eq!(fixture.calls(), started, "the pattern {pattern}");
    }
}

/// Runs `up` in `fixture`, whose only configuration is the project `app`
/// with a broken config file. Checks that `up` warns of the project and then
/// fails because nothing is configured, and that `--help` loads none of the
/// project's files. Returns the fault that the warning gives.
fn up_with_only_an_ignored_project(fixture: &Fixture) -> String {
    let (out, result) = fixture.run_in(&fixture.root(), &["up"]);
    let error = result.unwrap_err().to_string();
    assert!(error.starts_with("nothing is configured for this repository"), "{error}");
    let help = fixture.run(&["--help"]).unwrap();
    assert!(help.contains("\nComponents, each under the file that defines it:\n  none are loaded\n"), "{help}");
    let start = "warning: the project app is ignored: ~/.config/berth/projects/app/config.toml: ";
    let fault = out.strip_prefix(start).and_then(|rest| rest.strip_suffix('\n'));
    fault.unwrap_or_else(|| panic!("up printed {out:?}")).to_string()
}

#[test]
fn a_project_with_neither_remotes_nor_paths_is_ignored_and_the_warning_says_why() {
    for fields in ["", "remotes = []\npaths = []\n"] {
        let fixture = Fixture::new();
        let text = format!("{fields}components = [\"web.lua\"]\n");
        fixture.in_project("app", "config.toml", &text);
        fixture.in_project("app", "web.lua", &process("web", ""));

        assert_eq!(
            up_with_only_an_ignored_project(&fixture),
            "a project needs at least one entry in the field \"remotes\" or in the field \"paths\", \
             to say which worktrees it applies to",
            "with the fields {fields:?}"
        );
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

    assert!(fixture.error(&["up"]).starts_with("nothing is configured"));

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
             default_options, instance_dir, paths, port_mapper, remotes, values)",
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
         components = [\"web.lua\"]\n\
         default_options = []\n\
         instance_dir = \"local\"\n\
         port_mapper = \"ports.lua\"\n\
         container_program = \"podman\"\n",
    );
    fixture.in_project("app", "ports.lua", "return { port = function() return 4100 end }\n");
    fixture.in_project("app", "web.lua", &process("web", ""));
    fixture.run(&["up"]).unwrap();

    let config = fixture.in_user_directory("config.toml", "paths = [\"/srv/app\"]\n");
    assert_eq!(
        fixture.error(&["up"]),
        format!(
            "{}: unknown field \"paths\" (the fields are: components, container_program, \
             default_options, instance_dir, port_mapper, values)",
            config.display()
        )
    );
}

#[test]
fn a_project_with_a_path_pattern_that_is_neither_absolute_nor_starts_with_the_home_is_ignored() {
    for pattern in ["work/app", "~ada/work/app", "./app", ""] {
        let fixture = Fixture::new();
        let root = fixture.root();
        let config = format!("paths = [{:?}, \"{pattern}\"]\n", root.to_str().unwrap());
        fixture.in_project("app", "config.toml", &config);

        assert_eq!(
            up_with_only_an_ignored_project(&fixture),
            format!(
                "the field \"paths\": the pattern \"{pattern}\" must be an absolute path, or a path \
                 from the home directory that starts with \"~/\""
            )
        );
    }
}

/// Lua source of the component `settings`, which adds the options
/// `--edition` and `--token`.
const SETTINGS: &str =
    "return { name = 'settings', options = { { name = 'edition' }, { name = 'token' } } }\n";

/// Lua source of the component `probe`, which has one port, and whose status
/// hook asks the container program.
const PROBE: &str = "return {\n\
       name = 'probe',\n\
       ports = { 'http' },\n\
       status = function(context) return berth.container_status({ name = 'probe' }, context) end,\n\
     }\n";

/// Lua source of a port mapper that gives `port` to every port.
fn mapper(port: u16) -> String {
    format!("return {{ port = function() return {port} end }}\n")
}

/// Config fields that set the instance directory to `local/NAME`, the port
/// mapper to the file `ports.lua`, and the container program to `program`.
fn single_values(name: &str, program: &str) -> String {
    format!(
        "instance_dir = \"local/{name}\"\nport_mapper = \"ports.lua\"\ncontainer_program = \"{program}\"\n"
    )
}

/// Runs `status`, and returns what the instance uses: the instance directory
/// as a path from the root, the number of the probe's port, and the container
/// program.
fn used(fixture: &Fixture) -> (String, u64, String) {
    let status = fixture.run(&["status", "--json"]).unwrap();
    let status: serde_json::Value = serde_json::from_str(&status).unwrap();
    let instance_dir = Path::new(status["instance_dir"].as_str().unwrap());
    let mut programs = fixture.containers.programs.borrow().clone();
    programs.dedup();
    assert_eq!(programs.len(), 1, "{programs:?}");
    (
        instance_dir.strip_prefix(fixture.root()).unwrap().to_str().unwrap().to_string(),
        status["ports"]["probe"]["http"]["port"].as_u64().unwrap(),
        programs.remove(0),
    )
}

/// Lua source of the component `name`, which starts the process `command`.
fn started(name: &str, command: &str) -> String {
    format!(
        "return {{\n\
           name = '{name}',\n\
           start = function() berth.start_process('{name}', {{ '{command}' }}) end,\n\
         }}\n"
    )
}

/// Lua source of the component `web`, which starts the process `command`.
fn web(command: &str) -> String {
    started("web", command)
}

#[test]
fn every_matching_project_applies_in_the_order_of_the_names_and_a_later_one_wins() {
    let fixture = Fixture::new();
    let elsewhere = fixture.home().join("work/other");
    // The projects are written out of the order of their names. The last
    // name is that of a project for another worktree.
    for (number, name, root) in [
        (2, "b-mine", fixture.root()),
        (4, "d-other", elsewhere),
        (1, "a-team", fixture.root()),
        (3, "c-last", fixture.root()),
    ] {
        let more = if number == 1 { ", \"settings.lua\", \"probe.lua\"" } else { "" };
        fixture.in_project(
            name,
            "config.toml",
            &format!(
                "paths = [{:?}]\n\
                 components = [\"web.lua\", \"own.lua\"{more}]\n\
                 default_options = [\"--edition\", \"{name}\", \"--token\", \"{name}\"]\n{}",
                root.to_str().unwrap(),
                single_values(name, name),
            ),
        );
        fixture.in_project(name, "web.lua", &web(&format!("web-of-{name}")));
        fixture.in_project(name, "own.lua", &process(name, ""));
        fixture.in_project(name, "ports.lua", &mapper(4100 + number));
    }
    fixture.in_project("a-team", "settings.lua", SETTINGS);
    fixture.in_project("a-team", "probe.lua", PROBE);

    assert_eq!(
        fixture.run(&["up"]).unwrap(),
        "from ~/.config/berth/projects/c-last/config.toml: --edition c-last\n\
         from ~/.config/berth/projects/c-last/config.toml: --token c-last\n\
         a-team: started\n\
         b-mine: started\n\
         web: started\n\
         c-last: started\n"
    );

    assert_eq!(
        fixture.calls(),
        [
            "start a-team: a-team",
            "start b-mine: b-mine",
            "start web: web-of-c-last",
            "start c-last: c-last"
        ]
    );
    assert_eq!(used(&fixture), ("local/c-last".to_string(), 4103, "c-last".to_string()));
}

#[test]
fn a_project_component_replaces_a_component_of_the_user_and_of_the_repository() {
    let fixture = Fixture::new();
    fixture.in_repository("berth.toml", "components = [\"web.lua\", \"api.lua\"]\n");
    fixture.in_repository("web.lua", &web("web-of-the-repository"));
    fixture.in_repository("api.lua", &process("api", ""));
    fixture.in_user_directory("config.toml", "components = [\"web.lua\", \"proxy.lua\"]\n");
    fixture.in_user_directory("web.lua", &web("web-of-the-user"));
    fixture.in_user_directory("proxy.lua", &started("proxy", "proxy-of-the-user"));
    fixture.project_here("app", "components = [\"mine.lua\"]\n");
    fixture.in_project(
        "app",
        "mine.lua",
        &format!(
            "return {{ {}, {} }}\n",
            started("proxy", "proxy-of-the-project").trim_start_matches("return").trim_end(),
            web("web-of-the-project").trim_start_matches("return").trim_end(),
        ),
    );

    fixture.run(&["up"]).unwrap();

    assert_eq!(
        fixture.calls(),
        ["start api: api", "start proxy: proxy-of-the-project", "start web: web-of-the-project"]
    );
}

#[test]
fn the_single_values_and_default_options_of_a_project_win_over_the_users_and_the_repositorys() {
    let fixture = Fixture::new();
    fixture.in_repository(
        "berth.toml",
        &format!(
            "components = [\"settings.lua\", \"probe.lua\"]\n\
             default_options = [\"--edition\", \"repository\", \"--token\", \"repository\"]\n{}",
            single_values("repository", "podman")
        ),
    );
    fixture.in_repository("settings.lua", SETTINGS);
    fixture.in_repository("probe.lua", PROBE);
    fixture.in_repository("ports.lua", &mapper(4100));
    fixture.in_user_directory(
        "config.toml",
        &format!("default_options = [\"--edition\", \"user\"]\n{}", single_values("user", "nerdctl")),
    );
    fixture.in_user_directory("ports.lua", &mapper(4200));
    fixture.project_here(
        "app",
        &format!(
            "default_options = [\"--edition\", \"project\"]\n{}",
            single_values("project", "docker-of-the-project")
        ),
    );
    fixture.in_project("app", "ports.lua", &mapper(4300));

    assert_eq!(
        fixture.run(&["up"]).unwrap(),
        "from ~/.config/berth/projects/app/config.toml: --edition project\n\
         from ~/work/app/berth.toml: --token repository\n"
    );

    assert_eq!(
        used(&fixture),
        ("local/project".to_string(), 4300, "docker-of-the-project".to_string())
    );
}

#[test]
fn the_component_files_of_a_project_that_does_not_match_are_never_loaded() {
    let fixture = Fixture::new();
    fixture.project_here("app", "components = [\"web.lua\"]\n");
    fixture.in_project("app", "web.lua", &process("web", ""));
    let marker = fixture.home().join("loaded");
    let touch = format!("io.open({:?}, 'w'):close()\n", marker.to_str().unwrap());
    fixture.in_project(
        "other",
        "config.toml",
        "paths = [\"~/work/other\"]\ncomponents = [\"broken.lua\"]\nport_mapper = \"ports.lua\"\n",
    );
    let broken = format!("{touch}error('a file of another project ran')\n");
    fixture.in_project("other", "broken.lua", &broken);
    fixture.in_project("other", "ports.lua", &broken);

    for args in [&["up"][..], &["status"], &["--help"], &["stop"], &["down"]] {
        fixture.run(args).unwrap_or_else(|error| panic!("berth {args:?}: {error}"));
    }

    assert_eq!(fixture.calls()[0], "start web: web");
    assert!(!marker.exists());

    // The same files do run in the worktree that the project names.
    let other = fixture.home().join("work/other");
    std::fs::create_dir_all(&other).unwrap();
    let (_, result) = fixture.run_in(&other, &["up"]);
    assert!(result.unwrap_err().to_string().ends_with("a file of another project ran"));
    assert!(marker.exists());
}

#[test]
fn an_entry_of_projects_without_a_config_file_is_not_a_project() {
    let fixture = Fixture::new();
    fixture.project_here("app", "components = [\"web.lua\"]\n");
    fixture.in_project("app", "web.lua", &process("web", ""));
    fixture.in_user_directory("projects/notes.txt", "not a project\n");
    fixture.in_user_directory("projects/config.toml", "not = \"a project\"\n");
    fixture.in_project("drafts", "web.lua", &process("web", ""));

    assert_eq!(fixture.run(&["up"]).unwrap(), "web: started\n");
}

#[test]
fn a_project_whose_remotes_entry_names_a_remote_of_the_repository_applies() {
    let fixture = Fixture::in_git_repository();
    git(&fixture.root(), &["remote", "add", "origin", "https://example.com/team/app"]);
    fixture.project_of_remote("app", "https://example.com/team/app");

    assert_eq!(fixture.run(&["up"]).unwrap(), "web: started\n");

    assert_eq!(fixture.calls(), ["start web: web"]);
}

#[test]
fn a_project_whose_remotes_entry_names_no_remote_of_the_repository_does_not_apply() {
    let fixture = Fixture::in_git_repository();
    git(&fixture.root(), &["remote", "add", "origin", "https://example.com/team/app"]);
    fixture.project_of_remote("other", "https://example.com/team/other");
    fixture.project_of_remote("longer", "https://example.com/team/app/sub");
    fixture.project_of_remote("shorter", "https://example.com/team");

    assert!(fixture.error(&["up"]).starts_with("nothing is configured"));

    assert_eq!(fixture.calls(), [] as [&str; 0]);
}

#[test]
fn a_remote_project_applies_in_a_linked_worktree_of_the_repository() {
    let fixture = Fixture::in_git_repository();
    git(&fixture.root(), &["remote", "add", "origin", "https://example.com/team/app"]);
    git(&fixture.root(), &["commit", "--quiet", "--allow-empty", "--message", "first"]);
    let linked = fixture.home().join("work/linked");
    git(&fixture.root(), &["worktree", "add", "--quiet", linked.to_str().unwrap()]);
    assert!(linked.join(".git").is_file(), "the worktree is not a linked one");
    fixture.project_of_remote("app", "https://example.com/team/app");

    let (out, result) = fixture.run_in(&linked, &["up"]);

    result.unwrap();
    assert_eq!(out, "web: started\n");
    assert_eq!(fixture.calls(), ["start web: web"]);
}

#[test]
fn any_remote_of_the_repository_counts_and_not_only_origin() {
    let fixture = Fixture::in_git_repository();
    git(&fixture.root(), &["remote", "add", "origin", "https://example.com/ada/app"]);
    git(&fixture.root(), &["remote", "add", "upstream", "https://example.com/team/app"]);
    git(&fixture.root(), &["remote", "add", "mirror.of.team", "https://mirror.example.com/app"]);

    for url in ["https://example.com/team/app", "https://mirror.example.com/app"] {
        fixture.project_of_remote("app", url);
        fixture.run(&["up"]).unwrap();
        assert_eq!(fixture.calls(), ["start web: web"], "the remote {url}");
        fixture.run(&["down"]).unwrap();
        fixture.containment.calls.borrow_mut().clear();
    }
}

#[test]
fn a_remote_matches_however_its_url_is_written() {
    for (remote, entry) in [
        ("git@github.com:example/app.git", "https://github.com/example/app"),
        ("https://github.com/example/app", "git@github.com:example/app.git"),
        ("ssh://git@GitHub.com:22/example/app.git/", "https://github.com/example/app"),
        ("https://github.com/example/app", "  ssh://ada@GITHUB.COM:2222/example/app/ "),
    ] {
        let fixture = Fixture::in_git_repository();
        git(&fixture.root(), &["remote", "add", "origin", remote]);
        fixture.project_of_remote("app", entry);

        fixture.run(&["up"]).unwrap();

        assert_eq!(fixture.calls(), ["start web: web"], "the remote {remote}, the entry {entry}");
    }
    // The case of the path matters.
    let fixture = Fixture::in_git_repository();
    git(&fixture.root(), &["remote", "add", "origin", "https://github.com/example/app"]);
    fixture.project_of_remote("app", "https://github.com/Example/app");
    assert!(fixture.error(&["up"]).starts_with("nothing is configured"));
    assert_eq!(fixture.calls(), [] as [&str; 0]);
}

#[test]
fn a_project_applies_when_either_a_remote_or_a_path_matches() {
    let remote = "https://example.com/team/app";
    for (remotes, paths, applies) in [
        (remote, "~/work/app", true),
        (remote, "~/work/elsewhere", true),
        ("https://example.com/team/other", "~/work/app", true),
        ("https://example.com/team/other", "~/work/elsewhere", false),
    ] {
        let fixture = Fixture::in_git_repository();
        git(&fixture.root(), &["remote", "add", "origin", remote]);
        let config = format!(
            "remotes = [\"https://example.com/team/none\", {remotes:?}]\n\
             paths = [\"/srv/none\", {paths:?}]\n\
             components = [\"web.lua\"]\n"
        );
        fixture.in_project("app", "config.toml", &config);
        fixture.in_project("app", "web.lua", &process("web", ""));

        // Without the project, nothing is configured.
        assert_eq!(fixture.run(&["up"]).is_ok(), applies);

        let started = if applies { vec!["start web: web"] } else { vec![] };
        assert_eq!(fixture.calls(), started, "the remote {remotes}, the path {paths}");
    }
}

/// Writes two projects to `fixture`: `by-remote`, whose component `web` is
/// for the remote `https://example.com/team/app`, and `by-path`, whose
/// component `api` is for the fixture's worktree.
fn one_project_by_remote_and_one_by_path(fixture: &Fixture) {
    fixture.project_of_remote("by-remote", "https://example.com/team/app");
    fixture.project_here("by-path", "components = [\"api.lua\"]\n");
    fixture.in_project("by-path", "api.lua", &process("api", ""));
}

#[test]
fn without_git_on_the_path_only_a_path_matches_and_no_error_is_reported() {
    let mut fixture = Fixture::in_git_repository();
    git(&fixture.root(), &["remote", "add", "origin", "https://example.com/team/app"]);
    one_project_by_remote_and_one_by_path(&fixture);
    let with_git = fixture.path.clone();

    for path in [Some(fixture.in_user_directory("bin/README", "").parent().unwrap()), None] {
        fixture.path = path.map(|dir| dir.to_str().unwrap().to_string());
        assert_eq!(fixture.run(&["up"]).unwrap(), "api: started\n", "with the PATH {path:?}");
        fixture.run(&["down"]).unwrap();
    }

    // With git, the same repository matches by its remote too.
    fixture.path = with_git;
    assert_eq!(fixture.run(&["up"]).unwrap(), "api: started\nweb: started\n");
}

#[test]
fn outside_a_repository_only_a_path_matches_and_no_error_is_reported() {
    let fixture = Fixture::new().with_path(&std::env::var("PATH").unwrap());
    one_project_by_remote_and_one_by_path(&fixture);

    assert_eq!(fixture.run(&["up"]).unwrap(), "api: started\n");
}

#[test]
fn when_git_fails_only_a_path_matches_and_no_error_is_reported() {
    let fixture = Fixture::in_git_repository();
    git(&fixture.root(), &["remote", "add", "origin", "https://example.com/team/app"]);
    one_project_by_remote_and_one_by_path(&fixture);
    assert_eq!(fixture.run(&["up"]).unwrap(), "api: started\nweb: started\n");
    fixture.run(&["down"]).unwrap();

    // git cannot read a configuration that is not one.
    fixture.in_repository(".git/config", "[remote \"origin\"\nurl = https://example.com/team/app\n");

    assert_eq!(fixture.run(&["up"]).unwrap(), "api: started\n");
}

/// Writes a program `git` to the directory `bin` of the fixture's home. It
/// creates the file `asked` in that directory and then runs the real git.
/// Returns the directory and the file.
fn recording_git(fixture: &Fixture) -> (PathBuf, PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    let bin = fixture.home().join("bin");
    let asked = bin.join("asked");
    let script = format!(
        "#!/bin/sh\n: > '{}'\nPATH='{}' exec git \"$@\"\n",
        asked.display(),
        std::env::var("PATH").unwrap()
    );
    let program = write(&bin.join("git"), &script);
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    (bin, asked)
}

#[test]
fn git_is_run_from_the_path_of_the_invocation_and_only_when_a_project_names_a_remote() {
    let mut fixture = Fixture::in_git_repository();
    git(&fixture.root(), &["remote", "add", "origin", "https://example.com/team/app"]);
    let (bin, asked) = recording_git(&fixture);
    fixture.path = Some(bin.to_str().unwrap().to_string());
    fixture.in_repository("berth.toml", "components = []\n");
    fixture.in_user_directory("config.toml", "components = []\n");
    fixture.project_here("by-path", "components = [\"api.lua\"]\n");
    fixture.in_project("by-path", "api.lua", &process("api", ""));
    // A project whose config file is not TOML names no remote that berth
    // reads.
    fixture.in_project("broken", "config.toml", "remotes = [\"https://example.com/team/app\"]\nx\n");

    // `up` runs git itself, for the instance directory, and `status` does
    // not.
    let status = fixture.run(&["status"]).unwrap();
    let warning = "warning: the project broken is ignored: ~/.config/berth/projects/broken/config.toml: \
                   TOML parse error at line 2, column 2: key with no value, expected `=`\n";
    assert!(status.starts_with(warning), "{status}");
    assert!(status.contains("layer project by-path: "), "{status}");

    assert!(!asked.exists(), "berth ran git, and no project names a remote");

    std::fs::remove_dir_all(fixture.home().join(".config/berth/projects/broken")).unwrap();
    fixture.project_of_remote("by-remote", "git@example.com:team/app.git");

    assert_eq!(fixture.run(&["up"]).unwrap(), "api: started\nweb: started\n");
    assert!(asked.exists(), "berth did not run the git of the invocation's PATH");
}

#[test]
fn a_project_with_a_remotes_entry_that_is_not_a_url_is_ignored() {
    for entry in ["", "  ", "https://", "git@"] {
        let fixture = Fixture::in_git_repository();
        git(&fixture.root(), &["remote", "add", "origin", "https://example.com/team/app"]);
        fixture.in_project(
            "app",
            "config.toml",
            &format!("remotes = [\"https://example.com/team/app\", {entry:?}]\ncomponents = [\"web.lua\"]\n"),
        );
        fixture.in_project("app", "web.lua", &process("web", ""));

        // The project is ignored even though its first entry names a remote
        // of the repository.
        assert_eq!(
            up_with_only_an_ignored_project(&fixture),
            format!("the field \"remotes\": the entry {entry:?} is not the URL of a git remote")
        );
    }
}

/// A path of `to`, which is canonical, relative to the current directory of
/// the test. It leaves the current directory and enters it again by its
/// name, so that it has a segment that the canonical path lacks.
fn relative(to: &Path) -> PathBuf {
    let here = std::env::current_dir().unwrap().canonicalize().unwrap();
    let again = Path::new("..").join(here.file_name().unwrap());
    let up = here.components().skip(1).map(|_| "..");
    again.join(up.collect::<PathBuf>()).join(to.strip_prefix("/").unwrap())
}

#[test]
fn a_deleted_root_that_is_named_by_a_relative_path_keeps_the_project_that_matches_its_path() {
    let fixture = Fixture::new();
    fixture.project_here("app", "components = [\"web.lua\"]\n");
    fixture.in_project("app", "web.lua", &process("web", ""));
    let project = "layer project app: ~/.config/berth/projects/app/config.toml\n";
    std::fs::remove_dir_all(fixture.root()).unwrap();

    for root in [fixture.root(), relative(&fixture.root())] {
        let root = root.to_str().unwrap();
        fixture.containment.calls.borrow_mut().clear();

        let (status, result) = fixture.run_in(&fixture.home(), &["--worktree", root, "status"]);
        result.unwrap();
        assert!(status.contains(project), "the root {root}: {status}");

        // The stop hook of the project's component runs.
        fixture.run_in(&fixture.home(), &["--worktree", root, "stop"]).1.unwrap();
        assert_eq!(fixture.calls(), ["kill web", "kill every process"], "the root {root}");
    }
}

#[test]
fn a_project_whose_config_file_does_not_say_where_it_applies_is_ignored_with_a_warning_and_fails_no_command() {
    for (config, fault) in [
        (
            "components = [\"web.lua\"]\n",
            "a project needs at least one entry in the field \"remotes\" or in the field \"paths\", to \
             say which worktrees it applies to",
        ),
        ("paths = 7\n", "the field \"paths\" must be a list of path patterns"),
        (
            "paths = [\"/srv/app\"]\nremotes = [\"\"]\n",
            "the field \"remotes\": the entry \"\" is not the URL of a git remote",
        ),
    ] {
        let fixture = Fixture::new();
        fixture.in_user_directory("config.toml", "components = [\"mine.lua\"]\n");
        fixture.in_user_directory("mine.lua", &process("mine", ""));
        fixture.in_project("app", "config.toml", config);
        fixture.in_project("app", "web.lua", "error('a file of an ignored project ran')\n");
        let warning =
            format!("warning: the project app is ignored: ~/.config/berth/projects/app/config.toml: {fault}\n");

        assert_eq!(fixture.run(&["up"]).unwrap(), format!("{warning}mine: started\n"));

        let status = fixture.run(&["status"]).unwrap();
        assert!(status.starts_with(&warning), "{status}");
        assert!(!status.contains("layer project"), "{status}");
        let json = fixture.run(&["status", "--json"]).unwrap();
        serde_json::from_str::<serde_json::Value>(&json).expect("status --json prints only JSON");
        let help = fixture.run(&["--help"]).unwrap();
        assert!(
            help.ends_with(&format!(
                "\nProjects in ~/.config/berth/projects:\n\
                 \x20 app  is ignored: its config file is broken: {fault}\n"
            )),
            "{help}"
        );
        assert_eq!(fixture.run(&["restart", "mine"]).unwrap(), "mine: restarted\n");
        assert!(fixture.run(&["stop"]).unwrap().starts_with("stopped "));
        assert!(fixture.run(&["down"]).unwrap().starts_with("removed "));
    }
}

#[test]
fn a_project_that_matches_and_has_a_fault_in_another_field_follows_the_rules_for_a_broken_file() {
    let fixture = Fixture::new();
    let config = fixture.project_here("app", "components = [\"web.lua\"]\nurls = []\n");
    fixture.in_project("app", "web.lua", &process("web", ""));
    let error = format!(
        "{}: unknown field \"urls\" (the fields are: components, container_program, \
         default_options, instance_dir, paths, port_mapper, remotes, values)",
        config.display()
    );

    for command in ["up", "status"] {
        assert_eq!(fixture.run_in(&fixture.root(), &[command]), (String::new(), Err(Error::new(error.clone()))));
    }
    // `stop` goes on with the project's component.
    assert_eq!(fixture.error(&["stop"]), error);
    assert_eq!(fixture.calls(), ["kill web", "kill every process"]);

    // In a worktree that the project does not match, the file is not a
    // fault of the configuration.
    let other = fixture.home().join("work/other");
    std::fs::create_dir_all(&other).unwrap();
    let (out, result) = fixture.run_in(&other, &["status"]);
    result.unwrap();
    assert!(!out.contains("warning"), "{out}");
}
