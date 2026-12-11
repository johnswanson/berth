//! Container components, through the engine's entry point: a Lua file of a
//! temporary user directory builds each component with
//! `berth.container_component`, and a fake container program records every
//! command and keeps the containers in memory. No test here runs Docker.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use berth::container::{Output, Runner};
use berth::containment::{Containment, Member, MemoryCoverage, Start};
use berth::{Clock, Error, Invocation};

/// A containment that starts nothing and has no members.
struct NoProcesses;

impl Containment for NoProcesses {
    fn start(&self, start: &Start) -> Result<u32, Error> {
        panic!("a container component started the process {:?}", start.command)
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

/// A clock on which a sleep passes at once.
#[derive(Default)]
struct Instant {
    now: RefCell<Duration>,
}

impl Clock for Instant {
    fn now(&self) -> Duration {
        *self.now.borrow()
    }
    fn sleep(&self, duration: Duration) {
        *self.now.borrow_mut() += duration;
    }
}

/// A container of the fake container program.
struct Container {
    id: String,
    labels: BTreeMap<String, String>,
    image: String,
    running: bool,
}

/// A container program that keeps its containers in memory. It records every
/// command that it is asked to run, as one line.
#[derive(Default)]
struct FakeDocker {
    commands: RefCell<Vec<String>>,
    containers: RefCell<Vec<Container>>,
    /// The images that need no download.
    images: RefCell<Vec<String>>,
    /// How many more times a command that runs in a container fails.
    exec_failures: RefCell<u32>,
    /// What `logs` prints for every container.
    log: RefCell<Vec<String>>,
}

fn output(success: bool, stdout: &str) -> Result<Output, Error> {
    let stderr = if success { "" } else { "the fake container program refused\n" };
    Ok(Output { success, stdout: stdout.to_string(), stderr: stderr.to_string() })
}

/// The values of the option `option` in `words`.
fn values<'a>(words: &[&'a str], option: &str) -> Vec<&'a str> {
    words.windows(2).filter(|pair| pair[0] == option).map(|pair| pair[1]).collect()
}

impl Runner for FakeDocker {
    fn run(&self, command: &[String]) -> Result<Output, Error> {
        self.commands.borrow_mut().push(command.join(" "));
        let words: Vec<&str> = command.iter().map(String::as_str).collect();
        let last = *words.last().unwrap();
        let mut containers = self.containers.borrow_mut();
        match words[1] {
            "ps" => {
                let filters: Vec<(&str, &str)> = values(&words, "--filter")
                    .into_iter()
                    .map(|filter| filter.strip_prefix("label=").unwrap().split_once('=').unwrap())
                    .collect();
                let lines: String = containers
                    .iter()
                    .filter(|container| {
                        filters
                            .iter()
                            .all(|(label, value)| container.labels.get(*label).map(String::as_str) == Some(*value))
                    })
                    .map(|container| {
                        let state = if container.running { "running" } else { "exited" };
                        format!("{}\t{state}\t{}\n", container.id, container.image)
                    })
                    .collect();
                output(true, &lines)
            }
            "inspect" => match containers.iter().find(|container| container.id == last) {
                Some(container) => {
                    output(true, &format!("{}\n", serde_json::to_string(&container.labels).unwrap()))
                }
                None => output(false, ""),
            },
            "image" => output(self.images.borrow().iter().any(|image| image == last), ""),
            "pull" => {
                self.images.borrow_mut().push(last.to_string());
                output(true, "")
            }
            "create" => {
                let labels = values(&words, "--label")
                    .into_iter()
                    .map(|label| label.split_once('=').unwrap())
                    .map(|(label, value)| (label.to_string(), value.to_string()))
                    .collect();
                let id = format!("c{}", containers.len() + 1);
                containers.push(Container { id: id.clone(), labels, image: last.to_string(), running: false });
                output(true, &format!("{id}\n"))
            }
            "start" | "stop" => match containers.iter_mut().find(|container| container.id == last) {
                Some(container) => {
                    container.running = words[1] == "start";
                    output(true, "")
                }
                None => output(false, ""),
            },
            "rm" => {
                containers.retain(|container| container.id != last);
                output(true, "")
            }
            "exec" => {
                let mut failures = self.exec_failures.borrow_mut();
                let fails = *failures > 0;
                *failures = failures.saturating_sub(1);
                output(!fails, "")
            }
            other => panic!("the fake container program has no command {other:?}"),
        }
    }

    fn stream(
        &self,
        command: &[String],
        line: &mut dyn FnMut(&str) -> Result<(), Error>,
    ) -> Result<bool, Error> {
        self.commands.borrow_mut().push(command.join(" "));
        assert_eq!(command[1], "logs", "only logs is streamed");
        for text in self.log.borrow().iter() {
            line(text)?;
        }
        Ok(true)
    }
}

