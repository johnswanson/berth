//! Probes of a server, for a ready hook: whether something listens on a port,
//! and the status code that an HTTP server answers with.
//!
//! A probe never waits longer than its timeout, apart from the time that the
//! system takes to resolve a host name that is not an IP address.

use std::net::{TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

use crate::Error;
use crate::engine::Helpers;

/// How long a probe waits when the caller names no timeout.
const DEFAULT_TIMEOUT: Duration = Duration::from_millis(250);

impl Helpers<'_> {
    /// Whether a TCP connection to the port `port` of `host` is accepted
    /// within `timeout`, which is 250 ms when `None`. `host` is an IP
    /// address or a host name. A refused connection, a timeout, and a host
    /// name that does not resolve are each `false`.
    ///
    /// Fails, with an error that names the helper, when `host` is empty,
    /// `port` is 0, or `timeout` is zero.
    pub fn listens(&self, host: &str, port: u16, timeout: Option<Duration>) -> Result<bool, Error> {
        const USAGE: &str = "berth.listens takes a host, a port from 1 to 65535, and optionally a \
                             timeout in seconds, which is more than 0";
        let timeout = timeout.unwrap_or(DEFAULT_TIMEOUT);
        if host.is_empty() || port == 0 || timeout.is_zero() {
            return Err(Error::new(USAGE));
        }
        Ok(connect(host, port, Instant::now() + timeout).is_some())
    }
}

/// A connection to the port `port` of `host`, or `None` when no address of
/// `host` accepts one before `deadline`.
fn connect(host: &str, port: u16, deadline: Instant) -> Option<TcpStream> {
    let addresses = (host, port).to_socket_addrs().ok()?;
    addresses.into_iter().find_map(|address| {
        let left = remaining(deadline)?;
        TcpStream::connect_timeout(&address, left).ok()
    })
}

/// The time from now to `deadline`, or `None` when `deadline` has passed.
fn remaining(deadline: Instant) -> Option<Duration> {
    let left = deadline.saturating_duration_since(Instant::now());
    (!left.is_zero()).then_some(left)
}
