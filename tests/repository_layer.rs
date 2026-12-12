//! The repository layer: a `berth.toml` at the root of the worktree and the
//! files that it names, alone and together with the user directory, through
//! the engine's entry point. Every test here has its own temporary worktree
//! and its own temporary configuration home, and no test starts a process.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use berth::container::{Output, Runner};
use berth::containment::{Containment, Member, MemoryCoverage, Start};
use berth::{Clock, Description, Error, Invocation};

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
        panic!("a test of the repository layer waited")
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

/// A temporary worktree and a temporary configuration home.
struct Fixture {
    worktree: tempfile::TempDir,
    config_home: tempfile::TempDir,
    containment: Recording,
    containers: NoContainers,
}

impl Fixture {
    fn new() -> Fixture {
        Fixture {
            worktree: tempfile::tempdir().unwrap(),
            config_home: tempfile::tempdir().unwrap(),
            containment: Recording::default(),
            containers: NoContainers::default(),
        }
    }

    fn root(&self) -> &Path {
        self.worktree.path()
    }

    /// Writes `content` to the file `name` in the worktree, and returns the
    /// file's path.
    fn in_repository(&self, name: &str, content: &str) -> PathBuf {
        write(&self.root().join(name), content)
    }

    /// Writes `content` to the file `name` in the user directory, and returns
    /// the file's path.
    fn in_user_directory(&self, name: &str, content: &str) -> PathBuf {
        write(&self.config_home.path().join("berth").join(name), content)
    }

    /// The calls that the containment received.
    fn calls(&self) -> Vec<String> {
        self.containment.calls.borrow().clone()
    }

    /// Runs berth with the fixture's configuration home and no component of
    /// its own, in the worktree `root`, and returns what it printed with its
    /// result. Every port is free, so that no test probes a port of the
    /// machine.
    fn run_in(&self, root: Option<&Path>, args: &[&str]) -> (String, Result<(), Error>) {
        self.run_with(&[], root, args)
    }

