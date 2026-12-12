//! The files of `examples/`: `examples/repository` loaded as a worktree with
//! its `berth.toml`, and `examples/user` loaded as the user directory with
//! its projects. Every Lua file there must load, so that an example that
//! stops being valid fails here. The tests run the examples with a
//! containment and a container program that start nothing, and one test
//! starts the process of `ticker.lua` for real.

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

/// Every file below the directory `dir`.
fn files_below(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        match path.is_dir() {
            true => files.extend(files_below(&path)),
            false => files.push(path),
        }
    }
    files
}

/// The Lua files of `examples/`.
fn lua_files() -> BTreeSet<PathBuf> {
    files_below(&examples()).into_iter().filter(|file| file.extension().is_some_and(|ext| ext == "lua")).collect()
}

/// The config files of `examples/`: the repository's, the global one of the
/// user directory, and that of each project.
fn config_files() -> BTreeSet<PathBuf> {
    files_below(&examples()).into_iter().filter(|file| file.extension().is_some_and(|ext| ext == "toml")).collect()
}

fn table(config_file: &Path) -> toml::Table {
    std::fs::read_to_string(config_file).unwrap().parse().unwrap()
}

/// The global config file of the example user directory.
fn user_config() -> toml::Table {
    table(&examples().join("user/config.toml"))
}

/// Copies the directory `from`, with everything below it, to `to`.
fn copy_dir(from: &Path, to: &Path) {
    for file in files_below(from) {
        let target = to.join(file.strip_prefix(from).unwrap());
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::copy(&file, &target).unwrap();
    }
}

/// Runs git in `dir`, without the configuration of the machine.
fn git(dir: &Path, args: &[&str]) {
    let output = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?} failed: {}", String::from_utf8_lossy(&output.stderr));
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

/// A temporary home whose user directory, `.config/berth`, is a copy of
/// `examples/user`, and a worktree in that home.
struct Fixture {
    home: tempfile::TempDir,
    /// The worktree's root, as a path from the home.
    worktree: &'static str,
    containment: Recording,
    docker: FakeDocker,
    /// Ports that something listens on. Every other port is free.
    taken: RefCell<BTreeSet<u16>>,
}

impl Fixture {
    /// A fixture whose worktree is `~/work/app`: a copy of
    /// `examples/repository` in a git repository whose remote `origin` has
    /// the URL `remote`.
    fn cloned_from(remote: &str) -> Fixture {
        let fixture = Fixture::at("work/app");
        copy_dir(&examples().join("repository"), &fixture.root());
        git(&fixture.root(), &["init", "--quiet"]);
        git(&fixture.root(), &["remote", "add", "origin", remote]);
        fixture
    }

    /// A fixture whose worktree is a clone of the repository that the
    /// example project `app` names, by the ssh form of the URL.
    fn new() -> Fixture {
        Fixture::cloned_from("git@github.com:example/app.git")
    }

    /// A fixture whose worktree is the empty directory `worktree` of the
    /// home, which is not a git repository.
    fn at(worktree: &'static str) -> Fixture {
        let fixture = Fixture {
            home: tempfile::tempdir().unwrap(),
            worktree,
            containment: Recording::default(),
            docker: FakeDocker::default(),
            taken: RefCell::default(),
        };
        std::fs::create_dir_all(fixture.root()).unwrap();
        copy_dir(&examples().join("user"), &fixture.user_dir());
        fixture
    }

    /// A fixture whose global config file names the mapper file `mapper` in
    /// place of the one that the example names.
    fn with_mapper(mapper: &str) -> Fixture {
        let fixture = Fixture::new();
        let named = user_config()["port_mapper"].as_str().unwrap().to_string();
        let file = fixture.user_dir().join("config.toml");
        let text = std::fs::read_to_string(&file).unwrap();
        std::fs::write(&file, text.replace(&format!("\"{named}\""), &format!("\"{mapper}\""))).unwrap();
        fixture
    }

    /// The canonical path of the home.
    fn home(&self) -> PathBuf {
        self.home.path().canonicalize().unwrap()
    }

