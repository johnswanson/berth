//! The files of `examples/`, loaded as a user directory. Every Lua file there
//! must load, so that an example that stops being valid fails here. The
//! tests run the examples with a containment and a container program that
//! start nothing, and one test starts the process of `ticker.lua` for real.

mod common;

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use berth::container::{Output, Runner};
use berth::containment::{Containment, Member, MemoryCoverage, Start};
use berth::{Clock, Data, Description, Error, Invocation};
use serde_json::json;

fn examples() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("examples")
}

/// The names of the Lua files of `examples/`.
fn lua_files() -> BTreeSet<String> {
    std::fs::read_dir(examples())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| name.ends_with(".lua"))
        .collect()
}

/// The config file of `examples/`.
fn config() -> toml::Table {
    std::fs::read_to_string(examples().join("config.toml")).unwrap().parse().unwrap()
}

/// A containment that starts nothing: it records each command, and lists a
/// process for each until the component is stopped.
#[derive(Default)]
struct Recording {
    started: RefCell<Vec<(String, Vec<String>)>>,
}

impl Recording {
    /// The command that the component `component` started.
    fn command_of(&self, component: &str) -> Vec<String> {
        let started = self.started.borrow();
        let (_, command) = started
            .iter()
            .find(|(name, _)| name == component)
            .unwrap_or_else(|| panic!("{component} started no process"));
        command.clone()
    }
}

impl Containment for Recording {
    fn start(&self, start: &Start) -> Result<u32, Error> {
        let mut started = self.started.borrow_mut();
        started.push((start.component.to_string(), start.command.to_vec()));
        Ok(started.len() as u32)
    }
    fn members(&self, _identity: &str) -> Result<Vec<Member>, Error> {
        let started = self.started.borrow();
        Ok(started
            .iter()
            .enumerate()
            .map(|(index, (component, _))| Member { pid: index as u32 + 1, component: Some(component.clone()) })
            .collect())
    }
    fn stop(&self, _identity: &str, component: Option<&str>, _grace: Duration) -> Result<(), Error> {
        self.started.borrow_mut().retain(|(name, _)| component.is_some_and(|stopped| stopped != name));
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
        panic!("a test of the examples waited")
    }
}

/// A container program that has every image and no container. It records
/// each command as one line.
#[derive(Default)]
struct FakeDocker {
    commands: RefCell<Vec<String>>,
}

impl Runner for FakeDocker {
    fn run(&self, command: &[String]) -> Result<Output, Error> {
        self.commands.borrow_mut().push(command.join(" "));
        let stdout = if command[1] == "create" { "c1\n" } else { "" };
        Ok(Output { success: true, stdout: stdout.to_string(), stderr: String::new() })
    }

    fn stream(
        &self,
        command: &[String],
        _line: &mut dyn FnMut(&str) -> Result<(), Error>,
    ) -> Result<bool, Error> {
        panic!("the examples streamed {command:?}")
    }
}

/// A temporary worktree, and a temporary configuration home whose user
/// directory holds a copy of every file of `examples/`.
struct Fixture {
    worktree: tempfile::TempDir,
    config_home: tempfile::TempDir,
    containment: Recording,
    docker: FakeDocker,
    /// Ports that something listens on. Every other port is free.
    taken: RefCell<BTreeSet<u16>>,
}

impl Fixture {
    fn new() -> Fixture {
        let fixture = Fixture {
            worktree: tempfile::tempdir().unwrap(),
            config_home: tempfile::tempdir().unwrap(),
            containment: Recording::default(),
            docker: FakeDocker::default(),
            taken: RefCell::default(),
        };
        std::fs::create_dir(fixture.user_dir()).unwrap();
        for entry in std::fs::read_dir(examples()).unwrap() {
            let file = entry.unwrap();
            std::fs::copy(file.path(), fixture.user_dir().join(file.file_name())).unwrap();
        }
        fixture
    }

    /// A fixture whose config file names the mapper file `mapper` in place
    /// of the one that the config file of `examples/` names.
    fn with_mapper(mapper: &str) -> Fixture {
        let fixture = Fixture::new();
        let named = config()["port_mapper"].as_str().unwrap().to_string();
        let file = fixture.user_dir().join("config.toml");
        let text = std::fs::read_to_string(&file).unwrap();
        std::fs::write(&file, text.replace(&format!("\"{named}\""), &format!("\"{mapper}\""))).unwrap();
        fixture
    }

