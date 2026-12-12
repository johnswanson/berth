//! The user's defaults: the default options and the instance directory that
//! the config file of the user directory gives, through the engine's entry
//! point. Every test here has its own temporary configuration home. One test
//! starts a real process, and stops it by the identity of its own temporary
//! worktree.

mod common;

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use berth::containment::{BestEffort, Containment, Member, MemoryCoverage, Start};
use berth::{Data, Description, Error, Invocation};
use serde_json::json;

/// A containment with no processes.
struct NoProcesses;

impl Containment for NoProcesses {
    fn start(&self, start: &Start) -> Result<u32, Error> {
        panic!("a fake component started the process {:?}", start.command)
    }
    fn members(&self, _identity: &str) -> Result<Vec<Member>, Error> {
        Ok(Vec::new())
    }
    fn stop(&self, _identity: &str, _component: Option<&str>, _grace: Duration) -> Result<(), Error> {
        Ok(())
    }
    fn limit_memory(&self, _identity: &str, _bytes: Option<u64>) -> Result<MemoryCoverage, Error> {
        Ok(MemoryCoverage::NotEnforced)
    }
}

/// A temporary worktree, a temporary configuration home, and a record of the
/// calls made during the worktree's commands.
struct Fixture {
    worktree: tempfile::TempDir,
    config_home: tempfile::TempDir,
    calls: Rc<RefCell<Vec<String>>>,
    /// The settings that the latest configure hook received.
    settings: Rc<RefCell<Data>>,
}

impl Fixture {
    fn new() -> Fixture {
        Fixture {
            worktree: tempfile::tempdir().unwrap(),
            config_home: tempfile::tempdir().unwrap(),
            calls: Default::default(),
            settings: Default::default(),
        }
    }

    /// A fixture whose config file holds `config`.
    fn with_config(config: &str) -> Fixture {
        let fixture = Fixture::new();
        fixture.write_config(config);
        fixture
    }

    fn root(&self) -> PathBuf {
        self.worktree.path().canonicalize().unwrap()
    }

    fn config_file(&self) -> PathBuf {
        self.config_home.path().join("berth").join("config.toml")
    }

    /// Makes `config` the content of the config file of the user directory.
    fn write_config(&self, config: &str) {
        std::fs::create_dir_all(self.config_home.path().join("berth")).unwrap();
        std::fs::write(self.config_file(), config).unwrap();
    }

    /// A component whose start hook records `start NAME`.
    fn fake(&self, name: &str) -> Description {
        let (calls, call) = (self.calls.clone(), format!("start {name}"));
        Description::named(name).hook("start", move |_, _| {
            calls.borrow_mut().push(call.clone());
            Ok(Data::Null)
        })
    }

    /// A component with no hook but a configure hook, which records the
    /// settings of the run. It adds the options `--edition`, whose declared
    /// default is `oss`, and `--token`, which has none.
    fn reader(&self) -> Description {
        let settings = self.settings.clone();
        Description::named("reader")
            .set(
                "options",
                json!([{ "name": "edition", "default": "oss" }, { "name": "token" }]),
            )
            .hook("configure", move |_, received| {
                *settings.borrow_mut() = received.clone();
                Ok(received.clone())
            })
    }

    /// An environment that names the fixture's configuration home and
    /// nothing else.
    fn env(&self) -> BTreeMap<String, String> {
        BTreeMap::from([(
            "XDG_CONFIG_HOME".to_string(),
            self.config_home.path().to_str().unwrap().to_string(),
        )])
    }

    /// Runs berth in the worktree with the fixture's configuration home, and
    /// returns what it printed.
    fn run(&self, components: &[Description], args: &[&str]) -> Result<String, Error> {
        self.run_in(&self.env(), &NoProcesses, components, args)
    }

    /// Runs berth in the worktree with the environment `env` and the
    /// containment `containment`, and returns what it printed.
    fn run_in(
        &self,
        env: &BTreeMap<String, String>,
        containment: &dyn Containment,
        components: &[Description],
        args: &[&str],
    ) -> Result<String, Error> {
        let mut out = Vec::new();
        berth::run(Invocation {
            args: &common::argv(args),
            root: Some(self.worktree.path()),
            components,
            env,
            containment,
            out: &mut out,
            machine: berth::Machine::default(),
        })?;
        Ok(String::from_utf8(out).unwrap())
    }

