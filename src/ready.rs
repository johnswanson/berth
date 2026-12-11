//! Waiting until components are ready, against a clock that a test can
//! replace.

use std::time::{Duration, Instant};

use crate::Error;

/// The time, as a readiness wait measures and spends it.
pub trait Clock {
    /// The time that has passed since a fixed moment.
    fn now(&self) -> Duration;
    /// Waits for `duration`.
    fn sleep(&self, duration: Duration);
    /// The day that it is now, as a date such as `2026-12-11`. It decides
    /// which versions of a product are still supported.
    fn today(&self) -> String {
        crate::versions::today()
    }
}

/// The clock of the machine.
pub(crate) struct SystemClock {
    origin: Instant,
}

impl SystemClock {
    pub(crate) fn new() -> SystemClock {
        SystemClock { origin: Instant::now() }
    }
}

impl Clock for SystemClock {
    fn now(&self) -> Duration {
        self.origin.elapsed()
    }
    fn sleep(&self, duration: Duration) {
        std::thread::sleep(duration);
    }
}

/// How long a wait sleeps between two rounds of asking.
const POLL: Duration = Duration::from_millis(100);

/// A component that a wait waits for.
pub(crate) struct Awaited<'a> {
    pub name: &'a str,
    /// The time on the clock from which the component's limit is measured.
    pub since: Duration,
}

/// Waits until `is_ready` has returned true for each of `awaited`. Asks about
/// every component that has not yet been ready, then sleeps, and repeats.
/// Fails with the first error that `is_ready` returns. Fails when a component
/// is not ready once `timeout` has passed since its `since`.
pub(crate) fn wait_until_ready(
    clock: &dyn Clock,
    timeout: Duration,
    awaited: Vec<Awaited>,
    mut is_ready: impl FnMut(&str) -> Result<bool, Error>,
) -> Result<(), Error> {
    let mut waiting = awaited;
    loop {
        let mut still = Vec::new();
        for component in waiting {
            if !is_ready(component.name)? {
                still.push(component);
            }
        }
        waiting = still;
        if waiting.is_empty() {
            return Ok(());
        }
        let now = clock.now();
        if let Some(late) = waiting.iter().find(|component| now >= component.since + timeout) {
            return Err(Error::new(format!(
                "component {}: not ready after {} seconds (change the limit with --timeout \
                 SECONDS); the component is left running",
                late.name,
                timeout.as_secs()
            )));
        }
        clock.sleep(POLL);
    }
}
