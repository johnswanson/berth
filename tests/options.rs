//! Saved options, the options that components add, and `--help`, through
//! the engine's entry point, with fake components whose hooks record their
//! calls. No test here starts a process.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use berth::containment::{Containment, Member, MemoryCoverage, Start};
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

/// A temporary worktree and a record of the calls made during its commands.
struct Fixture {
    dir: tempfile::TempDir,
    calls: Rc<RefCell<Vec<String>>>,
    /// The options that the latest `on` predicate or configure hook received.
    options: Rc<RefCell<Data>>,
}

impl Fixture {
    fn new() -> Fixture {
        Fixture {
            dir: tempfile::tempdir().unwrap(),
            calls: Default::default(),
            options: Default::default(),
        }
    }

    fn root(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap()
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
    /// options of the run.
    fn reader(&self, name: &str) -> Description {
        let options = self.options.clone();
        Description::named(name).hook("configure", move |_, settings| {
            *options.borrow_mut() = settings["options"].clone();
            Ok(settings.clone())
        })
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
            containment: &NoProcesses,
            out: &mut out,
            machine: berth::Machine::default(),
        })?;
        Ok(String::from_utf8(out).unwrap())
    }

    /// The calls made since the last call of this function.
    fn calls(&self) -> Vec<String> {
        self.calls.take()
    }

    /// The options that the latest run handed to the reader component.
    fn options(&self) -> Data {
        self.options.borrow().clone()
    }

    /// The saved options of the instance, as the file holds them.
    fn saved(&self) -> Data {
        let text = std::fs::read_to_string(self.root().join(".berth/options.json")).unwrap();
        serde_json::from_str(&text).unwrap()
    }
}

fn opt_in(description: Description) -> Description {
    description.set("on_by_default", json!(false))
}

#[test]
fn a_plain_up_turns_on_the_components_that_an_earlier_up_named_with_with() {
    let fixture = Fixture::new();
    let components = [fixture.fake("web"), opt_in(fixture.fake("mail"))];

    fixture.run(&components, &["up", "--with", "mail"]).unwrap();
    assert_eq!(fixture.calls(), ["start web", "start mail"]);

    fixture.run(&components, &["up"]).unwrap();
    assert_eq!(fixture.calls(), ["start web", "start mail"]);
}

#[test]
fn a_later_with_adds_an_entry_or_replaces_the_entry_for_its_name() {
    let fixture = Fixture::new();
    let components =
        [fixture.reader("reader"), opt_in(fixture.fake("mail")), opt_in(fixture.fake("db"))];

    fixture.run(&components, &["up", "--with", "mail:1"]).unwrap();
    fixture.run(&components, &["up", "--with", "db"]).unwrap();
    assert_eq!(fixture.calls(), ["start mail", "start mail", "start db"]);
    assert_eq!(
        fixture.options(),
        json!({"with": [{"name": "mail", "version": "1"}, {"name": "db"}], "without": []})
    );

    fixture.run(&components, &["up", "--with", "mail:2"]).unwrap();
    fixture.run(&components, &["up"]).unwrap();
    assert_eq!(
        fixture.options(),
        json!({"with": [{"name": "db"}, {"name": "mail", "version": "2"}], "without": []})
    );
}

#[test]
fn a_saved_without_keeps_a_component_off_until_a_with_names_it() {
    let fixture = Fixture::new();
    let components = [
        fixture.fake("web"),
        // On whatever the options are, unless --without names it.
        fixture.fake("db").hook("on", |_, _| Ok(json!(true))),
        opt_in(fixture.fake("mail")),
    ];

    fixture.run(&components, &["up", "--with", "mail", "--without", "web", "--without", "db"]).unwrap();
    fixture.run(&components, &["up"]).unwrap();
    assert_eq!(fixture.calls(), ["start mail", "start mail"]);
    assert_eq!(fixture.saved(), json!({"with": [{"name": "mail"}], "without": ["web", "db"]}));

    // --without takes the name off the --with list.
    fixture.run(&components, &["up", "--without", "mail"]).unwrap();
    assert_eq!(fixture.calls(), Vec::<String>::new());
    assert_eq!(fixture.saved(), json!({"with": [], "without": ["web", "db", "mail"]}));

    // --with takes the name off the --without list.
    fixture.run(&components, &["up", "--with", "web", "--with", "db"]).unwrap();
    fixture.run(&components, &["up"]).unwrap();
    assert_eq!(fixture.calls(), ["start web", "start db", "start web", "start db"]);
    assert_eq!(
        fixture.saved(),
        json!({"with": [{"name": "web"}, {"name": "db"}], "without": ["mail"]})
    );
}