/// A temporary worktree, a temporary configuration home, and a fake
/// container program that has every image.
struct Fixture {
    worktree: tempfile::TempDir,
    config_home: tempfile::TempDir,
    docker: FakeDocker,
    clock: Instant,
}

/// A PostgreSQL container, as a component file defines it.
const POSTGRES: &str = r#"
return berth.container_component({
  name = "postgres",
  image = "postgres",
  version = "17",
  ports = { port = 5432 },
  env = { POSTGRES_USER = "metabase", POSTGRES_PASSWORD = "password" },
  ready = { exec = { "pg_isready", "-U", "metabase" } },
})
"#;

impl Fixture {
    /// A fixture whose user directory has the one component file `source`.
    fn new(source: &str) -> Fixture {
        let fixture = Fixture {
            worktree: tempfile::tempdir().unwrap(),
            config_home: tempfile::tempdir().unwrap(),
            docker: FakeDocker::default(),
            clock: Instant::default(),
        };
        fixture.write("config.toml", "components = [\"containers.lua\"]\n");
        fixture.write("containers.lua", source);
        for image in ["postgres:16", "postgres:17", "mysql:8.4"] {
            fixture.docker.images.borrow_mut().push(image.to_string());
        }
        fixture
    }

    /// Writes the file `name` of the user directory.
    fn write(&self, name: &str, content: &str) {
        let user_dir = self.config_home.path().join("berth");
        std::fs::create_dir_all(&user_dir).unwrap();
        std::fs::write(user_dir.join(name), content).unwrap();
    }

    fn root(&self) -> PathBuf {
        self.worktree.path().canonicalize().unwrap()
    }

    fn identity(&self) -> String {
        berth::identity_for_root(&self.root())
    }

    /// The number that the instance gave the port `label` of `component`.
    fn port(&self, component: &str, label: &str) -> u16 {
        let file = self.root().join(".berth/ports.json");
        let ports: serde_json::Value = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
        ports[component][label]["port"].as_u64().unwrap() as u16
    }

    /// The commands that the container program ran since the last call of
    /// this function.
    fn commands(&self) -> Vec<String> {
        self.docker.commands.take()
    }

    /// Runs berth in the worktree, and returns what it printed.
    fn try_run(&self, args: &[&str]) -> (String, Result<(), Error>) {
        let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        let env = BTreeMap::from([(
            "XDG_CONFIG_HOME".to_string(),
            self.config_home.path().to_str().unwrap().to_string(),
        )]);
        let mut out = Vec::new();
        let result = berth::run_with_containers(
            Invocation {
                args: &args,
                root: Some(self.worktree.path()),
                components: &[],
                env: &env,
                containment: &NoProcesses,
                out: &mut out,
            },
            &self.clock,
            &|_| true,
            &self.docker,
        );
        (String::from_utf8(out).unwrap(), result)
    }

    fn run(&self, args: &[&str]) -> String {
        let (out, result) = self.try_run(args);
        result.unwrap_or_else(|error| panic!("berth {args:?} failed: {error}"));
        out
    }

    /// The message of the failure of `berth ARGS`.
    fn error(&self, args: &[&str]) -> String {
        let (_, result) = self.try_run(args);
        result.expect_err("the command should fail").to_string()
    }
}

#[test]
fn up_creates_a_labeled_container_on_loopback_ports_and_starts_it() {
    let fixture = Fixture::new(POSTGRES);

    let out = fixture.run(&["up", "--with", "postgres"]);

    assert_eq!(out, "postgres: started\n");
    let identity = fixture.identity();
    let port = fixture.port("postgres", "port");
    let find = format!(
        "docker ps --all --no-trunc --filter label=berth.identity={identity} --filter \
         label=berth.component=postgres --format {{{{.ID}}}}\t{{{{.State}}}}\t{{{{.Image}}}}"
    );
    let create = format!(
        "docker create --name berth-{identity}-postgres --label berth.identity={identity} --label \
         berth.component=postgres --label berth.image=postgres --label berth.version=17 --label \
         berth.requested=17 --label berth.ports=port={port}:5432 --publish \
         127.0.0.1:{port}:5432 --env POSTGRES_PASSWORD=password --env POSTGRES_USER=metabase \
         postgres:17"
    );
    let commands = fixture.commands();
    assert!(commands.contains(&find), "{commands:#?}");
    let from_create: Vec<&str> = commands
        .iter()
        .map(String::as_str)
        .skip_while(|command| !command.starts_with("docker create"))
        .collect();
    assert_eq!(from_create, [create.as_str(), "docker start c1"], "{commands:#?}");
}