    fn user_dir(&self) -> PathBuf {
        self.config_home.path().join("berth")
    }

    fn root(&self) -> PathBuf {
        self.worktree.path().canonicalize().unwrap()
    }

    /// Runs berth in the worktree with the examples as the user directory
    /// and with `components` beside them. Returns what it printed with its
    /// result.
    fn run_beside(&self, components: &[Description], args: &[&str]) -> (String, Result<(), Error>) {
        let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        let env = BTreeMap::from([(
            "XDG_CONFIG_HOME".to_string(),
            self.config_home.path().to_str().unwrap().to_string(),
        )]);
        let mut out = Vec::new();
        let result = berth::run(Invocation {
            args: &args,
            root: Some(self.worktree.path()),
            components,
            env: &env,
            containment: &self.containment,
            out: &mut out,
            machine: berth::Machine {
                clock: Some(&NoWaits),
                port_is_free: Some(&|port| !self.taken.borrow().contains(&port)),
                containers: Some(&self.docker),
            },
        });
        (String::from_utf8(out).unwrap(), result)
    }

    /// Runs berth, and returns what it printed. Panics when the command
    /// fails.
    fn run(&self, args: &[&str]) -> String {
        let (out, result) = self.run_beside(&[], args);
        result.unwrap_or_else(|error| panic!("berth {args:?} failed: {error}"));
        out
    }

    /// The message of the failure of `berth ARGS`.
    fn error(&self, args: &[&str]) -> String {
        self.run_beside(&[], args).1.expect_err("the command succeeded").to_string()
    }

    /// The saved record of the port `label` of the component `component`.
    fn port(&self, component: &str, label: &str) -> Data {
        let text = std::fs::read_to_string(self.root().join(".berth/ports.json")).unwrap();
        serde_json::from_str::<Data>(&text).unwrap()[component][label].clone()
    }

    /// What the saved ports record as the source of a port that the mapper
    /// file `file` chose.
    fn by_mapper(&self, file: &str) -> String {
        format!("mapper {}", self.user_dir().join(file).display())
    }
}

/// The mapper files of `examples/`.
const MAPPERS: [&str; 2] = ["ports-slots.lua", "ports-fixed.lua"];

#[test]
fn every_lua_file_of_the_examples_is_a_listed_component_file_or_a_mapper() {
    let config = config();
    let mut covered: BTreeSet<String> = config["components"]
        .as_array()
        .unwrap()
        .iter()
        .map(|name| name.as_str().unwrap().to_string())
        .collect();
    assert!(MAPPERS.contains(&config["port_mapper"].as_str().unwrap()));
    covered.extend(MAPPERS.map(str::to_string));

    assert_eq!(covered, lua_files());
}

#[test]
fn the_examples_load_with_each_mapper_and_help_lists_their_components_and_options() {
    for mapper in MAPPERS {
        let fixture = Fixture::with_mapper(mapper);

        let help = fixture.run(&["--help"]);

        assert_eq!(
            component_lines(&help),
            ["ticker", "web", "app-env", "cache    off unless --with cache turns it on"],
            "{mapper}: {help}"
        );
        assert!(help.contains("\n  --web-dir DIR  Serve the directory DIR of the worktree (default: .) [web]\n"), "{help}");
        assert_eq!(help.contains("\n  --slot N "), mapper == "ports-slots.lua", "{mapper}: {help}");
    }
}

#[test]
fn up_starts_the_processes_of_the_examples_and_writes_the_environment() {
    let fixture = Fixture::new();

    let out = fixture.run(&["up", "--web-dir", "public"]);

    let config_file = fixture.user_dir().join("config.toml");
    assert!(out.starts_with(&format!("from {}: --memory-limit 2G\n", config_file.display())), "{out}");
    assert!(out.ends_with("\nticker: started\nweb: started\n"), "{out}");
    assert_eq!(
        fixture.containment.command_of("ticker"),
        ["sh", "-c", "while true; do date; sleep 1; done"]
    );
    let port = fixture.port("web", "http")["port"].as_u64().unwrap().to_string();
    let directory = fixture.root().join("public");
    assert_eq!(
        fixture.containment.command_of("web"),
        [
            "python3", "-m", "http.server", port.as_str(),
            "--bind", "127.0.0.1",
            "--directory", directory.to_str().unwrap(),
        ]
    );
    let environment = std::fs::read_to_string(fixture.root().join(".berth/env")).unwrap();
    assert!(environment.contains("export APP_ENV='development'\n"), "{environment}");
    assert!(environment.contains(&format!("export APP_URL='http://127.0.0.1:{port}'\n")), "{environment}");
    let status = fixture.run(&["status"]);
    assert!(status.contains(&format!("\n  url: http://127.0.0.1:{port}/\n")), "{status}");
}