    /// The fixture's environment with the `PATH` of the test, so that berth
    /// finds programs such as git.
    fn env_with_path(&self) -> BTreeMap<String, String> {
        let mut env = self.env();
        env.extend(common::plain_env());
        env
    }

    /// Runs git in the worktree with no configuration but the repository's,
    /// and returns whether it succeeded.
    fn git(&self, args: &[&str]) -> bool {
        std::process::Command::new("git")
            .args(args)
            .current_dir(self.root())
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("HOME", self.root())
            .env("XDG_CONFIG_HOME", self.config_home.path())
            .output()
            .unwrap()
            .status
            .success()
    }

    /// The content of the local exclude file of the worktree's repository.
    fn exclude(&self) -> String {
        std::fs::read_to_string(self.root().join(".git/info/exclude")).unwrap_or_default()
    }

    /// The message of the error that the command fails with.
    fn error(&self, components: &[Description], args: &[&str]) -> String {
        self.run(components, args).expect_err("the command succeeded").to_string()
    }

    /// The calls made since the last call of this function.
    fn calls(&self) -> Vec<String> {
        self.calls.take()
    }

    /// The options that the latest run handed to the reader component.
    fn options(&self) -> Data {
        self.settings.borrow()["options"].clone()
    }

    /// The saved options of the instance, as the file in the default
    /// instance directory holds them.
    fn saved(&self) -> Data {
        let text = std::fs::read_to_string(self.root().join(".berth/options.json")).unwrap();
        serde_json::from_str(&text).unwrap()
    }
}

fn opt_in(description: Description) -> Description {
    description.set("on_by_default", json!(false))
}

#[test]
fn an_option_resolves_as_the_command_line_over_the_saved_over_the_users_default_over_the_declared() {
    let fixture = Fixture::new();
    let components = [fixture.reader()];

    fixture.run(&components, &["up"]).unwrap();
    assert_eq!(fixture.options()["edition"], "oss", "the declared default");

    fixture.write_config("default_options = [\"--edition\", \"ee\", \"--token\", \"pro\"]\n");
    fixture.run(&components, &["up"]).unwrap();
    assert_eq!(fixture.options()["edition"], "ee", "the user's default over the declared one");
    assert_eq!(fixture.options()["token"], "pro");
    assert_eq!(fixture.saved(), json!({ "with": [], "without": [] }), "a default is not saved");

    fixture.run(&components, &["up", "--edition", "starter"]).unwrap();
    assert_eq!(fixture.options()["edition"], "starter", "the command line over the user's default");

    fixture.write_config("default_options = [\"--edition\", \"ee\"]\n");
    fixture.run(&components, &["up"]).unwrap();
    assert_eq!(fixture.options()["edition"], "starter", "the saved value over the user's default");
    assert_eq!(fixture.options().get("token"), None, "a default that the config file lost");

    fixture.run(&components, &["up", "--edition", "oss"]).unwrap();
    assert_eq!(fixture.options()["edition"], "oss", "the command line over the saved value");
}

#[test]
fn a_default_option_whose_value_is_not_among_the_choices_fails_before_any_hook_runs() {
    let fixture = Fixture::with_config("default_options = [\"--edition\", \"starter\"]\n");
    let calls = fixture.calls.clone();
    let components = [fixture
        .fake("backend")
        .set("options", json!([{ "name": "edition", "default": "oss", "choices": ["oss", "ee"] }]))
        .hook("configure", move |_, settings| {
            calls.borrow_mut().push("configure backend".to_string());
            Ok(settings.clone())
        })];

    assert_eq!(fixture.error(&components, &["up"]), "--edition starter: the value must be oss or ee");
    assert_eq!(fixture.calls(), Vec::<String>::new());
    assert!(!fixture.root().join(".berth").exists());

    // A value of the command line takes the place of the config file's.
    fixture.run(&components, &["up", "--edition", "ee"]).unwrap();
    assert_eq!(fixture.calls(), ["configure backend", "start backend"]);
}