    fn user_dir(&self) -> PathBuf {
        self.home().join(".config/berth")
    }

    fn root(&self) -> PathBuf {
        self.home().join(self.worktree)
    }

    /// Runs berth in the worktree with the example user directory and with
    /// `components` beside the examples. The invocation has the `PATH` of
    /// the test, so that berth finds git. Returns what it printed with its
    /// result.
    fn run_beside(&self, components: &[Description], args: &[&str]) -> (String, Result<(), Error>) {
        let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        let env = BTreeMap::from([
            ("HOME".to_string(), self.home().to_str().unwrap().to_string()),
            ("PATH".to_string(), std::env::var("PATH").unwrap()),
        ]);
        let mut out = Vec::new();
        let result = berth::run(Invocation {
            args: &args,
            root: Some(&self.root()),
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

/// The modules of `examples/`: Lua files that component files load with
/// `require`, and that no config file lists.
const MODULES: [&str; 1] = ["user/projects/site/http_server.lua"];

#[test]
fn every_lua_file_of_the_examples_is_a_component_file_of_a_config_file_a_mapper_or_a_module() {
    let mut covered: BTreeSet<PathBuf> = MAPPERS.iter().map(|mapper| examples().join("user").join(mapper)).collect();
    covered.extend(MODULES.iter().map(|module| examples().join(module)));
    for config_file in config_files() {
        let config = table(&config_file);
        let listed = config.get("components").and_then(|components| components.as_array());
        for name in listed.into_iter().flatten() {
            covered.insert(config_file.parent().unwrap().join(name.as_str().unwrap()));
        }
    }
    assert!(MAPPERS.contains(&user_config()["port_mapper"].as_str().unwrap()));

    assert_eq!(covered, lua_files());
}

#[test]
fn the_example_config_files_are_those_of_a_repository_a_user_directory_and_two_projects() {
    let files: Vec<PathBuf> =
        config_files().iter().map(|file| file.strip_prefix(examples()).unwrap().to_path_buf()).collect();

    assert_eq!(
        files,
        ["repository/berth.toml", "user/config.toml", "user/projects/app/config.toml", "user/projects/site/config.toml"]
            .map(PathBuf::from)
    );
}

#[test]
fn the_examples_load_with_each_mapper_and_help_lists_their_components_and_options() {
    for mapper in MAPPERS {
        let fixture = Fixture::with_mapper(mapper);

        let help = fixture.run(&["--help"]);

        assert_eq!(
            component_lines(&help),
            [
                "web",
                "app-env",
                "cache    off unless --with cache turns it on",
                "ticker   replaces that of the repository"
            ],
            "{mapper}: {help}"
        );
        assert!(
            help.contains(
                "\n  project app, ~/.config/berth/projects/app/ticker.lua:\n    ticker   replaces that of the repository\n"
            ),
            "{help}"
        );
        assert!(
            help.ends_with(
                "\nProjects in ~/.config/berth/projects:\n  app   applies to this worktree\n  site  does not apply to this worktree\n"
            ),
            "{help}"
        );
        assert!(help.contains("\n  --web-dir DIR  Serve the directory DIR of the worktree (default: .) [web]\n"), "{help}");
        assert!(
            help.contains(
                "\n  --app-env ENV  Set the variable APP_ENV to ENV (values: development, test) \
                 (default: development) [app-env]\n"
            ),
            "{help}"
        );
        assert_eq!(help.contains("\n  --slot N "), mapper == "ports-slots.lua", "{mapper}: {help}");
    }
}

#[test]
fn up_starts_the_processes_of_the_examples_and_writes_the_environment() {
    let fixture = Fixture::new();

    let out = fixture.run(&["up"]);

    // The project's default wins over the global config file's, and the
    // project's component "ticker" replaces the repository's.
    let defaults = "from ~/.config/berth/projects/app/config.toml: --memory-limit 4G\n\
                    from ~/work/app/berth.toml: --web-dir public\n";
    assert!(out.starts_with(defaults), "{out}");
    assert!(out.ends_with("\nweb: started\nticker: started\n"), "{out}");
    assert_eq!(
        fixture.containment.command_of("ticker"),
        ["sh", "-c", "while true; do date; sleep 10; done"]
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
    // The value of the global config file wins over the repository's.
    assert!(environment.contains("export API_HOST='staging.example.com'\n"), "{environment}");
    assert!(environment.contains(&format!("export APP_URL='http://127.0.0.1:{port}'\n")), "{environment}");
    let status = fixture.run(&["status"]);
    assert!(status.contains(&format!("\n  url: http://127.0.0.1:{port}/\n")), "{status}");
    assert!(
        status.contains(
            "\nlayer repository: ~/work/app/berth.toml\n\
             layer user: ~/.config/berth/config.toml\n\
             layer project app: ~/.config/berth/projects/app/config.toml\n"
        ),
        "{status}"
    );
}

#[test]
fn the_example_repository_alone_starts_its_own_components() {
    let fixture = Fixture::new();
    std::fs::remove_dir_all(fixture.user_dir()).unwrap();

    let out = fixture.run(&["up"]);

    assert_eq!(out, "from ~/work/app/berth.toml: --web-dir public\nticker: started\nweb: started\n");
    assert_eq!(
        fixture.containment.command_of("ticker"),
        ["sh", "-c", "while true; do date; sleep 1; done"]
    );
    let environment = std::fs::read_to_string(fixture.root().join(".berth/env")).unwrap();
    assert!(environment.contains("export API_HOST='api.example.com'\n"), "{environment}");
}

#[test]
fn the_app_project_does_not_apply_to_a_clone_of_another_repository() {
    let fixture = Fixture::cloned_from("git@github.com:example/other.git");

    let out = fixture.run(&["up"]);

    let defaults = "from ~/.config/berth/config.toml: --memory-limit 2G\n\
                    from ~/work/app/berth.toml: --web-dir public\n";
    assert!(out.starts_with(defaults), "{out}");
    assert!(out.ends_with("\nticker: started\nweb: started\n"), "{out}");
    let help = fixture.run(&["--help"]);
    assert!(help.contains("\n  app   does not apply to this worktree\n"), "{help}");
}

#[test]
fn the_site_project_applies_to_each_worktree_that_its_paths_match_and_starts_the_preview() {
    for worktree in ["work/site", "work/site-redesign"] {
        let fixture = Fixture::at(worktree);

        let out = fixture.run(&["up"]);

        assert!(out.starts_with("from ~/.config/berth/config.toml: --memory-limit 2G\n"), "{worktree}: {out}");
        assert!(out.ends_with("\npreview: started\n"), "{worktree}: {out}");
        let port = fixture.port("preview", "http")["port"].as_u64().unwrap().to_string();
        assert_eq!(
            fixture.containment.command_of("preview"),
            [
                "python3", "-m", "http.server", port.as_str(),
                "--bind", "127.0.0.1",
                "--directory", fixture.root().to_str().unwrap(),
            ],
            "{worktree}"
        );
    }
}

#[test]
fn the_docs_and_the_preview_examples_are_built_by_the_module_that_both_require() {
    let fixture = Fixture::at("work/site");

    let out = fixture.run(&["up", "--with", "docs"]);

    assert!(out.ends_with("\npreview: started\ndocs: started\n"), "{out}");
    let root = fixture.root();
    for (component, directory) in [("docs", root.join("docs")), ("preview", root.clone())] {
        let port = fixture.port(component, "http")["port"].as_u64().unwrap().to_string();
        assert_eq!(
            fixture.containment.command_of(component),
            [
                "python3", "-m", "http.server", port.as_str(),
                "--bind", "127.0.0.1",
                "--directory", directory.to_str().unwrap(),
            ],
            "{component}"
        );
    }
    assert_ne!(fixture.port("docs", "http")["port"], fixture.port("preview", "http")["port"]);
}

#[test]
fn the_database_example_creates_the_container_of_the_engine_that_its_option_names() {
    for (engine, image, inside) in [(None, "postgres:17", 5432), (Some("mysql"), "mysql:8.4", 3306)] {
        let fixture = Fixture::at("work/site");
        let mut args = vec!["up", "--with", "database"];
        args.extend(engine.into_iter().flat_map(|engine| ["--site-db", engine]));

        let out = fixture.run(&args);

        assert!(out.contains("\ndatabase: started\n"), "{image}: {out}");
        let port = fixture.port("database", "db")["port"].as_u64().unwrap();
        let commands = fixture.docker.commands.borrow();
        let create = commands.iter().find(|command| command.starts_with("docker create ")).expect("no create");
        assert!(create.contains(&format!(" --publish 127.0.0.1:{port}:{inside} ")), "{create}");
        assert!(create.ends_with(&format!(" {image}")), "{create}");
        let environment = std::fs::read_to_string(fixture.root().join(".berth/env")).unwrap();
        assert_eq!(environment, format!("export SITE_DB_PORT='{port}'\n"));
    }
}

#[test]
fn no_example_project_applies_to_another_worktree_and_up_says_that_nothing_is_configured() {
    let fixture = Fixture::at("work/site/docs");

    let error = fixture.error(&["up"]);

    assert!(error.starts_with("nothing is configured for this repository: "), "{error}");
    assert!(fixture.containment.started.borrow().is_empty());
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
    assert_eq!(environment, "export API_HOST='staging.example.com'\nexport APP_ENV='development'\n");
}

#[test]
fn the_app_env_example_sets_the_variable_to_a_value_among_its_choices_and_rejects_another() {
    let fixture = Fixture::new();

    let error = fixture.error(&["up", "--app-env", "production"]);
    assert_eq!(error, "--app-env production: the value must be development or test");
    assert!(!fixture.root().join(".berth").exists());

    fixture.run(&["up", "--without", "web", "--app-env", "test"]);
    let environment = std::fs::read_to_string(fixture.root().join(".berth/env")).unwrap();
    assert_eq!(environment, "export API_HOST='staging.example.com'\nexport APP_ENV='test'\n");
}

#[test]
fn the_cache_example_creates_a_redis_container_on_the_port_of_its_slot() {
    let fixture = Fixture::new();

    let out = fixture.run(&["up", "--with", "cache", "--slot", "3"]);

    assert!(out.contains("\ncache: started\n"), "{out}");
    let commands = fixture.docker.commands.borrow();
    let create = commands.iter().find(|command| command.starts_with("docker create ")).expect("no create");
    assert!(create.contains(" --publish 127.0.0.1:20310:6379 "), "{create}");
    assert!(create.ends_with(" redis:7-alpine"), "{create}");
}

#[test]
fn the_app_env_example_sets_the_url_of_the_cache_only_while_the_cache_is_on() {
    let fixture = Fixture::new();

    fixture.run(&["up", "--with", "cache", "--slot", "3"]);
    let environment = std::fs::read_to_string(fixture.root().join(".berth/env")).unwrap();
    assert!(environment.contains("export CACHE_URL='redis://127.0.0.1:20310'\n"), "{environment}");

    fixture.run(&["up", "--without", "cache"]);
    let environment = std::fs::read_to_string(fixture.root().join(".berth/env")).unwrap();
    assert!(!environment.contains("CACHE_URL"), "{environment}");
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
    let sources: Vec<String> = lua_files().iter().map(|file| std::fs::read_to_string(file).unwrap()).collect();
    let mut pages = vec![root.join("README.md")];
    let docs = std::fs::read_dir(root.join("docs")).unwrap().map(|entry| entry.unwrap().path());
    pages.extend(docs.filter(|path| path.is_file()));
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
    // The first instance of the README: a `berth.toml` that lists one file.
    let worktree = tempfile::tempdir().unwrap();
    std::fs::create_dir(worktree.path().join(".git")).unwrap();
    std::fs::copy(examples().join("repository/berth/ticker.lua"), worktree.path().join("ticker.lua")).unwrap();
    std::fs::write(worktree.path().join("berth.toml"), "components = [\"ticker.lua\"]\n").unwrap();
    let config_home = tempfile::tempdir().unwrap();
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