    fn run_with(
        &self,
        components: &[Description],
        root: Option<&Path>,
        args: &[&str],
    ) -> (String, Result<(), Error>) {
        let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        let env = BTreeMap::from([(
            "XDG_CONFIG_HOME".to_string(),
            self.config_home.path().to_str().unwrap().to_string(),
        )]);
        let mut out = Vec::new();
        let result = berth::run(Invocation {
            args: &args,
            root,
            components,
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
        let (out, result) = self.run_in(Some(self.root()), args);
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
fn up_starts_the_component_of_a_repository_that_has_only_a_berth_toml_and_a_component_file() {
    let fixture = Fixture::new();
    fixture.in_repository("berth.toml", "components = [\"web.lua\"]\n");
    fixture.in_repository("web.lua", &process("web", ""));

    assert_eq!(fixture.run(&["up"]).unwrap(), "web: started\n");

    assert_eq!(fixture.calls(), ["start web: web"]);
}

#[test]
fn a_file_that_berth_toml_names_is_relative_to_berth_toml() {
    let fixture = Fixture::new();
    fixture.in_repository(
        "berth.toml",
        "components = [\"dev/web.lua\"]\nport_mapper = \"dev/ports.lua\"\n",
    );
    fixture.in_repository("dev/web.lua", &process("web", "ports = { 'http' },"));
    fixture.in_repository("dev/ports.lua", "return { port = function() return 4100 end }\n");

    fixture.run(&["up"]).unwrap();

    assert_eq!(fixture.calls(), ["start web: web"]);
    assert_eq!(fixture.saved("ports.json")["web"]["http"]["port"], 4100);
}

#[test]
fn an_unknown_field_of_berth_toml_is_an_error_that_names_the_file_and_the_field() {
    let fixture = Fixture::new();
    let config = fixture.in_repository("berth.toml", "componets = [\"web.lua\"]\n");

    assert_eq!(
        fixture.error(&["up"]),
        format!(
            "{}: unknown field \"componets\" (the fields are: components, container_program, \
             default_options, instance_dir, port_mapper, values)",
            config.display()
        )
    );
}

#[test]
fn berth_reads_the_berth_toml_of_the_root_that_the_command_line_names() {
    let fixture = Fixture::new();
    fixture.in_repository("berth.toml", "components = [\"here.lua\"]\n");
    fixture.in_repository("here.lua", &process("here", ""));
    let other = tempfile::tempdir().unwrap();
    write(&other.path().join("berth.toml"), "components = [\"there.lua\"]\n");
    write(&other.path().join("there.lua"), &process("there", ""));
    let other_root = other.path().to_str().unwrap();

    let (out, result) = fixture.run_in(Some(fixture.root()), &["--worktree", other_root, "up"]);
    assert_eq!((out.as_str(), result.map_err(|e| e.to_string())), ("there: started\n", Ok(())));
    assert_eq!(fixture.calls(), ["start there: there"]);

    let (out, result) = fixture.run_in(None, &["--worktree", other_root, "--help"]);
    assert_eq!(component_lines(&out), ["there"], "{out}");
    result.unwrap();
}

#[test]
fn the_components_of_the_repository_and_of_the_user_load_together_and_order_among_each_other() {
    let fixture = Fixture::new();
    fixture.in_repository("berth.toml", "components = [\"proxy.lua\", \"backend.lua\"]\n");
    fixture.in_repository("proxy.lua", &process("proxy", "after = { 'traefik' },"));
    fixture.in_repository("backend.lua", &process("backend", ""));
    fixture.in_user_directory("config.toml", "components = [\"edition.lua\", \"traefik.lua\"]\n");
    fixture.in_user_directory("edition.lua", &process("edition", "before = { 'backend' },"));
    fixture.in_user_directory("traefik.lua", &process("traefik", "after = { 'backend' },"));

    fixture.run(&["up"]).unwrap();

    assert_eq!(
        fixture.calls(),
        [
            "start edition: edition",
            "start backend: backend",
            "start traefik: traefik",
            "start proxy: proxy"
        ]
    );
}

#[test]
fn a_component_of_the_user_replaces_the_component_of_the_repository_that_has_its_name() {
    let fixture = Fixture::new();
    fixture.in_repository("berth.toml", "components = [\"web.lua\", \"api.lua\"]\n");
    fixture.in_repository("web.lua", &process("web", "options = { { name = 'mode' } },"));
    fixture.in_repository("api.lua", &process("api", ""));
    fixture.in_user_directory("config.toml", "components = [\"mine.lua\"]\n");
    // The user's file can add the option of the component that it replaces.
    fixture.in_user_directory(
        "mine.lua",
        "return {\n\
           { name = 'web', start = function() berth.start_process('web', { 'my-web' }) end },\n\
           { name = 'tools', options = { { name = 'mode' } } },\n\
         }\n",
    );

    assert_eq!(fixture.run(&["up"]).unwrap(), "api: started\nweb: started\n");

    assert_eq!(fixture.calls(), ["start api: api", "start web: my-web"]);
    let help = fixture.run(&["--help"]).unwrap();
    assert_eq!(component_lines(&help), ["api", "web    replaces that of the repository", "tools"], "{help}");
}

#[test]
fn two_components_of_one_name_in_the_repository_are_an_error_that_names_the_second_file() {
    let fixture = Fixture::new();
    fixture.in_repository("berth.toml", "components = [\"one.lua\", \"two.lua\"]\n");
    let one = fixture.in_repository("one.lua", "return { name = 'web' }\n");
    let two = fixture.in_repository("two.lua", "return { name = 'web' }\n");

    assert_eq!(
        fixture.error(&["up"]),
        format!(
            "{}: the component \"web\" has the same name as a component of {}",
            two.display(),
            one.display()
        )
    );
}

/// Lua source of the component `settings`, which adds the options
/// `--edition` and `--token`, and of the component `extra`, which is off by
/// default.
const WITH_OPTIONS: &str = "return {\n\
       { name = 'settings', options = { { name = 'edition' }, { name = 'token' } } },\n\
       { name = 'extra', on_by_default = false },\n\
     }\n";

#[test]
fn default_options_stack_and_the_users_value_for_an_option_wins() {
    let fixture = Fixture::new();
    fixture.in_repository(
        "berth.toml",
        "components = [\"settings.lua\"]\n\
         default_options = [\"--edition\", \"ee\", \"--token\", \"pro\", \"--with\", \"extra\"]\n",
    );
    fixture.in_repository("settings.lua", WITH_OPTIONS);
    let user = fixture.in_user_directory(
        "config.toml",
        "default_options = [\"--edition\", \"oss\", \"--without\", \"extra\"]\n",
    );
    let (user, repository) = (user.display(), fixture.root().join("berth.toml"));

    assert_eq!(
        fixture.run(&["up"]).unwrap(),
        format!(
            "from {user}: --without extra\n\
             from {user}: --edition oss\n\
             from {}: --token pro\n",
            repository.display()
        )
    );

    // What the instance saved wins over the defaults of both layers.
    fixture.run(&["up", "--edition", "next", "--token", "none"]).unwrap();
    assert_eq!(
        fixture.run(&["up"]).unwrap(),
        format!(
            "from {user}: --without extra\n\
             from the last up: --edition next\n\
             from the last up: --token none\n"
        )
    );
}

#[test]
fn a_default_option_of_a_component_that_was_replaced_is_skipped_and_up_says_so() {
    let fixture = Fixture::new();
    let config = fixture.in_repository(
        "berth.toml",
        "components = [\"settings.lua\"]\n\
         default_options = [\"--edition\", \"ee\", \"--token\", \"pro\", \"--with\", \"extra\"]\n",
    );
    fixture.in_repository("settings.lua", WITH_OPTIONS);
    // The user's component replaces the one that declares `--edition`, and
    // declares `--token` itself.
    fixture.in_user_directory("config.toml", "components = [\"settings.lua\"]\n");
    fixture.in_user_directory(
        "settings.lua",
        "return { name = 'settings', options = { { name = 'token' } } }\n",
    );

    assert_eq!(
        fixture.run(&["up"]).unwrap(),
        format!(
            "from {config}: skipped --edition ee: the component that added the option --edition was \
             replaced\n\
             from {config}: --with extra\n\
             from {config}: --token pro\n",
            config = config.display()
        )
    );
    assert_eq!(
        fixture.saved("settings.json")["options"],
        serde_json::json!({ "with": [{ "name": "extra" }], "without": [], "token": "pro" })
    );
    // No other command says it, and none fails.
    let status = fixture.run(&["status"]).unwrap();
    assert!(!status.contains("skipped"), "{status}");
    assert!(!fixture.run(&["--help"]).unwrap().contains("--edition"));
}

#[test]
fn a_default_option_that_no_component_of_a_layer_declares_is_an_error_that_names_its_file() {
    let fixture = Fixture::new();
    let config = fixture.in_repository(
        "berth.toml",
        "components = [\"settings.lua\"]\ndefault_options = [\"--edition\", \"ee\", \"--colour\", \"red\"]\n",
    );
    fixture.in_repository("settings.lua", WITH_OPTIONS);

    let error = fixture.error(&["up"]);
    let start = format!("{}: the field \"default_options\": ", config.display());
    assert!(error.starts_with(&start) && error.contains("--colour"), "{error}");
}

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

/// Runs `up` and `status`, and returns what the run used: the instance
/// directory as a path from the root, the number of the probe's port, and
/// the container program.
fn used(fixture: &Fixture) -> (String, u64, String) {
    fixture.run(&["up"]).unwrap();
    let status = fixture.run(&["status", "--json"]).unwrap();
    let status: serde_json::Value = serde_json::from_str(&status).unwrap();
    let root = fixture.root().canonicalize().unwrap();
    let instance_dir = Path::new(status["instance_dir"].as_str().unwrap());
    let mut programs = fixture.containers.programs.borrow().clone();
    programs.dedup();
    assert_eq!(programs.len(), 1, "{programs:?}");
    (
        instance_dir.strip_prefix(&root).unwrap().to_str().unwrap().to_string(),
        status["ports"]["probe"]["http"]["port"].as_u64().unwrap(),
        programs.remove(0),
    )
}

/// A fixture whose repository sets the instance directory, the port mapper,
/// and the container program.
fn with_single_values_in_the_repository() -> Fixture {
    let fixture = Fixture::new();
    fixture.in_repository(
        "berth.toml",
        "components = [\"probe.lua\"]\n\
         instance_dir = \"local/repository\"\n\
         port_mapper = \"ports.lua\"\n\
         container_program = \"podman\"\n",
    );
    fixture.in_repository("probe.lua", PROBE);
    fixture.in_repository("ports.lua", &mapper(4100));
    fixture
}

#[test]
fn the_instance_directory_the_mapper_and_the_container_program_come_from_the_repository() {
    let fixture = with_single_values_in_the_repository();
    // A user directory that sets none of the three.
    fixture.in_user_directory("config.toml", "components = []\n");

    assert_eq!(used(&fixture), ("local/repository".to_string(), 4100, "podman".to_string()));
}

#[test]
fn the_users_instance_directory_mapper_and_container_program_win_over_the_repositorys() {
    let fixture = with_single_values_in_the_repository();
    fixture.in_user_directory(
        "config.toml",
        "instance_dir = \"local/mine\"\nport_mapper = \"ports.lua\"\ncontainer_program = \"nerdctl\"\n",
    );
    fixture.in_user_directory("ports.lua", &mapper(4200));

    assert_eq!(used(&fixture), ("local/mine".to_string(), 4200, "nerdctl".to_string()));
    assert!(!fixture.root().join("local/repository").exists());
}

/// What each command does in `fixture`, whose repository has a broken file:
/// `error` is the error that names the file, and `components` is what
/// `--help` lists.
fn check_the_rules_for_a_broken_file(fixture: &Fixture, error: &str, components: &[&str]) {
    for args in [&["up"][..], &["status"], &["logs", "good"], &["restart", "good"]] {
        let (out, result) = fixture.run_in(Some(fixture.root()), args);

        assert_eq!(result.unwrap_err().to_string(), error, "berth {args:?}");
        assert_eq!(out, "", "berth {args:?}");
    }
    assert_eq!(fixture.calls(), [] as [&str; 0]);
    assert!(!fixture.root().join(".berth").exists());

    let identity = berth::identity_for_root(&fixture.root().canonicalize().unwrap());
    for (command, said) in [("stop", "stopped"), ("down", "removed")] {
        fixture.containment.calls.borrow_mut().clear();
        let (out, result) = fixture.run_in(Some(fixture.root()), &[command]);

        assert_eq!(result.unwrap_err().to_string(), error, "berth {command}");
        assert!(out.starts_with(&format!("{said} {identity}")), "berth {command}: {out}");
        assert_eq!(fixture.calls().last().unwrap(), "kill every process", "berth {command}");
    }

    let (out, result) = fixture.run_in(Some(fixture.root()), &["--help"]);
    assert!(out.starts_with(berth::USAGE), "{out}");
    assert_eq!(component_lines(&out), components, "{out}");
    assert_eq!(result.unwrap_err().to_string(), error);
}

#[test]
fn a_broken_component_file_of_the_repository_follows_the_rules_for_a_broken_file() {
    let fixture = Fixture::new();
    fixture.in_repository("berth.toml", "components = [\"broken.lua\", \"good.lua\"]\n");
    let broken = fixture.in_repository("broken.lua", "error('the proxy is not installed')\n");
    fixture.in_repository("good.lua", &process("good", ""));
    let error = format!("{}: the proxy is not installed", broken.display());

    check_the_rules_for_a_broken_file(&fixture, &error, &["good"]);

    // `stop` went on with the component that loaded.
    fixture.containment.calls.borrow_mut().clear();
    let _ = fixture.run(&["stop"]);
    assert_eq!(fixture.calls(), ["kill good", "kill every process"]);
}

#[test]
fn a_broken_berth_toml_follows_the_rules_for_a_broken_file() {
    let fixture = Fixture::new();
    let config = fixture.in_repository("berth.toml", "components = [\"good.lua\"]\nfiles = 1\n");
    fixture.in_repository("good.lua", &process("good", ""));
    fixture.in_user_directory("config.toml", "components = [\"mine.lua\"]\n");
    fixture.in_user_directory("mine.lua", &process("mine", ""));
    let error = format!(
        "{}: unknown field \"files\" (the fields are: components, container_program, \
         default_options, instance_dir, port_mapper, values)",
        config.display()
    );

    // The file's list of components is valid, so its components load too.
    check_the_rules_for_a_broken_file(&fixture, &error, &["good", "mine"]);

    // `stop` calls the stop hook of the repository's component.
    fixture.containment.calls.borrow_mut().clear();
    let _ = fixture.run(&["stop"]);
    assert_eq!(fixture.calls(), ["kill mine", "kill good", "kill every process"]);
}

#[test]
fn a_fault_in_one_field_of_berth_toml_leaves_the_other_fields_to_stop_and_down() {
    let fixture = Fixture::new();
    let good = "components = [\"good.lua\"]\ninstance_dir = \"local\"\n";
    fixture.in_repository("berth.toml", good);
    fixture.in_repository("good.lua", &process("good", ""));
    fixture.run(&["up"]).unwrap();
    assert!(fixture.root().join("local").is_dir());

    for fault in ["container_program = 7\n", "default_options = \"--wait\"\n", "port_mapper = []\n"] {
        let config = fixture.in_repository("berth.toml", &format!("{fault}{good}"));
        fixture.containment.calls.borrow_mut().clear();

        let error = fixture.error(&["stop"]);

        assert!(error.starts_with(&format!("{}: the field ", config.display())), "{error}");
        assert_eq!(fixture.calls(), ["kill good", "kill every process"], "with {fault}");
    }
    // `down` deletes the instance directory that the file names.
    let _ = fixture.run(&["down"]);
    assert!(!fixture.root().join("local").exists());
}

#[test]
fn a_berth_toml_that_is_not_toml_gives_no_component_and_stop_still_kills_every_process() {
    let fixture = Fixture::new();
    fixture.in_repository("berth.toml", "components = [\"good.lua\"\n");
    fixture.in_repository("good.lua", &process("good", ""));

    assert!(fixture.error(&["stop"]).contains("berth.toml: TOML parse error"));

    assert_eq!(fixture.calls(), ["kill every process"]);
}

#[test]
fn without_a_berth_toml_the_user_directory_alone_configures_the_worktree() {
    let fixture = Fixture::new();
    fixture.in_user_directory("config.toml", "components = [\"mine.lua\"]\n");
    fixture.in_user_directory("mine.lua", &process("mine", ""));

    assert_eq!(fixture.run(&["up"]).unwrap(), "mine: started\n");

    assert_eq!(fixture.calls(), ["start mine: mine"]);
}

/// The lines of the components in `help`, without the lines of their files.
fn component_lines(help: &str) -> Vec<&str> {
    let heading = "\nComponents, each under the file that defines it:\n";
    let section = &help[help.find(heading).expect("the help has no components") + heading.len()..];
    let section = section.split("\n\n").next().unwrap_or_default();
    section.lines().filter_map(|line| line.strip_prefix("    ")).collect()
}

/// Lua fields that add the option `--color`.
const COLOR: &str = "options = { { name = 'color' } },";

#[test]
fn when_components_of_two_layers_add_one_option_the_file_of_the_less_personal_layer_is_the_broken_one() {
    let fixture = Fixture::new();
    fixture.in_repository("berth.toml", "components = [\"theirs.lua\", \"good.lua\"]\n");
    let theirs = fixture.in_repository("theirs.lua", &process("theirs", COLOR));
    fixture.in_repository("good.lua", &process("good", ""));
    fixture.in_user_directory("config.toml", "components = [\"mine.lua\"]\n");
    fixture.in_user_directory("mine.lua", &process("mine", COLOR));
    let error = format!(
        "{}: component theirs: the field \"options\": the component mine already adds the option --color",
        theirs.display()
    );

    check_the_rules_for_a_broken_file(&fixture, &error, &["good", "mine"]);
}

#[test]
fn a_component_that_replaces_another_stays_when_it_adds_an_option_of_a_less_personal_layer() {
    let fixture = Fixture::new();
    fixture.in_repository("berth.toml", "components = [\"web.lua\", \"db.lua\", \"good.lua\"]\n");
    fixture.in_repository("web.lua", &process("web", ""));
    let db = fixture.in_repository("db.lua", &process("db", COLOR));
    fixture.in_repository("good.lua", &process("good", ""));
    fixture.in_user_directory("config.toml", "components = [\"web.lua\"]\n");
    fixture.in_user_directory("web.lua", &process("web", COLOR));
    let error = format!(
        "{}: component db: the field \"options\": the component web already adds the option --color",
        db.display()
    );

    // The user's `web` is in effect, in the place of the repository's.
    check_the_rules_for_a_broken_file(&fixture, &error, &["good", "web   replaces that of the repository"]);
}

#[test]
fn a_component_of_a_file_that_another_layer_breaks_replaces_nothing() {
    let fixture = Fixture::new();
    fixture.in_repository("berth.toml", "components = [\"both.lua\", \"good.lua\"]\n");
    let both = fixture.in_repository(
        "both.lua",
        &format!("return {{ {{ name = 'web' }}, {{ name = 'db', {COLOR} }} }}\n"),
    );
    fixture.in_repository("good.lua", &process("good", ""));
    fixture.in_user_directory("config.toml", "components = [\"web.lua\", \"paint.lua\"]\n");
    fixture.in_user_directory("web.lua", &process("web", ""));
    fixture.in_user_directory("paint.lua", &process("paint", COLOR));
    let error = format!(
        "{}: component db: the field \"options\": the component paint already adds the option --color",
        both.display()
    );

    // No `web` of the repository is in effect, so the user's replaces none.
    check_the_rules_for_a_broken_file(&fixture, &error, &["good", "web", "paint"]);
}

#[test]
fn up_stops_a_component_that_no_layer_defines_any_more() {
    let fixture = Fixture::new();
    fixture.in_repository("berth.toml", "components = [\"ticker.lua\"]\n");
    fixture.in_repository("ticker.lua", &process("ticker", ""));
    fixture.in_repository("tock.lua", &process("tock", ""));
    fixture.in_user_directory("config.toml", "components = [\"mine.lua\"]\n");
    fixture.in_user_directory("mine.lua", &process("mine", ""));
    assert_eq!(fixture.run(&["up"]).unwrap(), "ticker: started\nmine: started\n");
    fixture.containment.calls.borrow_mut().clear();

    // The repository lists another file, and the user's file is gone.
    fixture.in_repository("berth.toml", "components = [\"tock.lua\"]\n");
    std::fs::remove_file(fixture.config_home.path().join("berth/config.toml")).unwrap();

    // No stop hook exists for either, so berth kills their processes.
    assert_eq!(fixture.run(&["up"]).unwrap(), "mine: stopped\nticker: stopped\ntock: started\n");
    assert_eq!(fixture.calls(), ["kill mine", "kill ticker", "start tock: tock"]);
    assert_eq!(
        fixture.saved("state.json")["components"].as_object().unwrap().keys().collect::<Vec<_>>(),
        ["tock"]
    );
    // The next `up` has nothing left to stop.
    assert_eq!(fixture.run(&["up"]).unwrap(), "tock: started\n");
}