#[test]
fn a_default_with_is_in_every_instance_until_a_without_takes_it_off_one_and_that_is_saved() {
    let fixture = Fixture::with_config("default_options = [\"--with\", \"postgres:17\"]\n");
    let components = [fixture.reader(), fixture.fake("web"), opt_in(fixture.fake("postgres"))];

    fixture.run(&components, &["up"]).unwrap();
    assert_eq!(fixture.calls(), ["start web", "start postgres"]);
    assert_eq!(fixture.options()["with"], json!([{ "name": "postgres", "version": "17" }]));

    fixture.run(&components, &["up", "--without", "postgres"]).unwrap();
    assert_eq!(fixture.calls(), ["start web"]);
    assert_eq!(fixture.saved(), json!({ "with": [], "without": ["postgres"] }));

    fixture.run(&components, &["up"]).unwrap();
    assert_eq!(fixture.calls(), ["start web"], "the saved --without holds over the default");
    assert_eq!(fixture.options()["with"], json!([]));

    // Another worktree's instance still has the default.
    let other = Fixture::with_config("default_options = [\"--with\", \"postgres:17\"]\n");
    let components = [other.fake("web"), opt_in(other.fake("postgres"))];
    other.run(&components, &["up"]).unwrap();
    assert_eq!(other.calls(), ["start web", "start postgres"]);
}

#[test]
fn default_with_entries_combine_with_the_saved_ones_and_the_saved_entry_for_a_name_wins() {
    let fixture = Fixture::with_config(
        "default_options = [\"--with\", \"postgres:17\", \"--without\", \"web\", \"--with=mail\"]\n",
    );
    let components = [
        fixture.reader(),
        fixture.fake("web"),
        opt_in(fixture.fake("postgres")),
        opt_in(fixture.fake("mail")),
        opt_in(fixture.fake("ldap")),
    ];

    fixture.run(&components, &["up", "--with", "ldap", "--with", "postgres:16"]).unwrap();
    assert_eq!(fixture.calls(), ["start postgres", "start mail", "start ldap"]);
    fixture.run(&components, &["up", "--with", "web"]).unwrap();

    assert_eq!(fixture.calls(), ["start web", "start postgres", "start mail", "start ldap"]);
    let with = fixture.options()["with"].clone();
    assert!(with.as_array().unwrap().contains(&json!({ "name": "postgres", "version": "16" })), "{with}");
    assert!(with.as_array().unwrap().contains(&json!({ "name": "mail" })), "{with}");
    assert_eq!(fixture.options()["without"], json!([]));
    assert_eq!(
        fixture.saved(),
        json!({
            "with": [{ "name": "ldap" }, { "name": "postgres", "version": "16" }, { "name": "web" }],
            "without": [],
        }),
        "the defaults are not saved"
    );
}

#[test]
fn up_prints_which_options_came_from_the_config_file() {
    let fixture = Fixture::with_config(
        "default_options = [\"--with\", \"postgres:17\", \"--with\", \"mail\", \"--edition\", \"ee\", \"--token\", \"pro\"]\n",
    );
    let components =
        [fixture.reader(), opt_in(fixture.fake("postgres")), opt_in(fixture.fake("mail"))];

    let file = fixture.config_file();
    let file = file.display();
    let first = fixture.run(&components, &["up", "--without", "mail", "--token", "none"]).unwrap();
    assert_eq!(
        first,
        format!("from {file}: --with postgres:17\nfrom {file}: --edition ee\npostgres: started\n")
    );

    let second = fixture.run(&components, &["up", "--edition", "oss"]).unwrap();
    assert_eq!(
        second,
        format!(
            "from {file}: --with postgres:17\n\
             from the last up: --without mail\n\
             from the last up: --token none\n\
             postgres: started\n"
        )
    );
}

/// The error of `up` with the config file `config`, without the name of the
/// config file and of the field that it starts with. Checks that nothing
/// started.
fn default_options_error(config: &str) -> String {
    let fixture = Fixture::with_config(config);
    let components = [fixture.reader(), fixture.fake("web"), opt_in(fixture.fake("mail"))];
    let error = fixture.error(&components, &["up"]);
    assert_eq!(fixture.calls(), [] as [&str; 0], "up started a component");
    let prefix = format!("{}: the field \"default_options\": ", fixture.config_file().display());
    error.strip_prefix(&prefix).unwrap_or_else(|| panic!("{error}")).to_string()
}

