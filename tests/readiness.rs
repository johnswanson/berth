//! Readiness, `--wait`, and `--timeout`, through the engine's entry point,
//! with fake components and a fake clock. No test here starts a real process or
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

/// The components that have a running process, as the fake containment
/// sees them.
type Running = Rc<RefCell<Vec<String>>>;

/// A containment that starts no real process. A started command counts as a
/// running process of its component until a test removes the component from
/// `running`. Records each call to `stop`.
struct FakeProcesses {
    calls: Calls,
    running: Running,
}

impl Containment for FakeProcesses {
    fn start(&self, start: &Start) -> Result<u32, Error> {
        self.running.borrow_mut().push(start.component.to_string());
        Ok(1)
    }
    fn members(&self, _identity: &str) -> Result<Vec<Member>, Error> {
        let running = self.running.borrow();
        Ok(running.iter().map(|name| Member { pid: 1, component: Some(name.clone()) }).collect())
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
    running: Running,
}

type HookFn = Box<dyn Fn(&Helpers, &Data) -> Result<Data, Error>>;

impl Fixture {
    fn new() -> Fixture {
        Fixture {
            dir: tempfile::tempdir().unwrap(),
            calls: Calls::default(),
            clock: Rc::default(),
            running: Running::default(),
        }
    }

    /// A component whose start hook records `start NAME` and starts a
    /// process, and whose ready hook is `ready`.
    fn with_process(&self, name: &str, ready: HookFn) -> Description {
        let record = self.recorder(format!("start {name}"));
        let group = name.to_string();
        Description::named(name)
            .hook("start", move |helpers, context| {
                record(helpers, context)?;
                helpers.start_process(&group, &["server".to_string()])?;
                Ok(Data::Null)
            })
            .hook("ready", ready)
    }

