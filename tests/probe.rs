//! The probe helpers, `listens` and `http_status`, called from hooks through
//! the engine's entry point. Each test opens its own listener on a loopback
//! port that the system chose, and closes the listener before it returns. No
//! test reaches beyond the loopback interface.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::net::TcpListener;
use std::rc::Rc;
use std::time::Duration;

use berth::containment::{Containment, Member, MemoryCoverage, Start};
use berth::{Clock, Data, Description, Error, Helpers, Invocation};

/// A containment with no processes.
struct NoProcesses;

impl Containment for NoProcesses {
    fn start(&self, start: &Start) -> Result<u32, Error> {
        panic!("a test of the probes started the process {:?}", start.command)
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

/// A clock for commands that never wait.
struct NoWaits;

impl Clock for NoWaits {
    fn now(&self) -> Duration {
        Duration::ZERO
    }
    fn sleep(&self, _duration: Duration) {
        panic!("a test of the probes waited")
    }
}

/// Runs `berth up` in a new temporary worktree with the components
/// `components` and the environment `env`.
fn up(components: &[Description], env: &BTreeMap<String, String>) -> Result<(), Error> {
    let worktree = tempfile::tempdir().unwrap();
    let args = ["up".to_string()];
    let mut out = Vec::new();
    berth::run_with_ports(
        Invocation {
            args: &args,
            root: Some(worktree.path()),
            components,
            env,
            containment: &NoProcesses,
            out: &mut out,
        },
        &NoWaits,
        &|_| true,
    )
}

/// Calls `probe` from the start hook of a Rust component, and returns what
/// `probe` returned.
fn from_a_hook<T: 'static>(probe: impl Fn(&Helpers) -> Result<T, Error> + 'static) -> Result<T, Error> {
    let answer = Rc::new(RefCell::new(None));
    let seen = answer.clone();
    let component = Description::named("prober").hook("start", move |helpers, _| {
        *seen.borrow_mut() = Some(probe(helpers)?);
        Ok(Data::Null)
    });
    up(&[component], &BTreeMap::new())?;
    Ok(answer.take().expect("the start hook ran"))
}

/// A listener on a loopback port that the system chose, with the port.
fn listener() -> (TcpListener, u16) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    (listener, port)
}

#[test]
fn listens_says_whether_something_listens_on_the_port() {
    let (listener, port) = listener();

    assert_eq!(from_a_hook(move |helpers| helpers.listens("127.0.0.1", port, None)), Ok(true));

    drop(listener);
    assert_eq!(from_a_hook(move |helpers| helpers.listens("127.0.0.1", port, None)), Ok(false));
}
