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
}

impl Fixture {
    fn new() -> Fixture {
        Fixture { dir: tempfile::tempdir().unwrap(), calls: Calls::default() }
    }

    fn root(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap()
    }

    /// A hook that records `call` and returns nothing.
    fn recorder(&self, call: String) -> impl Fn(&Helpers, &Data) -> Result<Data, Error> + 'static {
        let calls = self.calls.clone();
        move |_, _| {
            calls.borrow_mut().push(call.clone());
            Ok(Data::Null)
        }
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