#[test]
fn a_name_on_the_with_list_does_not_turn_on_a_component_whose_on_predicate_says_off() {
    let fixture = Fixture::new();
    let components = [fixture.fake("db").hook("on", |_, _| Ok(json!(false)))];

    fixture.run(&components, &["up", "--with", "db"]).unwrap();
    fixture.run(&components, &["up"]).unwrap();

    assert_eq!(fixture.calls(), Vec::<String>::new());
}

#[test]
fn up_prints_each_option_that_it_took_from_the_last_run() {
    let fixture = Fixture::new();
    let components = [fixture.fake("web"), opt_in(fixture.fake("mail")), opt_in(fixture.fake("db"))];

    // Options from the command line are not reported.
    let output = fixture.run(&components, &["up", "--with", "mail:1", "--with", "db", "--without", "web"]).unwrap();
    assert_eq!(output, "mail: started\ndb: started\n");

    let output = fixture.run(&components, &["up"]).unwrap();
    assert_eq!(
        output,
        "from the last up: --with mail:1\n\
         from the last up: --with db\n\
         from the last up: --without web\n\
         mail: started\ndb: started\n"
    );

    // An option that the command line replaces is not taken from the last run.
    let output = fixture.run(&components, &["up", "--with", "mail:2", "--with", "web"]).unwrap();
    assert_eq!(output, "from the last up: --with db\nweb: started\nmail: started\ndb: started\n");
}

/// A reader component that adds the options `--edition KIND`, whose default
/// is `oss`, and `--token KIND`, which has no default.
fn with_options(reader: Description) -> Description {
    reader.set(
        "options",
        json!([
            {"name": "edition", "value": "KIND", "default": "oss", "help": "The edition to run"},
            {"name": "token"},
        ]),
    )
}

#[test]
fn a_component_adds_options_to_the_command_line_of_up() {
    let fixture = Fixture::new();
    let components = [with_options(fixture.reader("backend"))];

    fixture.run(&components, &["up", "--edition", "ee", "--token=pro"]).unwrap();

    assert_eq!(
        fixture.options(),
        json!({"with": [], "without": [], "edition": "ee", "token": "pro"})
    );
}

#[test]
fn an_option_that_is_not_given_has_its_declared_default_or_is_absent() {
    let fixture = Fixture::new();
    let components = [with_options(fixture.reader("backend"))];

    fixture.run(&components, &["up"]).unwrap();

    assert_eq!(fixture.options(), json!({"with": [], "without": [], "edition": "oss"}));
}

#[test]
fn an_option_resolves_as_the_command_line_over_the_saved_value_over_the_declared_default() {
    let fixture = Fixture::new();
    let components = [with_options(fixture.reader("backend"))];

    // Nothing is given or saved: the declared default.
    let output = fixture.run(&components, &["up"]).unwrap();
    assert_eq!(fixture.options()["edition"], "oss");
    assert_eq!(output, "");

    // The command line, over the declared default.
    fixture.run(&components, &["up", "--edition", "ee"]).unwrap();
    assert_eq!(fixture.options()["edition"], "ee");

    // The saved value, over the declared default.
    let output = fixture.run(&components, &["up", "--token", "pro"]).unwrap();
    assert_eq!(fixture.options()["edition"], "ee");
    assert_eq!(output, "from the last up: --edition ee\n");

    // The command line, over the saved value.
    let output = fixture.run(&components, &["up", "--edition", "oss-next"]).unwrap();
    assert_eq!(fixture.options()["edition"], "oss-next");
    assert_eq!(output, "from the last up: --token pro\n");

    let output = fixture.run(&components, &["up"]).unwrap();
    assert_eq!(
        fixture.options(),
        json!({"with": [], "without": [], "edition": "oss-next", "token": "pro"})
    );
    assert_eq!(output, "from the last up: --edition oss-next\nfrom the last up: --token pro\n");
}

