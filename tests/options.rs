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
