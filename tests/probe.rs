//! The probe helpers, `listens` and `http_status`, called from hooks through
//! the engine's entry point. Each test opens its own listener on a loopback
//! port that the system chose, and closes the listener before it returns. No
//! test reaches beyond the loopback interface.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::net::TcpListener;
use std::rc::Rc;
use std::time::{Duration, Instant};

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

/// A server on a loopback port that the system chose. It accepts one
/// connection, reads a request up to its empty line, sends `answer`, and
/// closes the connection and the listener. Returns the port, and a handle
/// whose `join` gives the request.
fn serve_once(answer: &'static str) -> (u16, std::thread::JoinHandle<String>) {
    use std::io::{Read, Write};
    let (listener, port) = listener();
    let server = std::thread::spawn(move || {
        let (mut connection, _) = listener.accept().unwrap();
        let mut request = Vec::new();
        let mut byte = [0];
        while !request.ends_with(b"\r\n\r\n") && connection.read(&mut byte).unwrap() == 1 {
            request.push(byte[0]);
        }
        connection.write_all(answer.as_bytes()).unwrap();
        String::from_utf8(request).unwrap()
    });
    (port, server)
}

#[test]
fn http_status_sends_a_get_request_and_returns_the_status_code_of_the_answer() {
    let (port, server) = serve_once("HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\n\r\n");
    let url = format!("http://127.0.0.1:{port}/api/health?verbose=1");

    assert_eq!(from_a_hook(move |helpers| helpers.http_status(&url, None)), Ok(Some(503)));

    let request = server.join().unwrap();
    let lines: Vec<&str> = request.split("\r\n").collect();
    assert_eq!(lines[0], "GET /api/health?verbose=1 HTTP/1.1");
    assert!(lines.contains(&format!("Host: 127.0.0.1:{port}").as_str()), "{request}");
    assert!(lines.contains(&"Connection: close"), "{request}");
}

#[test]
fn http_status_is_nothing_when_the_connection_is_refused() {
    let (listener, port) = listener();
    drop(listener);
    let url = format!("http://127.0.0.1:{port}/");

    assert_eq!(from_a_hook(move |helpers| helpers.http_status(&url, None)), Ok(None));
}

#[test]
fn http_status_is_nothing_when_no_answer_comes_within_the_timeout() {
    // The system completes the connection, and nothing ever reads from it.
    let (listener, port) = listener();
    let url = format!("http://127.0.0.1:{port}/");
    let timeout = Duration::from_millis(100);

    let before = Instant::now();
    let answer = from_a_hook(move |helpers| helpers.http_status(&url, Some(timeout)));
    let elapsed = before.elapsed();

    assert_eq!(answer, Ok(None));
    assert!(elapsed >= timeout, "the probe gave up after {elapsed:?}");
    assert!(elapsed < Duration::from_secs(5), "the probe took {elapsed:?}");
    drop(listener);
}

#[test]
fn http_status_is_nothing_when_the_answer_is_not_http() {
    for answer in ["SSH-2.0-OpenSSH_9.6\r\n", "HTTP/1.1 OK\r\n\r\n", "HTTP/1.1 2000 OK\r\n\r\n", ""] {
        let (port, server) = serve_once(answer);
        let url = format!("http://127.0.0.1:{port}/");

        assert_eq!(from_a_hook(move |helpers| helpers.http_status(&url, None)), Ok(None), "{answer:?}");
        server.join().unwrap();
    }
}

#[test]
fn a_probe_that_is_misused_fails_with_an_error_that_names_the_helper() {
    let zero = Some(Duration::ZERO);
    for url in [
        "https://127.0.0.1/",
        "127.0.0.1:3000",
        "http://",
        "http://user@127.0.0.1/",
        "http://127.0.0.1:port/",
        "http://127.0.0.1:0/",
        "http://127.0.0.1/a path",
    ] {
        let error = from_a_hook(move |helpers| helpers.http_status(url, None)).unwrap_err().to_string();
        assert!(error.starts_with("berth.http_status takes "), "{url}: {error}");
        assert!(error.contains(url), "{url}: {error}");
    }
    let error = from_a_hook(move |helpers| helpers.http_status("http://127.0.0.1/", zero)).unwrap_err();
    assert!(error.to_string().starts_with("berth.http_status takes "), "{error}");

    for (host, port, timeout) in [("", 80, None), ("127.0.0.1", 0, None), ("127.0.0.1", 80, zero)] {
        let error = from_a_hook(move |helpers| helpers.listens(host, port, timeout)).unwrap_err();
        assert!(error.to_string().starts_with("berth.listens takes "), "{error}");
    }
}