#[test]
fn the_saved_options_hold_what_was_given_and_not_the_declared_defaults() {
    let fixture = Fixture::new();
    let components = [with_options(fixture.reader("backend")), opt_in(fixture.fake("mail"))];

    fixture.run(&components, &["up"]).unwrap();
    assert_eq!(fixture.saved(), json!({"with": [], "without": []}));

    fixture.run(&components, &["up", "--token", "pro", "--with", "mail:2"]).unwrap();
    assert_eq!(
        fixture.saved(),
        json!({"with": [{"name": "mail", "version": "2"}], "without": [], "token": "pro"})
    );
}

/// A component that adds the option `--edition KIND` with `edition`, the
/// rest of its specification. Its `on` hook, its configure hook, and its
/// start hook each record a call.
fn with_choices(fixture: &Fixture, edition: Data) -> Description {
    let mut spec = json!({"name": "edition", "value": "KIND", "help": "The edition to run"});
    spec.as_object_mut().unwrap().extend(edition.as_object().unwrap().clone());
    let (on, configure) = (fixture.calls.clone(), fixture.calls.clone());
    fixture
        .fake("backend")
        .set("options", json!([spec]))
        .hook("on", move |_, _| {
            on.borrow_mut().push("on backend".to_string());
            Ok(json!(true))
        })
        .hook("configure", move |_, settings| {
            configure.borrow_mut().push("configure backend".to_string());
            Ok(settings.clone())
        })
}

#[test]
fn a_value_of_the_command_line_that_is_not_among_the_choices_fails_before_any_hook_runs() {
    let fixture = Fixture::new();
    let components = [with_choices(&fixture, json!({"choices": ["oss", "ee"]}))];

    let error = fixture.run(&components, &["up", "--edition", "foo"]).unwrap_err();

    assert_eq!(error.to_string(), "--edition foo: the value must be oss or ee");
    assert_eq!(fixture.calls(), Vec::<String>::new());
    assert!(!fixture.root().join(".berth").exists());
}

#[test]
fn a_rejected_value_leaves_the_instance_as_it_was() {
    let fixture = Fixture::new();
    let components = [with_choices(&fixture, json!({"choices": ["oss", "ee"]}))];
    fixture.run(&components, &["up", "--edition", "ee"]).unwrap();
    assert_eq!(fixture.calls(), ["on backend", "configure backend", "start backend"]);

    let error = fixture.run(&components, &["up", "--edition", "foo"]).unwrap_err();

    assert_eq!(error.to_string(), "--edition foo: the value must be oss or ee");
    assert_eq!(fixture.calls(), Vec::<String>::new());
    assert_eq!(fixture.saved(), json!({"with": [], "without": [], "edition": "ee"}));
}

#[test]
fn a_saved_value_that_is_no_longer_among_the_choices_fails_before_any_hook_runs() {
    let fixture = Fixture::new();
    fixture.run(&[with_choices(&fixture, json!({}))], &["up", "--edition", "starter"]).unwrap();
    fixture.calls();
    let components = [with_choices(&fixture, json!({"choices": ["oss", "ee"]}))];

    let error = fixture.run(&components, &["up"]).unwrap_err();

    assert_eq!(error.to_string(), "--edition starter: the value must be oss or ee");
    assert_eq!(fixture.calls(), Vec::<String>::new());
    assert_eq!(fixture.saved(), json!({"with": [], "without": [], "edition": "starter"}));

    // An accepted value on the command line takes the place of the saved one.
    fixture.run(&components, &["up", "--edition", "oss"]).unwrap();
    assert_eq!(fixture.saved(), json!({"with": [], "without": [], "edition": "oss"}));
}

