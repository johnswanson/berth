//! Saved options, the options that components add, and `--help`, through
//! the engine's entry point, with fake components whose hooks record their
//! calls. No test here starts a process.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use berth::containment::{Containment, Member, MemoryCoverage, Start};
use berth::{Data, Description, Error, Helpers, Invocation};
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