#[test]
fn a_one_run_option_is_rejected_in_the_default_options() {
    assert_eq!(
        default_options_error("default_options = [\"--with\", \"mail\", \"--wait\"]\n"),
        "--wait is an option for one run, and cannot be a default"
    );
    assert_eq!(
        default_options_error("default_options = [\"--timeout\", \"5\"]\n"),
        "--timeout is an option for one run, and cannot be a default"
    );
    assert_eq!(
        default_options_error("default_options = [\"--help\"]\n"),
        "--help is an option for one run, and cannot be a default"
    );
}

#[test]
fn the_default_options_are_parsed_as_the_command_line_of_up_is() {
    let fixture = Fixture::new();
    let components = [fixture.reader(), fixture.fake("web"), opt_in(fixture.fake("mail"))];
    for (words, toml) in [
        (vec!["--with", "mail:"], "[\"--with\", \"mail:\"]"),
        (vec!["--edition"], "[\"--edition\"]"),
        (vec!["--bogus", "1"], "[\"--bogus\", \"1\"]"),
        (vec!["--worktree", "/tmp"], "[\"--worktree\", \"/tmp\"]"),
        (vec!["status"], "[\"status\"]"),
        (vec!["--with", "nothing"], "[\"--with\", \"nothing\"]"),
        (vec!["--without", "nothing"], "[\"--without\", \"nothing\"]"),
    ] {
        let on_the_command_line = fixture.error(&components, &[vec!["up"], words].concat());
        assert_eq!(
            default_options_error(&format!("default_options = {toml}\n")),
            on_the_command_line
        );
    }
}

#[test]
fn default_options_that_are_not_a_list_of_words_are_an_error() {
    for config in ["default_options = \"--with mail\"\n", "default_options = [\"--timeout\", 5]\n"] {
        let fixture = Fixture::with_config(config);
        assert_eq!(
            fixture.error(&[fixture.fake("web")], &["up"]),
            format!(
                "{}: the field \"default_options\" must be a list of command-line arguments, one \
                 text for each word",
                fixture.config_file().display()
            )
        );
    }
}

#[test]
fn stop_goes_on_when_the_default_options_are_rejected_and_then_reports_them() {
    let fixture = Fixture::with_config("default_options = [\"--wait\"]\n");
    let (calls, web) = (fixture.calls.clone(), fixture.fake("web"));
    let web = web.hook("stop", move |_, _| {
        calls.borrow_mut().push("stop web".to_string());
        Ok(Data::Null)
    });

    let error = fixture.error(&[web], &["stop"]);

    assert_eq!(fixture.calls(), ["stop web"]);
    assert!(error.ends_with("--wait is an option for one run, and cannot be a default"), "{error}");
}

#[test]
fn the_instance_directory_is_where_the_config_file_says_relative_to_the_worktree() {
    let fixture = Fixture::with_config("instance_dir = \"local/dev-instance\"\n");
    let components = [fixture.reader(), fixture.fake("web")];
    let dir = fixture.root().join("local/dev-instance");

    fixture.run(&components, &["up", "--edition", "ee"]).unwrap();

    assert_eq!(fixture.settings.borrow()["instance_dir"], dir.to_str().unwrap());
    assert!(dir.join("options.json").is_file(), "the saved options are not in {}", dir.display());
    assert!(dir.join("state.json").is_file(), "the state is not in {}", dir.display());
    assert!(!fixture.root().join(".berth").exists(), "berth made the default directory too");

    let second = fixture.run(&components, &["up"]).unwrap();
    assert!(second.contains("from the last up: --edition ee\n"), "{second}");
    fixture.run(&components, &["stop"]).unwrap();
    assert!(!dir.join("state.json").exists(), "stop kept the state");
}

