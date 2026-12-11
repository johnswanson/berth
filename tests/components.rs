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