#[test]
fn the_web_example_refuses_a_directory_outside_the_worktree() {
    let fixture = Fixture::new();

    let error = fixture.error(&["up", "--web-dir", "../elsewhere"]);

    assert_eq!(error, "--web-dir ../elsewhere: the directory must be a path within the worktree");
    assert!(fixture.containment.started.borrow().is_empty());
}

#[test]
fn the_app_env_example_sets_no_url_while_web_is_off() {
    let fixture = Fixture::new();

    fixture.run(&["up", "--without", "web"]);

    let environment = std::fs::read_to_string(fixture.root().join(".berth/env")).unwrap();
    assert_eq!(environment, "export APP_ENV='development'\n");
}

#[test]
fn the_cache_example_creates_a_redis_container_on_the_port_of_its_slot() {
    let fixture = Fixture::new();

    let out = fixture.run(&["up", "--with", "cache", "--slot", "3"]);

    assert!(out.ends_with("cache: started\n"), "{out}");
    let commands = fixture.docker.commands.borrow();
    let create = commands.iter().find(|command| command.starts_with("docker create ")).expect("no create");
    assert!(create.contains(" --publish 127.0.0.1:20310:6379 "), "{create}");
    assert!(create.ends_with(" redis:7-alpine"), "{create}");
}

/// The Lua code blocks of the Markdown text `page`, each without the
/// indentation that its fence has.
fn lua_blocks(page: &str) -> Vec<String> {
    let mut blocks = Vec::new();
    let mut block: Option<(usize, String)> = None;
    for line in page.lines() {
        let indent = line.len() - line.trim_start().len();
        match &mut block {
            None if line.trim() == "```lua" => block = Some((indent, String::new())),
            None => {}
            Some((_, text)) if line.trim() == "```" => {
                blocks.push(std::mem::take(text));
                block = None;
            }
            Some((indent, text)) => {
                *text += line.get(*indent..).unwrap_or_default();
                *text += "\n";
            }
        }
    }
    blocks
}

#[test]
fn every_lua_block_of_the_guide_is_text_of_an_example_file() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let sources: Vec<String> = lua_files()
        .iter()
        .map(|name| std::fs::read_to_string(examples().join(name)).unwrap())
        .collect();
    let mut pages = vec![root.join("README.md")];
    pages.extend(std::fs::read_dir(root.join("docs")).unwrap().map(|entry| entry.unwrap().path()));
    let mut blocks = 0;
    for page in pages {
        for block in lua_blocks(&std::fs::read_to_string(&page).unwrap()) {
            assert!(
                sources.iter().any(|source| source.contains(&block)),
                "{}: no file of examples/ holds this block:\n{block}",
                page.display()
            );
            blocks += 1;
        }
    }
    assert!(blocks > 0, "the guide has no Lua block");
}

/// A component that no example mapper knows, with the port `label`.
fn unknown(label: &str) -> Description {
    Description::named("unknown")
        .set("ports", json!([label]))
        .hook("status", |_, _| Ok(json!({ "state": "stopped" })))
}

#[test]
fn the_slots_mapper_gives_each_known_port_its_offset_in_the_block_of_the_slot() {
    let fixture = Fixture::new();

    let (_, result) = fixture.run_beside(&[unknown("x")], &["up", "--slot", "3", "--with", "cache"]);

    result.unwrap();
    let source = fixture.by_mapper("ports-slots.lua");
    assert_eq!(fixture.port("web", "http"), json!({ "port": 20300, "source": source, "in_use": true }));
    assert_eq!(fixture.port("cache", "redis"), json!({ "port": 20310, "source": source, "in_use": true }));
    // No opinion about a port that the mapper does not list.
    assert_eq!(fixture.port("unknown", "x")["source"], "assigned");
}

