//! Probes of a server, for a ready hook: whether something listens on a port,
//! and the status code that an HTTP server answers with.
//!
//! A probe never waits longer than its timeout, apart from the time that the
//! system takes to resolve a host name that is not an IP address.

use std::io::{Read, Write};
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

    /// The status code that the server at `url` answers a GET request with,
    /// or `None` when no answer with a status line arrives within `timeout`,
    /// which is 250 ms when `None`. The timeout covers the connection, the
    /// request, and the status line together. A refused connection, a
    /// timeout, a host name that does not resolve, and an answer that is not
    /// HTTP are each `None`.
    ///
    /// `url` is `http://HOST`, then optionally `:PORT` (80 when absent), then
    /// optionally a path and a query. `HOST` is a host name, an IPv4 address,
    /// or an IPv6 address in brackets. A fragment (`#...`) is not sent.
    ///
    /// Not supported: `https`, a user name or password in the URL, a proxy
    /// (the `http_proxy` variables are not read), request headers of the
    /// caller's, and any method but GET. A redirect is not followed: its own
    /// status code, such as 302, is returned. The body of the answer is not
    /// read.
    ///
    /// Fails, with an error that names the helper, when `url` does not have
    /// the form above or `timeout` is zero.
    pub fn http_status(&self, url: &str, timeout: Option<Duration>) -> Result<Option<u16>, Error> {
        let timeout = timeout.unwrap_or(DEFAULT_TIMEOUT);
        let Some(target) = Target::parse(url).filter(|_| !timeout.is_zero()) else {
            return Err(Error::new(format!(
                "berth.http_status takes a URL of the form http://HOST[:PORT][/PATH], without a \
                 user name, and optionally a timeout in seconds, which is more than 0; https is \
                 not supported. It got the URL {url:?}"
            )));
        };
        Ok(target.status(Instant::now() + timeout))
    }
}

/// What an `http` URL names.
struct Target<'a> {
    host: &'a str,
    port: u16,
    /// The host and the port as the URL has them, for the `Host` header.
    authority: &'a str,
    /// The path and the query.
    resource: String,
}

impl Target<'_> {
    /// The target that `url` names, or `None` when `url` does not have the
    /// form that [`Helpers::http_status`] documents.
    fn parse(url: &str) -> Option<Target<'_>> {
        if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return None;
        }
        let rest = url.strip_prefix("http://")?;
        let rest = rest.split_once('#').map_or(rest, |(before, _)| before);
        let (authority, resource) = rest.split_at(rest.find(['/', '?']).unwrap_or(rest.len()));
        let resource = match resource {
            "" => "/".to_string(),
            query if query.starts_with('?') => format!("/{query}"),
            path => path.to_string(),
        };
        let (host, port) = match authority.strip_prefix('[') {
            Some(bracketed) => {
                let (host, after) = bracketed.split_once(']')?;
                match after {
                    "" => (host, None),
                    after => (host, Some(after.strip_prefix(':')?)),
                }
            }
            None => match authority.split_once(':') {
                Some((host, port)) => (host, Some(port)),
                None => (authority, None),
            },
        };
        let port = match port {
            Some(port) if port.bytes().all(|b| b.is_ascii_digit()) => port.parse().ok()?,
            Some(_) => return None,
            None => 80,
        };
        if host.is_empty() || host.contains('@') || port == 0 {
            return None;
        }
        Some(Target { host, port, authority, resource })
    }

    /// The status code that the target answers a GET request with, or `None`
    /// when no status line arrives before `deadline`.
    fn status(&self, deadline: Instant) -> Option<u16> {
        let mut connection = connect(self.host, self.port, deadline)?;
        let request = format!(
            "GET {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: berth\r\nAccept: */*\r\n\
             Connection: close\r\n\r\n",
            self.resource, self.authority
        );
        connection.set_write_timeout(Some(remaining(deadline)?)).ok()?;
        connection.write_all(request.as_bytes()).ok()?;

        let mut line = Vec::new();
        let mut chunk = [0; STATUS_LINE_LIMIT];
        while !line.contains(&b'\n') && line.len() < STATUS_LINE_LIMIT {
            connection.set_read_timeout(Some(remaining(deadline)?)).ok()?;
            match connection.read(&mut chunk).ok()? {
                0 => break,
                count => line.extend_from_slice(&chunk[..count]),
            }
        }
        status_code(&line)
    }
}

/// The most bytes of an answer that are read to find its status line.
const STATUS_LINE_LIMIT: usize = 512;

/// The status code of the HTTP answer that starts with `answer`, or `None`
/// when `answer` does not start with a status line: `HTTP/`, a version, a
/// space, and three digits.
fn status_code(answer: &[u8]) -> Option<u16> {
    let line = answer.split(|byte| *byte == b'\n').next()?;
    let mut words = line.strip_prefix(b"HTTP/")?.split(|byte| *byte == b' ');
    let _version = words.next()?;
    let code = words.next()?;
    let code = code.strip_suffix(b"\r").unwrap_or(code);
    if code.len() != 3 || !code.iter().all(u8::is_ascii_digit) {
        return None;
    }
    std::str::from_utf8(code).ok()?.parse().ok().filter(|code| *code >= 100)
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