#[test]
fn with_a_saved_value_outside_the_choices_up_and_restart_fail_and_status_stop_down_and_logs_work() {
    let fixture = Fixture::new();
    let backend = |edition: Data| {
        let (logs, stop) = (fixture.calls.clone(), fixture.calls.clone());
        with_choices(&fixture, edition)
            .hook("logs", move |_, _| {
                logs.borrow_mut().push("logs backend".to_string());
                Ok(Data::Null)
            })
            .hook("stop", move |_, _| {
                stop.borrow_mut().push("stop backend".to_string());
                Ok(Data::Null)
            })
    };
    fixture.run(&[backend(json!({}))], &["up", "--edition", "starter"]).unwrap();
    fixture.calls();
    let components = [backend(json!({"choices": ["oss", "ee"]}))];

    for command in [&["up"][..], &["restart", "backend"]] {
        let error = fixture.run(&components, command).unwrap_err();
        assert_eq!(error.to_string(), "--edition starter: the value must be oss or ee", "{command:?}");
        assert_eq!(fixture.calls(), Vec::<String>::new(), "{command:?}");
    }

    let status = fixture.run(&components, &["status"]).unwrap();
    assert!(status.contains("backend"), "{status}");
    let status = fixture.run(&components, &["status", "--json"]).unwrap();
    let status: Data = serde_json::from_str(&status).unwrap();
    assert_eq!(status["components"]["backend"]["on"], true);
    fixture.calls();

    fixture.run(&components, &["logs", "backend"]).unwrap();
    assert_eq!(fixture.calls(), ["logs backend"]);

    fixture.run(&components, &["stop"]).unwrap();
    assert_eq!(fixture.calls(), ["stop backend"]);

    fixture.run(&components, &["down"]).unwrap();
    assert_eq!(fixture.calls(), ["stop backend"]);
    assert!(!fixture.root().join(".berth").exists());
}

#[test]
fn a_declared_default_that_is_not_among_the_choices_fails_before_any_hook_runs() {
    let fixture = Fixture::new();
    let components = [with_choices(&fixture, json!({"default": "starter", "choices": ["oss", "ee"]}))];

    let error = fixture.run(&components, &["up"]).unwrap_err();

    assert_eq!(error.to_string(), "--edition starter: the value must be oss or ee");
    assert_eq!(fixture.calls(), Vec::<String>::new());
    assert!(!fixture.root().join(".berth").exists());

    // A value that is given takes the place of the declared default.
    fixture.run(&components, &["up", "--edition", "ee"]).unwrap();
    assert_eq!(fixture.calls(), ["on backend", "configure backend", "start backend"]);
}

#[test]
fn the_error_lists_one_two_or_more_choices_as_a_sentence_does() {
    let fixture = Fixture::new();
    for (choices, listed) in [
        (json!(["oss"]), "oss"),
        (json!(["oss", "ee"]), "oss or ee"),
        (json!(["oss", "ee", "pro", "none"]), "oss, ee, pro, or none"),
    ] {
        let components = [with_choices(&fixture, json!({"choices": choices}))];
        let error = fixture.run(&components, &["up", "--edition", "foo"]).unwrap_err();
        assert_eq!(error.to_string(), format!("--edition foo: the value must be {listed}"));
    }
}

#[test]
fn a_value_among_the_choices_is_accepted_and_an_option_with_choices_can_stay_absent() {
    let fixture = Fixture::new();
    let reader = fixture.reader("backend").set(
        "options",
        json!([
            {"name": "edition", "default": "oss", "choices": ["oss", "ee"]},
            {"name": "token", "choices": ["pro"]},
        ]),
    );

    fixture.run(std::slice::from_ref(&reader), &["up"]).unwrap();
    assert_eq!(fixture.options(), json!({"with": [], "without": [], "edition": "oss"}));

    fixture.run(&[reader], &["up", "--edition", "ee", "--token", "pro"]).unwrap();
    assert_eq!(fixture.options(), json!({"with": [], "without": [], "edition": "ee", "token": "pro"}));
}

