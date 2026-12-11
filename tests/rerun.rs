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

    fn root(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap()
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
    let components = [unchanging(fixture.service("web")), unchanging(fixture.service("db"))];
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