    /// Makes the process of the component `name` exit once `seconds` have
    /// passed on the clock: returns a hook that does so and returns what
    /// `hook` returns.
    fn exits_after(&self, name: &str, seconds: u64, hook: HookFn) -> HookFn {
        let running = self.running.clone();
        let clock = self.clock.clone();
        let name = name.to_string();
        Box::new(move |helpers, context| {
            if clock.now() >= Duration::from_secs(seconds) {
                running.borrow_mut().retain(|component| *component != name);
            }
            hook(helpers, context)
        })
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
        berth::run(Invocation {
            args: &args,
            root: Some(self.dir.path()),
            components,
            env: &BTreeMap::new(),
            containment: &FakeProcesses { calls: self.calls.clone(), running: self.running.clone() },
            out: &mut out,
            machine: berth::Machine {
                clock: Some(self.clock.as_ref()),
                ..Default::default()
            },
        })?;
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

#[test]
fn an_error_from_a_ready_hook_fails_the_wait_with_that_error() {
    let fixture = Fixture::new();
    let clock = fixture.clock.clone();
    let components = [fixture.fake("db").hook("ready", move |_, _| {
        if clock.now() < Duration::from_secs(1) {
            return Ok(json!(false));
        }
        Err(Error::new("the database process exited"))
    })];

    let error = fixture.run(&components, &["up", "--wait"]).unwrap_err();

    assert_eq!(error.to_string(), "the database process exited");
    assert!((1.0..2.0).contains(&fixture.seconds()), "{} seconds", fixture.seconds());
}

#[test]
fn a_ready_hook_that_does_not_return_true_or_false_is_an_error_that_names_the_component() {
    let fixture = Fixture::new();
    let components = [fixture.fake("db").hook("ready", |_, _| Ok(json!("soon")))];

    let error = fixture.run(&components, &["up", "--wait"]).unwrap_err().to_string();

    assert!(error.contains("component db") && error.contains("\"soon\""), "{error}");
}

#[test]
fn a_wait_times_out_after_300_seconds_with_an_error_that_names_the_component() {
    let fixture = Fixture::new();
    let components = [
        fixture.fake("db").hook("ready", fixture.ready_after("db", 0)),
        fixture.fake("web").hook("ready", fixture.ready_after("web", 100_000)),
    ];

    let error = fixture.run(&components, &["up", "--wait"]).unwrap_err().to_string();

    assert!(error.contains("component web") && error.contains("300 seconds"), "{error}");
    assert!((300.0..301.0).contains(&fixture.seconds()), "{} seconds", fixture.seconds());
}

#[test]
fn timeout_sets_the_limit_of_a_wait() {
    let fixture = Fixture::new();
    let components = [fixture.fake("web").hook("ready", fixture.ready_after("web", 100_000))];

    let error = fixture.run(&components, &["up", "--wait", "--timeout", "7"]).unwrap_err().to_string();

    assert!(error.contains("component web") && error.contains("7 seconds"), "{error}");
    assert!((7.0..8.0).contains(&fixture.seconds()), "{} seconds", fixture.seconds());
}

#[test]
fn a_timeout_that_is_not_a_whole_number_of_seconds_is_an_error_and_nothing_starts() {
    let fixture = Fixture::new();
    let components = [fixture.fake("web")];

    for value in ["soon", "-1", "1.5", ""] {
        let error = fixture.run(&components, &["up", "--timeout", value]).unwrap_err().to_string();
        assert!(error.contains("--timeout") && error.contains("seconds"), "{error}");
    }
    assert_eq!(fixture.calls(), Vec::<String>::new());
}

#[test]
fn the_wait_before_a_start_times_out_without_wait_too() {
    let fixture = Fixture::new();
    let components = [
        fixture.fake("db").hook("ready", fixture.ready_after("db", 100_000)),
        fixture.fake("web").set("after", json!(["db"])),
    ];

    let error = fixture.run(&components, &["up", "--timeout", "3"]).unwrap_err().to_string();

    assert!(error.contains("component db") && error.contains("3 seconds"), "{error}");
    assert!(!fixture.calls().contains(&"start web".to_string()));
}

#[test]
fn the_limit_of_a_component_is_measured_from_its_own_start() {
    let fixture = Fixture::new();
    let components = [
        fixture.fake("db").hook("ready", fixture.ready_after("db", 200)),
        fixture.fake("web").set("after", json!(["db"])).hook("ready", fixture.ready_after("web", 450)),
    ];

    // `web` starts after 200 seconds, and is ready 250 seconds later.
    fixture.run(&components, &["up", "--wait"]).unwrap();

    assert!((450.0..451.0).contains(&fixture.seconds()), "{} seconds", fixture.seconds());
}

#[test]
fn a_timed_out_component_is_left_running_and_its_state_is_saved() {
    let fixture = Fixture::new();
    let components = [
        Description::named("db")
            .hook("start", |_, _| Ok(json!({ "container": "db-1" })))
            .hook("stop", fixture.recorder("stop db".to_string()))
            .hook("ready", fixture.ready_after("db", 100_000)),
        fixture.fake("web").set("after", json!(["db"])),
    ];

    // The first wait is the one before `web` starts, and the second is the
    // one that `--wait` asks for.
    let cases = [(&components[..], &["up", "--timeout", "1"][..]), (&components[..1], &["up", "--wait", "--timeout", "1"])];
    for (components, args) in cases {
        fixture.run(components, args).unwrap_err();

        let calls = fixture.calls();
        assert!(calls.iter().all(|call| call == "ready db"), "{calls:?}");
        let state_file = fixture.dir.path().join(".berth/state.json");
        let state: Data = serde_json::from_str(&std::fs::read_to_string(&state_file).unwrap()).unwrap();
        assert_eq!(state["components"]["db"]["state"], json!({ "container": "db-1" }));
        std::fs::remove_file(&state_file).unwrap();
    }
}

#[test]
fn a_ready_hook_receives_the_settings_and_the_state_that_start_returned() {
    let fixture = Fixture::new();
    let seen = Rc::new(RefCell::new(Data::Null));
    let record = seen.clone();
    let components = [Description::named("db")
        .hook("configure", |_, settings| {
            let mut settings = settings.clone();
            settings["db_port"] = json!(5432);
            Ok(settings)
        })
        .hook("start", |_, _| Ok(json!({ "container": "db-1" })))
        .hook("ready", move |_, context| {
            *record.borrow_mut() = context.clone();
            Ok(json!(true))
        })];

    fixture.run(&components, &["up", "--wait"]).unwrap();

    let context = seen.borrow();
    assert_eq!(context["state"], json!({ "container": "db-1" }));
    assert_eq!(context["settings"]["db_port"], json!(5432));
}

#[test]
fn run_waits_on_the_clock_of_the_machine() {
    let fixture = Fixture::new();
    let asked = Rc::new(Cell::new(0));
    let count = asked.clone();
    let components = [fixture.fake("db").hook("ready", move |_, _| {
        count.set(count.get() + 1);
        Ok(json!(count.get() > 2))
    })];
    let args = ["up".to_string(), "--wait".to_string()];
    let began = std::time::Instant::now();

    berth::run(Invocation {
        args: &args,
        root: Some(fixture.dir.path()),
        components: &components,
        env: &BTreeMap::new(),
        containment: &FakeProcesses { calls: fixture.calls.clone(), running: fixture.running.clone() },
        out: &mut Vec::new(),
        machine: berth::Machine::default(),
    })
    .unwrap();

    assert_eq!(asked.get(), 3);
    assert!(began.elapsed() >= Duration::from_millis(100), "{:?}", began.elapsed());
}

#[test]
fn up_with_wait_fails_at_once_when_the_process_exited_and_the_ready_hook_returns_false() {
    let fixture = Fixture::new();
    let never = fixture.ready_after("web", 100_000);
    let components = [fixture.with_process("web", fixture.exits_after("web", 2, never))];

    let error = fixture.run(&components, &["up", "--wait"]).unwrap_err().to_string();

    assert_eq!(
        error,
        "component web: its process exited before the component was ready: see berth logs web"
    );
    assert!((2.0..3.0).contains(&fixture.seconds()), "{} seconds", fixture.seconds());
}

#[test]
fn the_wait_goes_on_while_the_process_runs_and_the_ready_hook_returns_false() {
    let fixture = Fixture::new();
    let components = [fixture.with_process("web", fixture.ready_after("web", 100))];

    fixture.run(&components, &["up", "--wait"]).unwrap();

    assert!((100.0..101.0).contains(&fixture.seconds()), "{} seconds", fixture.seconds());
}

#[test]
fn a_ready_hook_that_returns_true_after_the_process_exited_is_still_ready() {
    let fixture = Fixture::new();
    let built = fixture.ready_after("build", 0);
    let components = [fixture.with_process("build", fixture.exits_after("build", 0, built))];

    fixture.run(&components, &["up", "--wait"]).unwrap();

    assert_eq!(*fixture.running.borrow(), Vec::<String>::new());
    assert_eq!(fixture.calls(), ["start build", "ready build"]);
}

#[test]
fn a_component_that_started_no_process_in_the_run_waits_without_a_process() {
    let fixture = Fixture::new();
    let components = [fixture.fake("db").hook("ready", fixture.ready_after("db", 100))];

    fixture.run(&components, &["up", "--wait"]).unwrap();

    assert_eq!(*fixture.running.borrow(), Vec::<String>::new());
    assert!((100.0..101.0).contains(&fixture.seconds()), "{} seconds", fixture.seconds());
}

#[test]
fn a_component_that_waits_for_one_whose_process_exited_is_not_started() {
    let fixture = Fixture::new();
    let never = fixture.ready_after("db", 100_000);
    let components = [
        fixture.with_process("db", fixture.exits_after("db", 2, never)),
        fixture.fake("web").set("after", json!(["db"])),
    ];

    let error = fixture.run(&components, &["up"]).unwrap_err().to_string();

    assert!(error.contains("component db") && error.contains("berth logs db"), "{error}");
    assert!(!fixture.calls().contains(&"start web".to_string()));
    assert!((2.0..3.0).contains(&fixture.seconds()), "{} seconds", fixture.seconds());
}