#[test]
fn an_on_predicate_reads_the_options_that_components_add() {
    let fixture = Fixture::new();
    let components = [
        with_options(Description::named("backend")),
        fixture.fake("db").hook("on", |_, options| Ok(json!(options["edition"] == "ee"))),
    ];

    fixture.run(&components, &["up"]).unwrap();
    assert_eq!(fixture.calls(), Vec::<String>::new());

    fixture.run(&components, &["up", "--edition", "ee"]).unwrap();
    fixture.run(&components, &["up"]).unwrap();
    assert_eq!(fixture.calls(), ["start db", "start db"]);
}

#[test]
fn stop_keeps_the_saved_options() {
    let fixture = Fixture::new();
    let components = [with_options(fixture.reader("backend")), opt_in(fixture.fake("mail"))];

    fixture.run(&components, &["up", "--with", "mail", "--edition", "ee"]).unwrap();
    fixture.run(&components, &["stop"]).unwrap();
    fixture.run(&components, &["up"]).unwrap();

    assert_eq!(fixture.calls(), ["start mail", "start mail"]);
    assert_eq!(fixture.options()["edition"], "ee");
}

#[test]
fn an_up_that_fails_before_it_starts_anything_saves_nothing() {
    let fixture = Fixture::new();
    let components = [
        with_options(fixture.reader("backend")),
        Description::named("broken").set("on_by_default", json!(false)).hook("configure", |_, _| {
            Err(Error::new("the token is not set"))
        }),
    ];
    fixture.run(&components, &["up", "--edition", "ee"]).unwrap();

    let error = fixture.run(&components, &["up", "--edition", "oss", "--with", "broken"]).unwrap_err();
    assert_eq!(error.to_string(), "the token is not set");

    assert_eq!(fixture.saved(), json!({"with": [], "without": [], "edition": "ee"}));
}

#[test]
fn an_option_for_one_run_is_not_saved() {
    let fixture = Fixture::new();
    let other = Fixture::new();
    let components = [with_options(fixture.reader("backend"))];

    // The saved options hold the lists and the options that components add,
    // and nothing else.
    fixture.run(&components, &["--worktree", other.root().to_str().unwrap(), "up", "--edition", "ee"]).unwrap();
    assert_eq!(other.saved(), json!({"with": [], "without": [], "edition": "ee"}));

    // The next run is in the worktree it is given, with no options.
    let output = fixture.run(&components, &["up", "--wait", "--timeout", "7"]).unwrap();
    assert_eq!(output, "");
    assert_eq!(fixture.saved(), json!({"with": [], "without": []}));
}

#[test]
fn wait_and_timeout_act_on_their_own_run_only() {
    let fixture = Fixture::new();
    let ready = fixture.calls.clone();
    let components = [fixture.fake("web").hook("ready", move |_, _| {
        ready.borrow_mut().push("ready web".to_string());
        Ok(json!(true))
    })];

    fixture.run(&components, &["up", "--wait", "--timeout", "7"]).unwrap();
    assert_eq!(fixture.calls(), ["start web", "ready web"]);

    // A plain up does not wait, and reports no option from the last run.
    let output = fixture.run(&components, &["up"]).unwrap();
    assert_eq!(fixture.calls(), ["start web"]);
    assert_eq!(output, "web: started\n");
}

#[test]
fn there_is_no_remove_option_and_no_with_none() {
    let fixture = Fixture::new();
    let components = [fixture.fake("web"), opt_in(fixture.fake("mail"))];
    fixture.run(&components, &["up", "--with", "mail"]).unwrap();

    let error = fixture.run(&components, &["up", "--remove", "mail"]).unwrap_err().to_string();
    assert_eq!(error, "invalid option '--remove' (see berth --help)");

    // `none` is a name like any other.
    let error = fixture.run(&components, &["up", "--with", "none"]).unwrap_err().to_string();
    assert_eq!(error, "--with: no component has the name \"none\" (the components are: web, mail)");
    assert_eq!(fixture.saved(), json!({"with": [{"name": "mail"}], "without": []}));
}

