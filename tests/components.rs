//! The component contract, through the engine's entry point, with fake
//! components whose hooks record their calls. No test here starts a process.

use std::cell::RefCell;
use std::collections::BTreeMap;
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

/// A temporary worktree and a record of the calls made during its commands.
struct Fixture {
    dir: tempfile::TempDir,
    calls: Calls,
    /// The argument of the latest call of each recording hook, by the text
    /// that the hook records.
    arguments: Rc<RefCell<BTreeMap<String, Data>>>,
}

impl Fixture {
    fn new() -> Fixture {
        Fixture {
            dir: tempfile::tempdir().unwrap(),
            calls: Calls::default(),
            arguments: Default::default(),
        }
    }

    fn root(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap()
    }

    /// A hook that records `call` and its argument, and returns nothing.
    fn recorder(&self, call: String) -> impl Fn(&Helpers, &Data) -> Result<Data, Error> + 'static {
        let (calls, arguments) = (self.calls.clone(), self.arguments.clone());
        move |_, argument| {
            calls.borrow_mut().push(call.clone());
            arguments.borrow_mut().insert(call.clone(), argument.clone());
            Ok(Data::Null)
        }
    }

    /// A configure hook that records `configure NAME` and its argument, and
    /// returns the settings with `name` added to the list `trail`.
    fn configure(&self, name: &str) -> impl Fn(&Helpers, &Data) -> Result<Data, Error> + 'static {
        let record = self.recorder(format!("configure {name}"));
        let name = name.to_string();
        move |helpers, settings| {
            record(helpers, settings)?;
            let mut settings = settings.clone();
            let mut trail = settings.get("trail").cloned().unwrap_or(json!([]));
            trail.as_array_mut().unwrap().push(json!(name));
            settings["trail"] = trail;
            Ok(settings)
        }
    }

    /// The argument of the latest call that recorded `call`.
    fn argument(&self, call: &str) -> Data {
        self.arguments.borrow().get(call).unwrap_or_else(|| panic!("no call {call:?}")).clone()
    }

    /// The settings that the engine makes before the first configure hook,
    /// apart from the options.
    fn settings(&self, options: Data) -> Data {
        json!({
            "root": self.root(),
            "instance_dir": self.root().join(".berth"),
            "identity": berth::identity_for_root(&self.root()),
            "options": options,
        })
    }

    /// A component whose start and stop hooks record `start NAME` and
    /// `stop NAME`.
    fn fake(&self, name: &str) -> Description {
        Description::named(name)
            .hook("start", self.recorder(format!("start {name}")))
            .hook("stop", self.recorder(format!("stop {name}")))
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

#[test]
fn up_calls_the_start_hook_of_a_component() {
    let fixture = Fixture::new();
    let components = [fixture.fake("web")];

    let output = fixture.run(&components, &["up"]).unwrap();

    assert_eq!(output, "web: started\n");
    assert_eq!(fixture.calls(), ["start web"]);
}

#[test]
fn a_description_with_only_a_name_is_valid() {
    let fixture = Fixture::new();
    let components = [Description::named("tweak")];

    assert_eq!(fixture.run(&components, &["up"]).unwrap(), "");
    fixture.run(&components, &["stop"]).unwrap();
}

#[test]
fn a_description_with_an_unknown_field_is_an_error_that_names_the_component_and_the_field() {
    let fixture = Fixture::new();
    let components = [fixture.fake("web").set("colour", json!("red"))];

    for command in ["up", "status", "stop"] {
        let error = fixture.run(&components, &[command]).unwrap_err().to_string();
        assert!(error.contains("component web") && error.contains("\"colour\""), "{error}");
    }
    assert_eq!(fixture.calls(), Vec::<String>::new());
}

#[test]
fn a_field_of_the_wrong_kind_is_an_error_that_names_the_component_and_the_field() {
    let fixture = Fixture::new();
    let hook = berth::Hook::new(|_, _| Ok(Data::Null));
    let cases: Vec<(&str, berth::Field, &str)> = vec![
        ("after", json!("db").into(), "a list of names"),
        ("before", json!(["db", 3]).into(), "a list of names"),
        ("on_by_default", json!("no").into(), "true or false"),
        ("off_message", json!(7).into(), "text"),
        ("ports", json!({"web": 3000}).into(), "a list of labels"),
        ("start", json!("sleep 30").into(), "a function"),
        ("configure", json!(null).into(), "a function"),
        ("on", json!(true).into(), "a function"),
        ("after", hook.clone().into(), "a list of names"),
        ("on_by_default", hook.into(), "true or false"),
    ];
    for (field, value, kind) in cases {
        let components = [fixture.fake("web").set(field, value)];
        let error = fixture.run(&components, &["up"]).unwrap_err().to_string();
        assert!(
            error.contains("component web") && error.contains(&format!("\"{field}\"")) && error.contains(kind),
            "{field}: {error}"
        );
    }
    assert_eq!(fixture.calls(), Vec::<String>::new());
}

#[test]
fn a_description_must_have_a_name_that_no_other_component_has() {
    let fixture = Fixture::new();

    let error = fixture.run(&[Description::new()], &["up"]).unwrap_err().to_string();
    assert!(error.contains("\"name\""), "{error}");
    let error = fixture.run(&[Description::new().set("name", json!(3))], &["up"]).unwrap_err();
    assert!(error.to_string().contains("\"name\""), "{error}");
    let error = fixture.run(&[Description::named("")], &["up"]).unwrap_err().to_string();
    assert!(error.contains("\"name\""), "{error}");

    let components = [fixture.fake("web"), fixture.fake("web")];
    let error = fixture.run(&components, &["up"]).unwrap_err().to_string();
    assert!(error.contains("web") && error.contains("two components"), "{error}");
    assert_eq!(fixture.calls(), Vec::<String>::new());
}

#[test]
fn after_and_before_order_the_starts_and_stops_run_in_the_reverse_order() {
    let fixture = Fixture::new();
    // Without the two fields, the order would be the order of the list.
    let components = [
        fixture.fake("web").set("after", json!(["db"])),
        fixture.fake("proxy"),
        fixture.fake("db"),
        fixture.fake("secrets").set("before", json!(["proxy", "db"])),
    ];

    let output = fixture.run(&components, &["up"]).unwrap();

    assert_eq!(output, "secrets: started\nproxy: started\ndb: started\nweb: started\n");
    assert_eq!(fixture.calls(), ["start secrets", "start proxy", "start db", "start web"]);

    fixture.run(&components, &["stop"]).unwrap();

    assert_eq!(
        fixture.calls(),
        ["stop web", "stop db", "stop proxy", "stop secrets", "kill every process"]
    );
}

#[test]
fn a_cycle_is_an_error_for_up_and_does_not_keep_stop_from_stopping() {
    let fixture = Fixture::new();
    let components = [
        fixture.fake("web").set("after", json!(["db"])),
        fixture.fake("other"),
        fixture.fake("db").set("after", json!(["cache"])),
        fixture.fake("cache").set("before", json!(["web"])).set("after", json!(["web"])),
    ];

    let error = fixture.run(&components, &["up"]).unwrap_err().to_string();

    assert!(error.contains("cycle") && error.contains("web, db, cache"), "{error}");
    assert!(!error.contains("other"), "{error}");
    assert_eq!(fixture.calls(), Vec::<String>::new());
    assert!(!fixture.root().join(".berth").exists());

    fixture.run(&components, &["stop"]).unwrap();
    let mut calls = fixture.calls();
    assert_eq!(calls.pop().unwrap(), "kill every process");
    calls.sort();
    assert_eq!(calls, ["stop cache", "stop db", "stop other", "stop web"]);
}

#[test]
fn a_name_in_after_or_before_that_no_component_has_is_an_error() {
    let fixture = Fixture::new();
    for field in ["after", "before"] {
        let components = [fixture.fake("db"), fixture.fake("web").set(field, json!(["db", "datbase"]))];

        let error = fixture.run(&components, &["up"]).unwrap_err().to_string();

        assert!(
            error.contains("component web") && error.contains(field) && error.contains("\"datbase\""),
            "{error}"
        );
        assert!(error.contains("db, web"), "the valid names are missing: {error}");
    }
    assert_eq!(fixture.calls(), Vec::<String>::new());
}

#[test]
fn configure_hooks_run_in_order_before_any_start_and_each_returns_the_settings_changed() {
    let fixture = Fixture::new();
    let components = [
        fixture.fake("web").set("after", json!(["tweak"])).hook("configure", fixture.configure("web")),
        Description::named("tweak").hook("configure", fixture.configure("tweak")),
    ];

    fixture.run(&components, &["up"]).unwrap();

    assert_eq!(fixture.calls(), ["configure tweak", "configure web", "start web"]);
    let mut settings = fixture.settings(json!({"with": [], "without": []}));
    // What up adds before the first configure hook.
    settings["env"] = json!({});
    settings["secret_env"] = json!({});
    settings["env_remove"] = json!({"names": [], "prefixes": []});
    settings["containment"] = json!({"implementation": "best-effort"});
    settings["values"] = json!({});
    assert_eq!(fixture.argument("configure tweak"), settings);
    settings["trail"] = json!(["tweak"]);
    assert_eq!(fixture.argument("configure web"), settings);
    // A field that the components added reaches the start hook.
    settings["trail"] = json!(["tweak", "web"]);
    assert_eq!(fixture.argument("start web"), json!({"settings": settings, "state": null}));
}

#[test]
fn stop_and_status_run_no_configure_hook() {
    let fixture = Fixture::new();
    let components = [fixture
        .fake("web")
        .hook("configure", fixture.configure("web"))
        .hook("status", |_, _| Ok(json!({"state": "stopped"})))];

    fixture.run(&components, &["status"]).unwrap();
    fixture.run(&components, &["stop"]).unwrap();

    assert_eq!(fixture.calls(), ["stop web", "kill every process"]);
    assert_eq!(
        fixture.argument("stop web"),
        json!({"settings": fixture.settings(json!({})), "state": null, "down": false})
    );
}

#[test]
fn a_configure_hook_that_does_not_return_settings_is_an_error_and_nothing_starts() {
    let fixture = Fixture::new();
    let components = [fixture.fake("web").hook("configure", |_, _| Ok(Data::Null))];

    let error = fixture.run(&components, &["up"]).unwrap_err().to_string();

    assert!(error.contains("component web") && error.contains("configure"), "{error}");
    assert_eq!(fixture.calls(), Vec::<String>::new());
    assert!(!fixture.root().join(".berth").exists());
}

#[test]
fn a_component_that_is_off_by_default_is_turned_on_with_the_with_option() {
    let fixture = Fixture::new();
    let components = [
        fixture.fake("web"),
        fixture
            .fake("mail")
            .set("on_by_default", json!(false))
            .hook("configure", fixture.configure("mail")),
    ];

    assert_eq!(fixture.run(&components, &["up"]).unwrap(), "web: started\n");
    assert_eq!(fixture.calls(), ["start web"]);

    let output = fixture.run(&components, &["up", "--with", "mail"]).unwrap();
    assert_eq!(output, "web: started\nmail: started\n");
    assert_eq!(fixture.calls(), ["configure mail", "start web", "start mail"]);
    assert_eq!(
        fixture.argument("configure mail")["options"],
        json!({"with": [{"name": "mail"}], "without": []})
    );

    fixture.run(&components, &["up", "--with=mail:1.2"]).unwrap();
    assert_eq!(fixture.calls(), ["configure mail", "start web", "start mail"]);
    assert_eq!(
        fixture.argument("configure mail")["options"],
        json!({"with": [{"name": "mail", "version": "1.2"}], "without": []})
    );
}

/// An `on` predicate that is true when `--with NAME` is among the options.
fn on_with(name: &'static str) -> impl Fn(&Helpers, &Data) -> Result<Data, Error> + 'static {
    move |_, options| {
        let with = options["with"].as_array().unwrap();
        Ok(json!(with.iter().any(|entry| entry["name"] == name)))
    }
}

#[test]
fn an_on_predicate_decides_from_the_options_in_place_of_the_default_and_the_with_option() {
    let fixture = Fixture::new();
    let components = [
        // On by default, and its predicate says off.
        fixture.fake("db").hook("on", on_with("postgres")),
        // Off by default, and its predicate says on.
        fixture.fake("cache").set("on_by_default", json!(false)).hook("on", |_, _| Ok(json!(true))),
        // Named by --with, and its predicate says off.
        fixture.fake("mail").hook("on", |_, _| Ok(json!(false))),
        Description::named("postgres").set("on_by_default", json!(false)),
    ];

    fixture.run(&components, &["up", "--with", "mail"]).unwrap();
    assert_eq!(fixture.calls(), ["start cache"]);

    fixture.run(&components, &["up", "--with", "postgres:17"]).unwrap();
    assert_eq!(fixture.calls(), ["start db", "start cache"]);
}

#[test]
fn an_on_predicate_that_does_not_return_true_or_false_is_an_error() {
    let fixture = Fixture::new();
    let components = [fixture.fake("db").hook("on", |_, _| Ok(json!("yes")))];

    let error = fixture.run(&components, &["up"]).unwrap_err().to_string();

    assert!(error.contains("component db") && error.contains("\"on\""), "{error}");
    assert_eq!(fixture.calls(), Vec::<String>::new());
}

#[test]
fn the_without_option_turns_any_component_off() {
    let fixture = Fixture::new();
    let components = [
        fixture.fake("web").hook("configure", fixture.configure("web")),
        fixture.fake("db").hook("on", |_, _| Ok(json!(true))),
        fixture.fake("mail").set("on_by_default", json!(false)),
    ];

    let output = fixture.run(&components, &["up", "--without", "db", "--without=web"]).unwrap();
    assert_eq!(output, "");
    assert_eq!(fixture.calls(), Vec::<String>::new());

    // Of two options that name one component, the later one holds.
    fixture.run(&components, &["up", "--with", "mail", "--without", "mail", "--without", "web", "--with", "web"]).unwrap();
    assert_eq!(fixture.calls(), ["configure web", "start web"]);
    assert_eq!(
        fixture.argument("configure web")["options"],
        json!({"with": [{"name": "web"}], "without": ["db", "mail"]})
    );
}

#[test]
fn a_with_or_without_name_that_matches_no_component_is_an_error_that_lists_the_valid_names() {
    let fixture = Fixture::new();
    let components = [fixture.fake("web"), fixture.fake("mail").set("on_by_default", json!(false))];

    for args in [["up", "--with", "male"], ["up", "--with", "male:3"], ["up", "--without", "male"]] {
        let error = fixture.run(&components, &args).unwrap_err().to_string();
        assert!(error.contains(args[1]) && error.contains("\"male\""), "{error}");
        assert!(error.contains("web, mail"), "the valid names are missing: {error}");
        assert!(!error.contains('\n'), "{error}");
    }
    assert_eq!(fixture.calls(), Vec::<String>::new());
    assert!(!fixture.root().join(".berth").exists());
}

#[test]
fn with_and_without_are_options_of_up_only() {
    let fixture = Fixture::new();
    let components = [fixture.fake("web")];
    for args in [["stop", "--without", "web"], ["status", "--with", "web"], ["--with", "web", "up"]] {
        let error = fixture.run(&components, &args).unwrap_err().to_string();
        assert!(error.contains("--with"), "{error}");
    }
    assert_eq!(fixture.calls(), Vec::<String>::new());
}

#[test]
fn a_name_in_after_or_before_whose_component_is_off_for_the_run_is_ignored() {
    let fixture = Fixture::new();
    // With all three on, the fields form a cycle.
    let components = [
        fixture.fake("web").set("after", json!(["db"])),
        fixture.fake("db").set("after", json!(["proxy"])),
        fixture.fake("proxy").set("after", json!(["web"])).set("on_by_default", json!(false)),
    ];

    fixture.run(&components, &["up"]).unwrap();
    assert_eq!(fixture.calls(), ["start db", "start web"]);

    let error = fixture.run(&components, &["up", "--with", "proxy"]).unwrap_err().to_string();
    assert!(error.contains("cycle"), "{error}");
}

#[test]
fn stop_calls_the_stop_hook_of_every_component_then_kills_every_remaining_process() {
    let fixture = Fixture::new();
    let components = [
        fixture.fake("web"),
        // Off, and so never started.
        fixture.fake("mail").set("on_by_default", json!(false)),
        fixture.fake("db").hook("on", |_, _| Ok(json!(false))),
        Description::named("tweak"),
    ];
    fixture.run(&components, &["up"]).unwrap();
    assert_eq!(fixture.calls(), ["start web"]);

    fixture.run(&components, &["stop"]).unwrap();
    assert_eq!(fixture.calls(), ["stop db", "stop mail", "stop web", "kill every process"]);

    // Already stopped.
    fixture.run(&components, &["stop"]).unwrap();
    assert_eq!(fixture.calls(), ["stop db", "stop mail", "stop web", "kill every process"]);
}

#[test]
fn status_lists_the_components_that_do_more_than_configure_with_what_their_status_hooks_say() {
    let fixture = Fixture::new();
    let components = [
        Description::named("tweak").hook("configure", fixture.configure("tweak")),
        Description::named("bare"),
        Description::named("route").hook("status", |_, _| Ok(json!({"state": "running", "url": "x"}))),
        Description::named("file").hook("stop", fixture.recorder("stop file".to_string())),
        fixture.fake("web").hook("status", |_, _| Ok(json!({"state": "stopped"}))),
        fixture.fake("mail").set("on_by_default", json!(false)),
    ];

    let output = fixture.run(&components, &["status"]).unwrap();

    let listed: Vec<&str> =
        output.lines().skip(3).filter(|line| !line.starts_with(' ') && *line != "processes: none").collect();
    assert_eq!(listed, ["route: running, ready", "file: stopped", "web: stopped"]);
    assert_eq!(fixture.calls(), Vec::<String>::new());
}

#[test]
fn a_status_hook_that_returns_no_state_is_an_error_that_names_the_component() {
    let fixture = Fixture::new();
    let components = [fixture.fake("web").hook("status", |_, _| Ok(json!({"state": "up"})))];

    let error = fixture.run(&components, &["status"]).unwrap_err().to_string();

    assert!(error.contains("component web") && error.contains("status"), "{error}");
}

#[test]
fn up_asks_the_status_hook_whether_a_component_is_running() {
    let fixture = Fixture::new();
    let status = fixture.recorder("status web".to_string());
    let components = [
        fixture.fake("web").hook("configure", fixture.configure("web")).hook("status", move |helpers, context| {
            status(helpers, context)?;
            Ok(json!({"state": "running"}))
        }),
        fixture.fake("db"),
    ];
    fixture.run(&components, &["up"]).unwrap();
    fixture.calls();

    let output = fixture.run(&components, &["up"]).unwrap();

    assert_eq!(output, "web: unchanged\ndb: started\n");
    assert_eq!(fixture.calls(), ["configure web", "status web", "start db"]);
    let mut settings = fixture.settings(json!({"with": [], "without": []}));
    // What up adds before the first configure hook.
    settings["env"] = json!({});
    settings["secret_env"] = json!({});
    settings["env_remove"] = json!({"names": [], "prefixes": []});
    settings["containment"] = json!({"implementation": "best-effort"});
    settings["values"] = json!({});
    settings["trail"] = json!(["web"]);
    assert_eq!(fixture.argument("status web"), json!({"settings": settings, "state": null}));
}

#[test]
fn an_error_that_a_hook_raises_is_shown_as_its_message() {
    let fixture = Fixture::new();
    for hook in ["on", "configure", "start", "status"] {
        let message = format!("the {hook} hook of web says no");
        let raised = message.clone();
        let components = [
            fixture.fake("web").hook(hook, move |_, _| Err(Error::new(raised.clone()))),
            fixture.fake("db").set("after", json!(["web"])),
        ];

        let error = fixture.run(&components, &["up"]).unwrap_err().to_string();

        assert_eq!(error, message);
        assert_eq!(fixture.calls(), Vec::<String>::new(), "{hook}");
    }
}

#[test]
fn stop_goes_on_after_a_stop_hook_fails_and_then_reports_the_failure() {
    let fixture = Fixture::new();
    let components = [
        fixture.fake("web"),
        fixture.fake("db").hook("stop", |_, _| Err(Error::new("the container runtime is not running"))),
        fixture.fake("mail"),
    ];

    let error = fixture.run(&components, &["stop"]).unwrap_err().to_string();

    assert_eq!(error, "the container runtime is not running");
    assert_eq!(fixture.calls(), ["stop mail", "stop web", "kill every process"]);
}