#[test]
fn the_slots_mapper_saves_the_slot_and_has_no_opinion_without_one() {
    let fixture = Fixture::new();

    fixture.run(&["up"]);

    assert_eq!(fixture.port("web", "http")["source"], "assigned");

    fixture.run(&["up", "--slot", "0"]);
    let out = fixture.run(&["up"]);

    assert!(out.contains("from the last up: --slot 0\n"), "{out}");
    assert_eq!(fixture.port("web", "http")["port"], 20000);
}

#[test]
fn the_slots_mapper_refuses_a_slot_that_is_not_a_whole_number_in_its_range() {
    for slot in ["x", "1.5", "-1", "50"] {
        let fixture = Fixture::new();

        let error = fixture.error(&["up", &format!("--slot={slot}")]);

        assert_eq!(error, format!("--slot {slot}: the slot must be a whole number from 0 to 49"));
        assert!(fixture.containment.started.borrow().is_empty());
    }
}

#[test]
fn the_fixed_mapper_gives_the_listed_port_its_number_and_up_fails_when_the_port_is_taken() {
    let fixture = Fixture::with_mapper("ports-fixed.lua");
    fixture.taken.borrow_mut().insert(8080);

    let error = fixture.error(&["up"]);

    assert!(error.contains("\n  port 8080 (web http)\n"), "{error}");
    assert!(fixture.containment.started.borrow().is_empty());

    fixture.taken.borrow_mut().clear();
    fixture.run(&["up"]);

    let source = fixture.by_mapper("ports-fixed.lua");
    assert_eq!(fixture.port("web", "http"), json!({ "port": 8080, "source": source, "in_use": true }));
}

/// Runs the binary in `worktree` with the configuration home `config_home`.
/// The variables that name a systemd user session are removed, so that the
/// binary picks best-effort containment on every machine.
fn binary(worktree: &Path, config_home: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_berth"))
        .args(args)
        .current_dir(worktree)
        .env("HOME", worktree)
        .env("XDG_CONFIG_HOME", config_home)
        .env_remove("XDG_RUNTIME_DIR")
        .env_remove("DBUS_SESSION_BUS_ADDRESS")
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

/// Removes the instance of a worktree when dropped, so that a failed test
/// leaves no process behind.
struct DownOnDrop<'a> {
    worktree: &'a Path,
    config_home: &'a Path,
}

impl Drop for DownOnDrop<'_> {
    fn drop(&mut self) {
        binary(self.worktree, self.config_home, &["down"]);
    }
}

#[test]
fn the_ticker_example_runs_as_a_real_process_that_writes_its_log_until_stop() {
    let worktree = tempfile::tempdir().unwrap();
    std::fs::create_dir(worktree.path().join(".git")).unwrap();
    let config_home = tempfile::tempdir().unwrap();
    let user_dir = config_home.path().join("berth");
    std::fs::create_dir(&user_dir).unwrap();
    std::fs::copy(examples().join("ticker.lua"), user_dir.join("ticker.lua")).unwrap();
    std::fs::write(user_dir.join("config.toml"), "components = [\"ticker.lua\"]\n").unwrap();
    let text = |bytes: &[u8]| String::from_utf8(bytes.to_vec()).unwrap();
    let berth = |args: &[&str]| binary(worktree.path(), config_home.path(), args);
    let _guard = DownOnDrop { worktree: worktree.path(), config_home: config_home.path() };

    let up = berth(&["up"]);

    assert_eq!((text(&up.stdout).as_str(), text(&up.stderr).as_str()), ("ticker: started\n", ""));
    let log = worktree.path().join(".berth/logs/ticker.log");
    common::wait_for("a line in the log of ticker", || {
        std::fs::read_to_string(&log).is_ok_and(|log| log.ends_with('\n'))
    });
    let status = berth(&["status"]);
    assert!(text(&status.stdout).contains("\nticker: running, ready\n"), "{}", text(&status.stdout));

    let stop = berth(&["stop"]);

    assert!(stop.status.success(), "{}", text(&stop.stderr));
    let status = berth(&["status"]);
    assert!(text(&status.stdout).ends_with("\nprocesses: none\n"), "{}", text(&status.stdout));
}

/// The lines of the components in `help`, without the lines of their files.
fn component_lines(help: &str) -> Vec<&str> {
    let heading = "\nComponents, each under the file that defines it:\n";
    let section = &help[help.find(heading).expect("the help has no components") + heading.len()..];
    let section = section.split("\n\n").next().unwrap_or_default();
    section.lines().filter_map(|line| line.strip_prefix("    ")).collect()
}