#[test]
fn an_option_that_no_component_adds_is_an_error() {
    let fixture = Fixture::new();
    let components = [with_options(fixture.reader("backend"))];

    let error = fixture.run(&components, &["up", "--edtion", "ee"]).unwrap_err().to_string();
    assert_eq!(error, "invalid option '--edtion' (see berth --help)");

    let error = fixture.run(&components, &["up", "--edition"]).unwrap_err().to_string();
    assert_eq!(error, "missing argument for option '--edition' (see berth --help)");

    // The options that components add are options of up only.
    for args in [["stop", "--edition", "ee"], ["status", "--edition", "ee"], ["--edition", "ee", "up"]] {
        let error = fixture.run(&components, &args).unwrap_err().to_string();
        assert_eq!(error, "invalid option '--edition' (see berth --help)");
    }
    assert!(!fixture.root().join(".berth").exists());
}

#[test]
fn an_option_specification_that_breaks_the_contract_is_an_error_that_names_the_component_and_the_field() {
    let fixture = Fixture::new();
    for (options, problem) in [
        (json!("edition"), "must be a list of option specifications"),
        (json!(["edition"]), "must be a list of option specifications"),
        (json!([{"value": "KIND"}]), "has no \"name\""),
        (json!([{"name": 7}]), "has no \"name\""),
        (json!([{"name": "edition", "default": true}]), "\"default\" of the option \"edition\" must be text"),
        (json!([{"name": "edition", "defualt": "oss"}]), "unknown field \"defualt\""),
        (
            json!([{"name": "edition", "choices": "oss"}]),
            "\"choices\" of the option \"edition\" must be a list of texts with at least one entry, and it is \"oss\"",
        ),
        (
            json!([{"name": "edition", "choices": []}]),
            "\"choices\" of the option \"edition\" must be a list of texts with at least one entry, and it is []",
        ),
        (
            json!([{"name": "edition", "choices": ["oss", 7]}]),
            "\"choices\" of the option \"edition\" must be a list of texts with at least one entry, and it is [\"oss\",7]",
        ),
        (json!([{"name": "Edition"}]), "the option name \"Edition\""),
        (json!([{"name": "-edition"}]), "the option name \"-edition\""),
        (json!([{"name": ""}]), "the option name \"\""),
        (json!([{"name": "with"}]), "berth has an option --with of its own"),
        (json!([{"name": "timeout"}]), "berth has an option --timeout of its own"),
        (json!([{"name": "edition"}, {"name": "edition"}]), "two options have the name \"edition\""),
    ] {
        let components = [fixture.fake("backend").set("options", options.clone())];
        let error = fixture.run(&components, &["up"]).unwrap_err().to_string();
        assert!(error.contains("component backend") && error.contains("\"options\""), "{error}");
        assert!(error.contains(problem), "for {options}: {error}");
    }
    assert_eq!(fixture.calls(), Vec::<String>::new());
}

#[test]
fn two_components_that_add_one_option_are_an_error_that_names_both() {
    let fixture = Fixture::new();
    let components = [
        fixture.fake("backend").set("options", json!([{"name": "edition"}])),
        fixture.fake("frontend").set("options", json!([{"name": "edition"}])),
    ];

    // The check comes before the command line is read.
    let error = fixture.run(&components, &["up", "--edition", "ee"]).unwrap_err().to_string();

    assert_eq!(
        error,
        "component frontend: the field \"options\": the component backend already adds the option --edition"
    );
    assert_eq!(fixture.calls(), Vec::<String>::new());
}

