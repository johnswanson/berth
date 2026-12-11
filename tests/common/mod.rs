//! Helpers for tests that start real processes.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// Polls `condition` until it holds. Panics with `what` after 10 seconds.
pub fn wait_for(what: &str, mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !condition() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// True when a process with this pid exists and is not a zombie.
pub fn alive(pid: u32) -> bool {
    match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        // The state is the first field after the parenthesized command name.
        Ok(stat) => !stat
            .rsplit_once(')')
            .is_some_and(|(_, rest)| rest.trim_start().starts_with('Z')),
        Err(_) => false,
    }
}

/// Waits for `path` to hold a pid, and returns the pid.
pub fn pid_from_file(path: &Path) -> u32 {
    let mut pid = None;
    wait_for(&format!("a pid in {}", path.display()), || {
        pid = std::fs::read_to_string(path)
            .ok()
            .filter(|text| text.ends_with('\n'))
            .and_then(|text| text.trim().parse().ok());
        pid.is_some()
    });
    pid.unwrap()
}

pub fn argv(words: &[&str]) -> Vec<String> {
    words.iter().map(|word| word.to_string()).collect()
}

/// A shell command line as an argument vector.
pub fn sh(script: &str) -> Vec<String> {
    argv(&["sh", "-c", script])
}

/// An environment with only what a shell command needs: a `PATH`.
pub fn plain_env() -> BTreeMap<String, String> {
    BTreeMap::from([("PATH".to_string(), std::env::var("PATH").unwrap())])
}

/// A process that the test itself started, outside any instance. It is killed
/// by pid when the value is dropped.
pub struct Bystander(Child);

impl Bystander {
    /// Starts `sleep 30` in `cwd`, with the test's own environment.
    pub fn in_dir(cwd: &Path) -> Bystander {
        Bystander(
            Command::new("sleep")
                .arg("30")
                .current_dir(cwd)
                .stdin(Stdio::null())
                .spawn()
                .unwrap(),
        )
    }

    pub fn pid(&self) -> u32 {
        self.0.id()
    }
}

impl Drop for Bystander {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
