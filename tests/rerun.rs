//! What a rerun of `up` restarts, and `restart NAME`, through the engine's
//! entry point, with fake components whose hooks record their calls. No test
//! here starts a process.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use berth::containment::{Containment, Member, MemoryCoverage, Start};
use berth::{Data, Description, Error, Helpers, Invocation};
use serde_json::json;

/// The calls that the hooks and the containment received, in order.
type Calls = Rc<RefCell<Vec<String>>>;

/// A containment with no processes, which records each call to `stop`.
struct NoProcesses {
    calls: Calls,
}

impl Containment for NoProcesses {
    fn start(&self, start: &Start) -> Result<u32, Error> {
        panic!("a fake component started the process {:?}", start.command)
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

/// A temporary worktree, the fake services that run in it, and a record of
/// the calls made during its commands.
struct Fixture {
    dir: tempfile::TempDir,
    calls: Calls,
    /// The argument of the latest call of each hook, by `HOOK NAME`.
    arguments: Rc<RefCell<BTreeMap<String, Data>>>,
    /// The names of the services that are running.
    running: Rc<RefCell<BTreeSet<String>>>,
    /// How many times a start hook of a service has run.
    starts: Rc<Cell<u64>>,
}

type HookFn = Box<dyn Fn(&Helpers, &Data) -> Result<Data, Error>>;

impl Fixture {
    fn new() -> Fixture {
        Fixture {
            dir: tempfile::tempdir().unwrap(),
            calls: Calls::default(),
            arguments: Default::default(),
            running: Default::default(),
            starts: Default::default(),
        }
    }

    /// The text of the file `name` of the instance directory, or `None`
    /// when there is no such file.
    fn saved(&self, name: &str) -> Option<String> {
        let dir: PathBuf = self.dir.path().join(".berth");
        std::fs::read_to_string(dir.join(name)).ok()
    }

    /// A hook that keeps its argument as the argument of `call`, and returns
    /// nothing. It adds `call` to the calls when `listed` is true.
    fn recorder(&self, call: String, listed: bool) -> HookFn {
        let (calls, arguments) = (self.calls.clone(), self.arguments.clone());
        Box::new(move |_, argument| {
            if listed {
                calls.borrow_mut().push(call.clone());
            }
            arguments.borrow_mut().insert(call.clone(), argument.clone());
            Ok(Data::Null)
        })
    }

    /// A fake service. Its start hook records `start NAME`, and returns the
    /// state `{"start": N}` on the Nth start of any service of the fixture.
    /// Its stop hook records `stop NAME`. Its status hook says whether the
    /// last of the two that ran was the start hook, and is not in the calls.
    fn service(&self, name: &str) -> Description {
        let start = self.recorder(format!("start {name}"), true);
        let stop = self.recorder(format!("stop {name}"), true);
        let status = self.recorder(format!("status {name}"), false);
        let (starts, name) = (self.starts.clone(), name.to_string());
        let (started, stopped, asked) = (self.running.clone(), self.running.clone(), self.running.clone());
        let (start_name, stop_name) = (name.clone(), name.clone());
        Description::named(&name)
            .hook("start", move |helpers, context| {
                start(helpers, context)?;
                started.borrow_mut().insert(start_name.clone());
                starts.set(starts.get() + 1);
                Ok(json!({ "start": starts.get() }))
            })
            .hook("stop", move |helpers, context| {
                stop(helpers, context)?;
                stopped.borrow_mut().remove(&stop_name);
                Ok(Data::Null)
            })
            .hook("status", move |helpers, context| {
                status(helpers, context)?;
                let state = if asked.borrow().contains(&name) { "running" } else { "stopped" };
                Ok(json!({ "state": state }))
            })
    }

    /// The argument of the latest call of the hook `call`, as `HOOK NAME`.
    fn argument(&self, call: &str) -> Data {
        self.arguments.borrow().get(call).unwrap_or_else(|| panic!("no call {call:?}")).clone()
    }

    /// Runs berth in the worktree, and returns what it printed.
    fn run(&self, components: &[Description], args: &[&str]) -> Result<String, Error> {
        let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        let mut out = Vec::new();
        berth::run(Invocation {
            args: &args,
            root: Some(self.dir.path()),
            components,
            env: &BTreeMap::new(),
            containment: &NoProcesses { calls: self.calls.clone() },
            out: &mut out,
            machine: berth::Machine::default(),
        })?;
        Ok(String::from_utf8(out).unwrap())
    }

    /// The calls made since the last call of this function.
    fn calls(&self) -> Vec<String> {
        self.calls.take()
    }
}

/// `description` with the option `--NAME VALUE`.
fn with_option(description: Description, name: &str) -> Description {
    description.set("options", json!([{ "name": name, "default": "a" }]))
}

/// `description` with a restart value that is the value of the option
/// `option`.
fn restarting_on(description: Description, option: &'static str) -> Description {
    description.hook("restart_value", move |_, settings| Ok(settings["options"][option].clone()))
}

#[test]
fn a_rerun_leaves_alone_a_running_component_whose_restart_value_is_equal() {
    let fixture = Fixture::new();
    let components = [restarting_on(with_option(fixture.service("web"), "mode"), "mode")];
    fixture.run(&components, &["up"]).unwrap();
    fixture.calls();

    let output = fixture.run(&components, &["up"]).unwrap();

    assert_eq!(output, "web: unchanged\n");
    assert_eq!(fixture.calls(), Vec::<String>::new());
}

#[test]
fn a_rerun_stops_and_starts_a_running_component_whose_restart_value_differs() {
    let fixture = Fixture::new();
    let components = [restarting_on(with_option(fixture.service("web"), "mode"), "mode")];
    fixture.run(&components, &["up"]).unwrap();
    fixture.calls();

    let output = fixture.run(&components, &["up", "--mode", "b"]).unwrap();

    assert_eq!(output, "web: restarted\n");
    assert_eq!(fixture.calls(), ["stop web", "kill web", "start web"]);
}

#[test]
fn a_rerun_starts_a_component_that_is_not_running_without_stopping_it() {
    let fixture = Fixture::new();
    let components = [restarting_on(with_option(fixture.service("web"), "mode"), "mode")];
    fixture.run(&components, &["up"]).unwrap();
    fixture.calls();
    fixture.running.borrow_mut().clear();

    let output = fixture.run(&components, &["up"]).unwrap();

    assert_eq!(output, "web: started\n");
    assert_eq!(fixture.calls(), ["start web"]);
}

#[test]
fn a_rerun_stops_in_reverse_order_before_it_starts_in_order() {
    let fixture = Fixture::new();
    let components = [
        restarting_on(fixture.service("web"), "mode").set("after", json!(["db"])),
        restarting_on(with_option(fixture.service("db"), "mode"), "mode"),
    ];
    fixture.run(&components, &["up"]).unwrap();
    fixture.calls();

    let output = fixture.run(&components, &["up", "--mode", "b"]).unwrap();

    assert_eq!(output, "db: restarted\nweb: restarted\n");
    assert_eq!(
        fixture.calls(),
        ["stop web", "kill web", "stop db", "kill db", "start db", "start web"]
    );
}

#[test]
fn a_rerun_stops_a_running_component_that_is_now_off_and_leaves_the_others() {
    let fixture = Fixture::new();
    let unchanging = |description: Description| description.hook("restart_value", |_, _| Ok(json!(1)));
    let components = [unchanging(fixture.service("web")), fixture.service("db")];
    fixture.run(&components, &["up"]).unwrap();
    let started_with = fixture.argument("start web")["settings"].clone();
    fixture.calls();

    let output = fixture.run(&components, &["up", "--without", "web"]).unwrap();

    assert_eq!(output, "web: stopped\ndb: unchanged\n");
    assert_eq!(fixture.calls(), ["stop web", "kill web"]);
    assert_eq!(
        fixture.argument("stop web"),
        json!({ "settings": started_with, "state": { "start": 1 }, "down": false })
    );
}

#[test]
fn a_component_without_a_restart_value_hook_restarts_on_any_change_of_the_settings() {
    let fixture = Fixture::new();
    let components = [
        Description::named("notes").hook("configure", |_, settings| {
            let mut settings = settings.clone();
            let file = std::path::Path::new(settings["root"].as_str().unwrap()).join("notes");
            settings["notes"] = json!(std::fs::read_to_string(file).unwrap_or_default());
            Ok(settings)
        }),
        fixture.service("web"),
    ];
    fixture.run(&components, &["up"]).unwrap();
    fixture.calls();

    assert_eq!(fixture.run(&components, &["up"]).unwrap(), "web: unchanged\n");
    assert_eq!(fixture.calls(), Vec::<String>::new());

    std::fs::write(fixture.dir.path().join("notes"), "changed").unwrap();
    assert_eq!(fixture.run(&components, &["up"]).unwrap(), "web: restarted\n");
    assert_eq!(fixture.calls(), ["stop web", "kill web", "start web"]);
}

#[test]
fn a_rerun_that_restarts_a_component_does_not_restart_the_components_after_it() {
    let fixture = Fixture::new();
    let components = [
        restarting_on(with_option(fixture.service("db"), "mode"), "mode"),
        fixture.service("web").set("after", json!(["db"])).hook("restart_value", |_, _| Ok(json!("same"))),
    ];
    fixture.run(&components, &["up"]).unwrap();
    fixture.calls();

    let output = fixture.run(&components, &["up", "--mode", "b"]).unwrap();

    assert_eq!(output, "db: restarted\nweb: unchanged\n");
    assert_eq!(fixture.calls(), ["stop db", "kill db", "start db"]);
}

#[test]
fn later_commands_hand_the_saved_state_of_a_component_to_its_hooks() {
    let fixture = Fixture::new();
    let ready = fixture.recorder("ready web".to_string(), false);
    let components = [
        fixture.service("db"),
        fixture.service("web").hook("ready", move |helpers, context| {
            ready(helpers, context)?;
            Ok(json!(true))
        }),
    ];
    fixture.run(&components, &["up"]).unwrap();
    let state = |call: &str| fixture.argument(call)["state"].clone();

    fixture.run(&components, &["status"]).unwrap();
    assert_eq!(state("status db"), json!({ "start": 1 }));
    assert_eq!(state("status web"), json!({ "start": 2 }));

    fixture.arguments.borrow_mut().clear();
    assert_eq!(fixture.run(&components, &["up", "--wait"]).unwrap(), "db: unchanged\nweb: unchanged\n");
    assert_eq!(state("status web"), json!({ "start": 2 }));
    assert_eq!(state("ready web"), json!({ "start": 2 }));

    fixture.run(&components, &["stop"]).unwrap();
    assert_eq!(state("stop db"), json!({ "start": 1 }));
    assert_eq!(state("stop web"), json!({ "start": 2 }));
}

#[test]
fn a_failure_during_planning_changes_nothing() {
    for hook in ["status", "restart_value"] {
        let fixture = Fixture::new();
        let failing = |_: &Helpers, _: &Data| Err(Error::new("the plan failed"));
        let components = [with_option(fixture.service("web"), "mode"), fixture.service("db")];
        let broken = [components[0].clone(), components[1].clone().hook(hook, failing)];

        let error = fixture.run(&broken, &["up"]).unwrap_err().to_string();

        assert_eq!(error, "the plan failed", "{hook}");
        assert_eq!(fixture.calls(), Vec::<String>::new(), "{hook}");
        assert!(!fixture.dir.path().join(".berth").exists(), "{hook}");
        assert!(!fixture.dir.path().join(".git").exists(), "{hook}");

        fixture.run(&components, &["up"]).unwrap();
        fixture.calls();
        let files = ["options.json", "settings.json", "state.json"];
        let before = files.map(|file| fixture.saved(file).unwrap());

        let error = fixture.run(&broken, &["up", "--mode", "b"]).unwrap_err();

        assert_eq!(error.to_string(), "the plan failed", "{hook}");
        assert_eq!(fixture.calls(), Vec::<String>::new(), "{hook}");
        assert_eq!(files.map(|file| fixture.saved(file).unwrap()), before, "{hook}");
    }
}

/// A configure hook that records `configure NAME`, and adds `name` to the
/// settings.
fn configuring(fixture: &Fixture, description: Description, name: &'static str) -> Description {
    let record = fixture.recorder(format!("configure {name}"), true);
    description.hook("configure", move |helpers, settings| {
        record(helpers, settings)?;
        let mut settings = settings.clone();
        settings[name] = json!("configured");
        Ok(settings)
    })
}

#[test]
fn restart_configures_with_the_saved_options_then_stops_and_starts_the_one_component() {
    let fixture = Fixture::new();
    let components = [
        configuring(&fixture, with_option(fixture.service("db"), "mode"), "db"),
        configuring(&fixture, fixture.service("web"), "web").set("after", json!(["db"])),
        fixture.service("mail").set("on_by_default", json!(false)),
    ];
    fixture.run(&components, &["up", "--mode", "b", "--with", "mail"]).unwrap();
    let options = json!({ "with": [{ "name": "mail" }], "without": [], "mode": "b" });
    assert_eq!(fixture.argument("configure db")["options"], options);
    fixture.arguments.borrow_mut().clear();
    fixture.calls();

    let output = fixture.run(&components, &["restart", "db"]).unwrap();

    assert_eq!(output, "db: restarted\n");
    assert_eq!(
        fixture.calls(),
        ["configure db", "configure web", "stop db", "kill db", "start db"]
    );
    assert_eq!(fixture.argument("configure db")["options"], options);
    let settings = fixture.argument("start db")["settings"].clone();
    assert_eq!(settings["options"], options);
    assert_eq!(settings["web"], "configured");
    assert_eq!(
        fixture.argument("stop db"),
        json!({ "settings": settings, "state": { "start": 1 }, "down": false })
    );

    fixture.run(&components, &["status"]).unwrap();
    assert_eq!(fixture.argument("status db")["state"], json!({ "start": 4 }));
    assert_eq!(fixture.argument("status web")["state"], json!({ "start": 2 }));
}

#[test]
fn restart_refuses_a_component_that_it_cannot_restart() {
    let fixture = Fixture::new();
    let edition_is_ee =
        |_: &Helpers, options: &Data| Ok(json!(options["edition"] == "ee"));
    let components = [
        configuring(&fixture, Description::named("setup"), "setup"),
        fixture.service("web"),
        fixture.service("mail").set("on_by_default", json!(false)),
        fixture.service("search"),
        with_option(fixture.service("audit"), "edition")
            .hook("on", edition_is_ee)
            .set("off_message", json!("audit needs the enterprise edition: run berth up --edition ee")),
        fixture.service("sso").hook("on", edition_is_ee),
    ];
    fixture.run(&components, &["up", "--without", "search"]).unwrap();
    let files = ["options.json", "settings.json", "state.json"];
    let before = files.map(|file| fixture.saved(file).unwrap());
    fixture.calls();

    let cases = [
        ("setup", "restart setup: the component setup only configures, so there is nothing to restart"),
        ("mail", "restart mail: the component mail is off: turn it on with berth up --with mail"),
        ("search", "restart search: the component search is off: turn it on with berth up --with search"),
        ("audit", "audit needs the enterprise edition: run berth up --edition ee"),
        ("sso", "restart sso: the component sso is off: its \"on\" hook turned it off for the saved options"),
        (
            "cache",
            "restart cache: no component has that name (the components are: setup, web, mail, search, audit, sso)",
        ),
    ];
    for (name, message) in cases {
        let error = fixture.run(&components, &["restart", name]).unwrap_err().to_string();

        assert_eq!(error, message);
        assert_eq!(fixture.calls(), Vec::<String>::new(), "{name}");
        assert_eq!(files.map(|file| fixture.saved(file).unwrap()), before, "{name}");
    }
}

#[test]
fn restart_without_a_name_is_a_usage_error() {
    let fixture = Fixture::new();

    let error = fixture.run(&[fixture.service("web")], &["restart"]).unwrap_err().to_string();

    assert_eq!(error, "restart: name the component to restart (see berth --help)");
    assert_eq!(fixture.calls(), Vec::<String>::new());
}

#[test]
fn help_lists_restart() {
    let fixture = Fixture::new();

    let help = fixture.run(&[], &["--help"]).unwrap();

    assert!(help.contains("  restart NAME\n"), "{help}");
}

#[test]
fn a_component_without_a_restart_value_hook_restarts_on_its_own_version_and_not_on_other_names() {
    let fixture = Fixture::new();
    let opt_in = |name: &str| fixture.service(name).set("on_by_default", json!(false));
    let components = [fixture.service("web"), opt_in("postgres"), opt_in("mail")];
    fixture.run(&components, &["up", "--with", "postgres:17"]).unwrap();
    fixture.calls();

    let output = fixture.run(&components, &["up", "--with", "mail"]).unwrap();
    assert_eq!(output, "from the last up: --with postgres:17\nweb: unchanged\npostgres: unchanged\nmail: started\n");
    assert_eq!(fixture.calls(), ["start mail"]);

    let output = fixture.run(&components, &["up", "--with", "postgres:18"]).unwrap();
    assert_eq!(output, "from the last up: --with mail\nweb: unchanged\npostgres: restarted\nmail: unchanged\n");
    assert_eq!(fixture.calls(), ["stop postgres", "kill postgres", "start postgres"]);
}

/// A configure-only component that sets the secret `TOKEN` to the text of
/// the file `token` in the worktree.
fn vault() -> Description {
    Description::named("vault").hook("configure", |_, settings| {
        let mut settings = settings.clone();
        let file = std::path::Path::new(settings["root"].as_str().unwrap()).join("token");
        settings["secret_env"]["TOKEN"] = json!(std::fs::read_to_string(file).unwrap());
        Ok(settings)
    })
}

#[test]
fn a_restart_value_covers_a_secret_by_its_fingerprint_and_changes_when_the_secret_does() {
    let fixture = Fixture::new();
    let token = fixture.dir.path().join("token");
    std::fs::write(&token, "s3cr3t-first-4b1d").unwrap();
    let record = fixture.recorder("restart_value web".to_string(), false);
    let components = [
        vault(),
        fixture.service("web").hook("restart_value", move |helpers, settings| {
            record(helpers, settings)?;
            Ok(settings["secret_env"].clone())
        }),
        fixture.service("db"),
    ];
    fixture.run(&components, &["up"]).unwrap();
    fixture.calls();

    let received = fixture.argument("restart_value web");
    assert!(!received.to_string().contains("s3cr3t-first-4b1d"), "{received}");
    let state: Data = serde_json::from_str(&fixture.saved("state.json").unwrap()).unwrap();
    for name in ["web", "db"] {
        let value = state["components"][name]["restart_value"].to_string();
        assert!(value.contains("sha256:") && !value.contains("[secret TOKEN]"), "{name}: {value}");
    }
    assert_eq!(fixture.run(&components, &["up"]).unwrap(), "web: unchanged\ndb: unchanged\n");

    std::fs::write(&token, "s3cr3t-second-9e2a").unwrap();
    assert_eq!(fixture.run(&components, &["up"]).unwrap(), "web: restarted\ndb: restarted\n");
}

#[test]
fn restart_rewrites_the_environment_file_and_saves_no_secret_elsewhere() {
    let fixture = Fixture::new();
    let token = fixture.dir.path().join("token");
    std::fs::write(&token, "s3cr3t-first-4b1d").unwrap();
    let leaky = Description::named("leaky").hook("start", |_, context| {
        Ok(json!({ "token": context["settings"]["secret_env"]["TOKEN"] }))
    });
    let components = [vault(), leaky];
    fixture.run(&components, &["up"]).unwrap();
    std::fs::write(&token, "s3cr3t-second-9e2a").unwrap();

    fixture.run(&components, &["restart", "leaky"]).unwrap();

    assert_eq!(fixture.saved("env").unwrap(), "export TOKEN='s3cr3t-second-9e2a'\n");
    for file in ["options.json", "settings.json", "state.json"] {
        let text = fixture.saved(file).unwrap();
        assert!(!text.contains("s3cr3t"), "{file}: {text}");
    }
    assert!(fixture.saved("state.json").unwrap().contains("[secret TOKEN]"));
    assert!(fixture.saved("settings.json").unwrap().contains("[secret TOKEN]"));
}