#[test]
fn saved_options_that_cannot_be_read_are_an_error_that_names_the_file() {
    let fixture = Fixture::new();
    let components = [fixture.fake("web")];
    fixture.run(&components, &["up"]).unwrap();
    fixture.calls();
    let file = fixture.root().join(".berth/options.json");

    for text in ["{\"with\": [", "{\"with\": \"mail\"}", "[]"] {
        std::fs::write(&file, text).unwrap();
        let error = fixture.run(&components, &["up"]).unwrap_err().to_string();
        assert!(error.contains(file.to_str().unwrap()), "{error}");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
    }
    assert_eq!(fixture.calls(), Vec::<String>::new());
}

#[test]
fn the_saved_options_and_the_saved_state_are_both_json() {
    let fixture = Fixture::new();
    let components = [fixture.fake("web"), opt_in(fixture.fake("mail"))];

    fixture.run(&components, &["up", "--with", "mail"]).unwrap();

    for file in ["options.json", "state.json"] {
        let text = std::fs::read_to_string(fixture.root().join(".berth").join(file)).unwrap();
        let data: Data = serde_json::from_str(&text).unwrap_or_else(|e| panic!("{file}: {e}"));
        assert!(data.is_object(), "{file}: {text}");
    }
}

#[test]
fn help_lists_every_subcommand_every_component_and_every_option() {
    let fixture = Fixture::new();
    let components = [
        with_options(fixture.reader("backend")),
        opt_in(fixture.fake("mail")),
        fixture.fake("db").hook("on", |_, _| Ok(json!(true))).set(
            "options",
            json!([
                {"name": "app-db", "value": "ENGINE[:VERSION]", "help": "The application database"},
                {"name": "search", "choices": ["none", "elastic"]},
                {
                    "name": "queue",
                    "value": "KIND",
                    "default": "memory",
                    "help": "The queue to run",
                    "choices": ["memory", "redis", "kafka"],
                },
            ]),
        ),
    ];

    for args in [vec!["--help"], vec!["-h"], vec!["up", "--help"]] {
        let help = fixture.run(&components, &args).unwrap();

        for line in [
            "  up      Start the instance of the worktree in the background",
            "  status  Show the instance: the state, readiness, ports, and log of each",
            "  down    Stop the instance and delete its directory: its saved options,",
            "  --json                 Print one JSON object with the fields identity,",
            "  --tail LINES           Print the last LINES lines (default 200)",
            "  stop    Stop every process of the instance, and keep its files",
            "  --with NAME[:VERSION]  Turn on the component NAME",
            "  --without NAME         Turn off the component NAME",
            "  --wait                 Return only when every component is ready",
            "  --timeout SECONDS      Fail when a component is not ready SECONDS after it",
            "  --worktree PATH  Act on the worktree at PATH, not the one that contains",
            "  -h, --help       Print this help",
            "  --edition KIND             The edition to run (default: oss) [backend]",
            "  --token VALUE              [backend]",
            "  --app-db ENGINE[:VERSION]  The application database [db]",
            "  --search VALUE             (values: none, elastic) [db]",
            "  --queue KIND               The queue to run (values: memory, redis, kafka) (default: memory) [db]",
            "    backend",
            "    mail     off unless --with mail turns it on",
            "    db       on or off as its own rule decides",
        ] {
            assert!(help.lines().any(|found| found == line), "{line:?} is missing from:\n{help}");
        }
    }
    assert!(!fixture.root().join(".berth").exists());
}

#[test]
fn help_says_which_options_up_saves_and_which_components_are_loaded() {
    let fixture = Fixture::new();

    let help = fixture.run(&[], &["--help"]).unwrap();

    let saved = "Options of up, which the instance saves for the next up:\n  \
                 --with NAME[:VERSION]  Turn on the component NAME\n  \
                 --without NAME         Turn off the component NAME\n  \
                 --memory-limit SIZE    Limit the memory of the whole instance to SIZE: a\n";
    assert!(help.contains(saved), "{help}");
    let saved = "up says so. none removes the limit\n\n\
                 Options of up, for one run:\n  --wait ";
    assert!(help.contains(saved), "{help}");
    assert!(help.contains("Components, each under the file that defines it:\n  none are loaded\n"), "{help}");
    assert!(!help.contains("Options that components add"), "{help}");
}