#[test]
fn an_instance_directory_that_is_not_a_path_within_the_worktree_is_an_error() {
    for (value, given) in [
        ("\"/var/berth\"", "\"/var/berth\""),
        ("\"../outside\"", "\"../outside\""),
        ("\"local/../..\"", "\"local/../..\""),
        ("\"\"", "\"\""),
        ("\".\"", "\".\""),
        ("7", "not text"),
    ] {
        let fixture = Fixture::with_config(&format!("instance_dir = {value}\n"));

        assert_eq!(
            fixture.error(&[fixture.fake("web")], &["up"]),
            format!(
                "{}: the field \"instance_dir\" must be a path within the worktree, relative to \
                 the worktree's root, and it is {given}",
                fixture.config_file().display()
            )
        );
        assert_eq!(fixture.calls(), [] as [&str; 0]);
    }
}

#[test]
fn up_makes_version_control_ignore_the_instance_directory_that_the_config_file_names() {
    let fixture = Fixture::with_config("instance_dir = \"local/dev-instance\"\n");
    let components = [fixture.fake("web")];
    assert!(fixture.git(&["init", "-q"]));
    assert!(!fixture.git(&["check-ignore", "-q", "local/dev-instance/state.json"]));

    fixture.run_in(&fixture.env_with_path(), &NoProcesses, &components, &["up"]).unwrap();
    fixture.run_in(&fixture.env_with_path(), &NoProcesses, &components, &["up"]).unwrap();

    assert!(fixture.git(&["check-ignore", "-q", "local/dev-instance/state.json"]));
    let exclude = fixture.exclude();
    assert_eq!(exclude.matches("/local/dev-instance/\n").count(), 1, "{exclude}");
    assert!(!exclude.contains(".berth"), "{exclude}");
}

#[test]
fn up_leaves_the_exclude_file_alone_when_the_repository_already_ignores_the_instance_directory() {
    for (config, ignored) in [("instance_dir = \"local/dev-instance\"\n", "local/\n"), ("", ".berth\n")] {
        let fixture = Fixture::with_config(config);
        assert!(fixture.git(&["init", "-q"]));
        std::fs::write(fixture.root().join(".gitignore"), ignored).unwrap();
        let before = fixture.exclude();

        fixture.run_in(&fixture.env_with_path(), &NoProcesses, &[fixture.fake("web")], &["up"]).unwrap();

        assert_eq!(fixture.exclude(), before, "with {ignored:?} in .gitignore");
    }
}

#[test]
fn up_adds_the_instance_directory_to_the_exclude_file_when_it_cannot_ask_git() {
    let fixture = Fixture::with_config("instance_dir = \"local/dev-instance\"\n");
    assert!(fixture.git(&["init", "-q"]));
    std::fs::write(fixture.root().join(".gitignore"), "local/\n").unwrap();

    // A PATH with one directory, which holds no git.
    let mut env = fixture.env();
    env.insert("PATH".to_string(), fixture.config_home.path().to_str().unwrap().to_string());
    fixture.run_in(&env, &NoProcesses, &[fixture.fake("web")], &["up"]).unwrap();

    assert!(fixture.exclude().ends_with("/local/dev-instance/\n"), "{}", fixture.exclude());
}

/// Stops every process of the instance of the worktree at `root` when
/// dropped, so that a failed test leaves nothing behind. The processes are
/// found by the identity of the test's own temporary worktree.
struct StopOnDrop(PathBuf);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        let _ = BestEffort.stop(&berth::identity_for_root(&self.0), None, Duration::ZERO);
    }
}

#[test]
fn stop_finds_the_processes_of_the_instance_after_the_instance_directory_changes() {
    let fixture = Fixture::with_config("instance_dir = \"first\"\n");
    let _guard = StopOnDrop(fixture.root());
    let script = "echo $$ > web.pid; exec sleep 30";
    let components = [Description::process("web", common::sh(script))];
    let env = fixture.env_with_path();

    fixture.run_in(&env, &BestEffort, &components, &["up"]).unwrap();
    let pid = common::pid_from_file(&fixture.root().join("web.pid"));
    assert!(fixture.root().join("first/logs/web.log").is_file(), "the log is not in first/");

    fixture.write_config("instance_dir = \"second\"\n");
    let status = fixture.run_in(&env, &BestEffort, &components, &["status"]).unwrap();
    assert!(status.contains("\nweb: running, ready\n"), "{status}");
    fixture.run_in(&env, &BestEffort, &components, &["stop"]).unwrap();

    common::wait_for("the process to end", || !common::alive(pid));
}
