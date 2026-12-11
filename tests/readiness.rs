//! Readiness, `--wait`, and `--timeout`, through the engine's entry point,
//! with fake components and a fake clock. No test here starts a process or
//! waits in real time.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::Duration;

use berth::containment::{Containment, Member, MemoryCoverage, Start};
use berth::{Clock, Data, Description, Error, Helpers, Invocation};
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

/// A clock on which time passes only while something sleeps.
#[derive(Default)]
struct FakeClock {
    now: Cell<Duration>,
}

impl Clock for FakeClock {
    fn now(&self) -> Duration {
        self.now.get()
    }
    fn sleep(&self, duration: Duration) {
        self.now.set(self.now.get() + duration);
    }
}

/// A temporary worktree, a fake clock, and a record of the calls made during
/// the worktree's commands.
struct Fixture {
    dir: tempfile::TempDir,
    calls: Calls,
    clock: Rc<FakeClock>,
}

type HookFn = Box<dyn Fn(&Helpers, &Data) -> Result<Data, Error>>;

impl Fixture {
    fn new() -> Fixture {
        Fixture {
            dir: tempfile::tempdir().unwrap(),
            calls: Calls::default(),
            clock: Rc::default(),
        }
    }

    /// A hook that records `call` and returns nothing.
    fn recorder(&self, call: String) -> HookFn {
        let calls = self.calls.clone();
        Box::new(move |_, _| {
            calls.borrow_mut().push(call.clone());
            Ok(Data::Null)
        })
    }

    /// A component whose start and stop hooks record `start NAME` and
    /// `stop NAME`.
    fn fake(&self, name: &str) -> Description {
        Description::named(name)
            .hook("start", self.recorder(format!("start {name}")))
            .hook("stop", self.recorder(format!("stop {name}")))
    }

    /// A ready hook that records `ready NAME`, and returns true once
    /// `seconds` have passed on the clock since the first command.
    fn ready_after(&self, name: &str, seconds: u64) -> HookFn {
        let record = self.recorder(format!("ready {name}"));
        let clock = self.clock.clone();
        Box::new(move |helpers, context| {
            record(helpers, context)?;
            Ok(json!(clock.now() >= Duration::from_secs(seconds)))
        })
    }

    /// The seconds that have passed on the clock.
    fn seconds(&self) -> f64 {
        self.clock.now().as_secs_f64()
    }

    /// Runs berth in the worktree, and returns what it printed.
    fn run(&self, components: &[Description], args: &[&str]) -> Result<String, Error> {
        let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        let mut out = Vec::new();
        berth::run_with_clock(
            Invocation {
                args: &args,
                root: Some(self.dir.path()),
                components,
                env: &BTreeMap::new(),
                containment: &NoProcesses { calls: self.calls.clone() },
                out: &mut out,
            },
            self.clock.as_ref(),
        )?;
        Ok(String::from_utf8(out).unwrap())
    }

    /// The calls made since the last call of this function.
    fn calls(&self) -> Vec<String> {
        self.calls.take()
    }
}

#[test]
fn up_with_wait_returns_only_when_every_component_is_ready() {
    let fixture = Fixture::new();
    let components = [
        fixture.fake("db").hook("ready", fixture.ready_after("db", 2)),
        fixture.fake("web").hook("ready", fixture.ready_after("web", 5)),
    ];

    fixture.run(&components, &["up", "--wait"]).unwrap();

    assert!(fixture.seconds() >= 5.0, "returned after {} seconds", fixture.seconds());
    assert!(fixture.seconds() < 6.0, "returned after {} seconds", fixture.seconds());
}

#[test]
fn up_without_wait_returns_as_soon_as_everything_is_started() {
    let fixture = Fixture::new();
    let components = [
        fixture.fake("db").hook("ready", fixture.ready_after("db", 2)),
        fixture.fake("web").hook("ready", fixture.ready_after("web", 5)),
    ];

    let output = fixture.run(&components, &["up"]).unwrap();

    assert_eq!(output, "db: started\nweb: started\n");
    assert_eq!(fixture.calls(), ["start db", "start web"]);
    assert_eq!(fixture.seconds(), 0.0);
}

#[test]
fn a_component_without_a_ready_hook_is_ready_once_started() {
    let fixture = Fixture::new();
    let components = [fixture.fake("db"), fixture.fake("web").set("after", json!(["db"]))];

    fixture.run(&components, &["up", "--wait"]).unwrap();

    assert_eq!(fixture.calls(), ["start db", "start web"]);
    assert_eq!(fixture.seconds(), 0.0);
}

#[test]
fn a_component_starts_only_once_each_component_it_comes_after_is_ready() {
    let fixture = Fixture::new();
    let components = [
        fixture.fake("web").set("after", json!(["db"])),
        fixture.fake("db").hook("ready", fixture.ready_after("db", 2)),
        fixture.fake("cache").hook("ready", fixture.ready_after("cache", 4)).set("before", json!(["web"])),
        fixture.fake("mail").hook("ready", fixture.ready_after("mail", 60)),
    ];

    fixture.run(&components, &["up"]).unwrap();

    let calls = fixture.calls();
    let position = |call: &str| calls.iter().position(|made| made == call).unwrap();
    let last_position = |call: &str| calls.iter().rposition(|made| made == call).unwrap();
    assert!(position("start db") < position("ready db"), "{calls:?}");
    assert!(last_position("ready db") < position("start web"), "{calls:?}");
    assert!(last_position("ready cache") < position("start web"), "{calls:?}");
    assert!(position("start web") < position("start mail"), "{calls:?}");
    // `web` does not come after `mail`, so nothing waits for `mail`.
    assert!(!calls.contains(&"ready mail".to_string()), "{calls:?}");
    assert!((4.0..5.0).contains(&fixture.seconds()), "{} seconds", fixture.seconds());
}
