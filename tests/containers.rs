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
    /// The day on which the end-of-life data of `tests/data` was fetched.
    fn today(&self) -> String {
        "2026-12-11".to_string()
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
    /// What an HTTP GET of each URL returns. Another URL answers 404.
    pages: RefCell<BTreeMap<String, String>>,
    /// The images that the registry has.
    registry: RefCell<Vec<String>>,
    /// Whether the machine is without a network.
    offline: RefCell<bool>,
    /// Whether the registry refuses every question.
    registry_down: RefCell<bool>,
}

/// What a command that failed returns, with `stderr` as what it wrote to its
/// errors.
fn failure(stderr: &str) -> Result<Output, Error> {
    Ok(Output { success: false, stdout: String::new(), stderr: format!("{stderr}\n") })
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
        if words[0] == "curl" {
            if *self.offline.borrow() {
                return failure("curl: (6) Could not resolve host: endoflife.date");
            }
            return match self.pages.borrow().get(last) {
                Some(page) => output(true, page),
                None => failure("curl: (22) The requested URL returned error: 404"),
            };
        }
        let mut containers = self.containers.borrow_mut();
        match words[1] {
            "manifest" => {
                if *self.offline.borrow() {
                    return failure("dial tcp: lookup registry-1.docker.io: no such host");
                }
                if *self.registry_down.borrow() {
                    return failure("toomanyrequests: You have reached your pull rate limit");
                }
                if self.registry.borrow().iter().any(|image| image == last) {
                    output(true, "{}\n")
                } else {
                    failure(&format!("no such manifest: docker.io/library/{last}"))
                }
            }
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
        for (product, data) in [
            ("postgresql", include_str!("data/postgresql.json")),
            ("mysql", include_str!("data/mysql.json")),
        ] {
            let url = format!("https://endoflife.date/api/{product}.json");
            fixture.docker.pages.borrow_mut().insert(url, data.to_string());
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
        let result = berth::run(Invocation {
            args: &args,
            root: Some(self.worktree.path()),
            components: &[],
            env: &env,
            containment: &NoProcesses,
            out: &mut out,
            machine: berth::Machine {
                clock: Some(&self.clock),
                port_is_free: Some(&|_| true),
                containers: Some(&self.docker),
            },
        });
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
         berth.requested=17 --label berth.ports=port={port}:5432 --label \
         berth.ready={{\"exec\":[\"pg_isready\",\"-U\",\"metabase\"]}} --publish \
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

#[test]
fn stop_keeps_the_container_and_the_next_up_starts_it_again() {
    let fixture = Fixture::new(POSTGRES);
    fixture.run(&["up", "--with", "postgres"]);
    fixture.commands();

    fixture.run(&["stop"]);

    let commands = fixture.commands();
    assert!(commands.contains(&"docker stop c1".to_string()), "{commands:#?}");
    assert!(!commands.iter().any(|command| command.starts_with("docker rm")), "{commands:#?}");

    let out = fixture.run(&["up"]);

    assert!(out.ends_with("postgres: started\n"), "{out}");
    let commands = fixture.commands();
    assert!(commands.contains(&"docker start c1".to_string()), "{commands:#?}");
    assert!(!commands.iter().any(|command| command.starts_with("docker create")), "{commands:#?}");
}

#[test]
fn down_removes_the_container_with_its_data() {
    let fixture = Fixture::new(POSTGRES);
    fixture.run(&["up", "--with", "postgres"]);
    fixture.commands();

    fixture.run(&["down"]);

    let commands = fixture.commands();
    assert!(commands.contains(&"docker rm --force --volumes c1".to_string()), "{commands:#?}");
    assert!(fixture.docker.containers.borrow().is_empty());
}

#[test]
fn down_removes_the_container_of_a_stopped_instance_whose_directory_is_gone() {
    let fixture = Fixture::new(POSTGRES);
    fixture.run(&["up", "--with", "postgres"]);
    fixture.run(&["stop"]);
    std::fs::remove_dir_all(fixture.root().join(".berth")).unwrap();

    fixture.run(&["down"]);

    assert!(fixture.docker.containers.borrow().is_empty());
}

#[test]
fn a_component_that_is_turned_off_has_its_container_stopped_and_kept() {
    let fixture = Fixture::new(POSTGRES);
    fixture.run(&["up", "--with", "postgres"]);
    fixture.commands();

    let out = fixture.run(&["up", "--without", "postgres"]);

    assert_eq!(out, "postgres: stopped\n");
    let containers = fixture.docker.containers.borrow();
    assert_eq!(containers.len(), 1);
    assert!(!containers[0].running);
}

#[test]
fn the_version_of_the_with_entry_is_the_version_of_the_image() {
    let fixture = Fixture::new(POSTGRES);

    fixture.run(&["up", "--with", "postgres:16"]);

    let containers = fixture.docker.containers.borrow();
    assert_eq!(containers[0].image, "postgres:16");
    assert_eq!(containers[0].labels["berth.version"], "16");
    assert_eq!(containers[0].labels["berth.requested"], "16");
}

#[test]
fn a_later_up_keeps_the_container_and_its_version() {
    let fixture = Fixture::new(POSTGRES);
    fixture.run(&["up", "--with", "postgres:16"]);
    fixture.run(&["stop"]);
    fixture.commands();

    fixture.run(&["up"]);

    let commands = fixture.commands();
    assert!(!commands.iter().any(|command| command.starts_with("docker create")), "{commands:#?}");
    let containers = fixture.docker.containers.borrow();
    assert_eq!(containers.len(), 1);
    assert_eq!(containers[0].labels["berth.version"], "16");
    assert!(containers[0].running);
}

/// Asserts that `berth ARGS` fails, tells the developer to run `down`, and
/// has the container program change nothing.
fn assert_refused(fixture: &Fixture, args: &[&str], difference: &str) {
    fixture.commands();
    let error = fixture.error(args);
    assert!(error.contains(difference), "{error}");
    assert!(error.contains("run berth down"), "{error}");
    let commands = fixture.commands();
    let changes: Vec<&String> = commands
        .iter()
        .filter(|command| !command.starts_with("docker ps") && !command.starts_with("docker inspect"))
        .collect();
    assert!(changes.is_empty(), "{changes:#?}");
}

#[test]
fn up_refuses_to_change_the_version_of_a_container_that_exists() {
    let fixture = Fixture::new(POSTGRES);
    fixture.run(&["up", "--with", "postgres:16"]);

    assert_refused(
        &fixture,
        &["up", "--with", "postgres:17"],
        "component postgres: its container was created with the version 16, and this run asks \
         for the version 17",
    );

    assert!(fixture.docker.containers.borrow()[0].running, "the refusal stopped the container");
}

#[test]
fn up_refuses_to_change_the_image_of_a_container_that_exists() {
    let fixture = Fixture::new(POSTGRES);
    fixture.run(&["up", "--with", "postgres"]);
    fixture.write("containers.lua", &POSTGRES.replace("image = \"postgres\"", "image = \"mysql\""));

    assert_refused(
        &fixture,
        &["up"],
        "component postgres: its container was created with the image postgres, and this run \
         asks for the image mysql",
    );
}

#[test]
fn up_refuses_to_change_a_port_of_a_container_that_exists() {
    let fixture = Fixture::new(POSTGRES);
    fixture.run(&["up", "--with", "postgres"]);
    let port = fixture.port("postgres", "port");
    let file = fixture.root().join(".berth/ports.json");
    let saved = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, saved.replace(&port.to_string(), &(port + 1).to_string())).unwrap();

    assert_refused(
        &fixture,
        &["up"],
        &format!(
            "component postgres: its container was created with the ports port={port}:5432, and \
             this run gives it the ports port={}:5432",
            port + 1
        ),
    );
}

#[test]
fn up_says_that_it_downloads_an_image_that_the_machine_lacks() {
    let fixture = Fixture::new(POSTGRES);
    fixture.docker.images.borrow_mut().clear();

    let out = fixture.run(&["up", "--with", "postgres"]);

    assert_eq!(out, "postgres: downloading the image postgres:17\npostgres: started\n");
    let commands = fixture.commands();
    let pull = commands.iter().position(|command| command == "docker pull --quiet postgres:17");
    let create = commands.iter().position(|command| command.starts_with("docker create"));
    assert!(pull.is_some() && pull < create, "{commands:#?}");
}

#[test]
fn up_downloads_nothing_when_the_machine_has_the_image() {
    let fixture = Fixture::new(POSTGRES);

    let out = fixture.run(&["up", "--with", "postgres"]);

    assert_eq!(out, "postgres: started\n");
    let commands = fixture.commands();
    assert!(commands.contains(&"docker image inspect --format {{.Id}} postgres:17".to_string()));
    assert!(!commands.iter().any(|command| command.starts_with("docker pull")), "{commands:#?}");
}

#[test]
fn logs_prints_the_output_of_the_container() {
    let fixture = Fixture::new(POSTGRES);
    fixture.run(&["up", "--with", "postgres"]);
    *fixture.docker.log.borrow_mut() = vec!["starting\n".to_string(), "ready to accept\n".to_string()];
    fixture.commands();

    let out = fixture.run(&["logs", "postgres", "--tail", "5"]);

    assert_eq!(out, "starting\nready to accept\n");
    assert_eq!(fixture.commands().last().unwrap(), "docker logs --tail 5 c1");

    fixture.run(&["logs", "postgres", "--follow"]);

    assert_eq!(fixture.commands().last().unwrap(), "docker logs --tail 200 --follow c1");
}

#[test]
fn logs_fails_for_a_component_whose_container_was_never_created() {
    let fixture = Fixture::new(POSTGRES);

    assert_eq!(
        fixture.error(&["logs", "postgres"]),
        "logs postgres: the component postgres has no container, because it has not been started"
    );
}

#[test]
fn status_says_whether_the_container_runs_and_is_ready() {
    let fixture = Fixture::new(POSTGRES);
    fixture.run(&["up", "--with", "postgres"]);
    let port = fixture.port("postgres", "port");

    *fixture.docker.exec_failures.borrow_mut() = 1;
    let out = fixture.run(&["status"]);
    assert!(out.contains("postgres: running, not ready\n"), "{out}");
    assert!(out.contains("image: postgres:17\n"), "{out}");
    assert!(fixture.commands().contains(&"docker exec c1 pg_isready -U metabase".to_string()));

    let out = fixture.run(&["status"]);
    assert!(out.contains("postgres: running, ready\n"), "{out}");
    assert!(out.contains(&format!("port port: {port} (assigned)\n")), "{out}");

    fixture.run(&["stop"]);
    let out = fixture.run(&["status"]);
    assert!(out.contains("postgres: stopped\n"), "{out}");
}

#[test]
fn up_with_wait_returns_once_the_command_in_the_container_succeeds() {
    let fixture = Fixture::new(POSTGRES);
    *fixture.docker.exec_failures.borrow_mut() = 3;

    fixture.run(&["up", "--with", "postgres", "--wait"]);

    let commands = fixture.commands();
    let checks = commands.iter().filter(|command| command.starts_with("docker exec c1")).count();
    assert_eq!(checks, 4, "{commands:#?}");
}

/// Saves `port` as the number of the port `label` of `component`, before
/// the first `up`.
fn save_port(fixture: &Fixture, component: &str, label: &str, port: u16) {
    std::fs::create_dir_all(fixture.root().join(".berth")).unwrap();
    std::fs::write(
        fixture.root().join(".berth/ports.json"),
        format!(
            r#"{{"{component}": {{"{label}": {{"port": {port}, "source": "assigned", "in_use": true}}}}}}"#
        ),
    )
    .unwrap();
}

/// A port of the machine that nothing listens on.
fn closed_port() -> u16 {
    let free = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    free.local_addr().unwrap().port()
}

#[test]
fn a_container_with_a_tcp_check_is_ready_once_its_port_accepts_a_connection() {
    let fixture = Fixture::new(
        r#"
        return berth.container_component({
          name = "mail",
          image = "maildev/maildev",
          version = "2.2.1",
          ports = { smtp = 1025 },
          ready = { tcp = "smtp" },
        })
        "#,
    );
    let port = closed_port();
    save_port(&fixture, "mail", "smtp", port);
    fixture.docker.images.borrow_mut().push("maildev/maildev:2.2.1".to_string());
    fixture.run(&["up", "--with", "mail"]);
    assert_eq!(fixture.port("mail", "smtp"), port);

    let out = fixture.run(&["status"]);
    assert!(out.contains("mail: running, not ready\n"), "{out}");

    let _listener = std::net::TcpListener::bind(("127.0.0.1", port)).unwrap();
    let out = fixture.run(&["status"]);
    assert!(out.contains("mail: running, ready\n"), "{out}");
}

/// A component with its own hooks, whose ready hook passes a definition that
/// holds only the name. `READY` stands for the `ready` field of the
/// definition that the start hook creates the container from.
const NAME_ONLY_READY: &str = r#"
local definition = {
  name = "db",
  image = "postgres",
  version = "17",
  ports = { port = 5432 },
  ready = READY,
}
return {
  name = "db",
  ports = { "port" },
  start = function(context)
    return berth.container_start(definition, context)
  end,
  stop = function(context)
    berth.container_stop({ name = "db" }, context)
  end,
  status = function(context)
    return berth.container_status({ name = "db" }, context)
  end,
  ready = function(context)
    return berth.container_ready({ name = "db" }, context)
  end,
}
"#;

#[test]
fn a_definition_with_only_the_name_runs_the_checks_that_the_container_was_created_with() {
    let ready = r#"{ exec = { "pg_isready", "-U", "metabase" }, tcp = "port" }"#;
    let fixture = Fixture::new(&NAME_ONLY_READY.replace("READY", ready));
    let port = closed_port();
    save_port(&fixture, "db", "port", port);
    fixture.run(&["up"]);
    assert_eq!(fixture.port("db", "port"), port);
    fixture.commands();

    *fixture.docker.exec_failures.borrow_mut() = 1;
    let out = fixture.run(&["status"]);
    assert!(out.contains("db: running, not ready\n"), "{out}");
    let commands = fixture.commands();
    assert!(commands.contains(&"docker exec c1 pg_isready -U metabase".to_string()), "{commands:#?}");

    // The command now succeeds, and nothing listens on the port.
    let out = fixture.run(&["status"]);
    assert!(out.contains("db: running, not ready\n"), "{out}");

    let _listener = std::net::TcpListener::bind(("127.0.0.1", port)).unwrap();
    let out = fixture.run(&["status"]);
    assert!(out.contains("db: running, ready\n"), "{out}");
}

/// The commands that ran in a container, of `commands`.
fn execs(commands: &[String]) -> Vec<&str> {
    commands.iter().map(String::as_str).filter(|command| command.starts_with("docker exec")).collect()
}

#[test]
fn the_ready_field_of_a_definition_wins_over_the_check_that_the_container_was_created_with() {
    let fixture = Fixture::new(POSTGRES);
    fixture.run(&["up", "--with", "postgres"]);
    fixture.commands();

    fixture.write("containers.lua", &POSTGRES.replace(r#""pg_isready", "-U", "metabase""#, r#""psql", "-c", "select 1""#));
    let out = fixture.run(&["status"]);

    assert!(out.contains("postgres: running, ready\n"), "{out}");
    assert_eq!(execs(&fixture.commands()), ["docker exec c1 psql -c select 1"]);

    // A definition whose ready field is empty has no check.
    fixture.write("containers.lua", &POSTGRES.replace(r#"{ exec = { "pg_isready", "-U", "metabase" } }"#, "{}"));
    let out = fixture.run(&["status"]);

    assert!(out.contains("postgres: running, ready\n"), "{out}");
    assert_eq!(execs(&fixture.commands()), [] as [&str; 0]);
}

#[test]
fn a_definition_without_a_ready_field_runs_the_check_that_the_container_was_created_with() {
    let fixture = Fixture::new(POSTGRES);
    fixture.run(&["up", "--with", "postgres"]);
    fixture.commands();

    fixture.write(
        "containers.lua",
        &POSTGRES.replace(r#"ready = { exec = { "pg_isready", "-U", "metabase" } },"#, ""),
    );
    fixture.run(&["status"]);

    assert_eq!(execs(&fixture.commands()), ["docker exec c1 pg_isready -U metabase"]);
}

#[test]
fn up_keeps_a_container_whose_definition_has_another_ready_check() {
    let fixture = Fixture::new(POSTGRES);
    fixture.run(&["up", "--with", "postgres"]);

    fixture.write("containers.lua", &POSTGRES.replace(r#"exec = { "pg_isready", "-U", "metabase" }"#, r#"tcp = "port""#));
    let out = fixture.run(&["up"]);

    assert!(out.ends_with("postgres: unchanged\n"), "{out}");
    // A start of the container that exists compares it with the definition too.
    fixture.run(&["stop"]);
    let out = fixture.run(&["up"]);
    assert!(out.ends_with("postgres: started\n"), "{out}");
    assert_eq!(fixture.docker.containers.borrow().len(), 1);
    assert_eq!(
        fixture.docker.containers.borrow()[0].labels["berth.ready"],
        r#"{"exec":["pg_isready","-U","metabase"]}"#
    );
}

#[test]
fn a_container_without_a_recorded_check_is_ready_while_it_runs() {
    let ready = r#"{ exec = { "pg_isready" } }"#;
    let fixture = Fixture::new(&NAME_ONLY_READY.replace("READY", ready));
    fixture.run(&["up"]);
    // A container that an earlier berth created has no label for the check.
    fixture.docker.containers.borrow_mut()[0].labels.remove("berth.ready").unwrap();
    fixture.commands();
    *fixture.docker.exec_failures.borrow_mut() = 1;

    let out = fixture.run(&["status"]);

    assert!(out.contains("db: running, ready\n"), "{out}");
    assert_eq!(execs(&fixture.commands()), [] as [&str; 0]);
}

#[test]
fn a_container_whose_recorded_check_cannot_be_read_is_ready_while_it_runs() {
    let ready = r#"{ exec = { "pg_isready" } }"#;
    let fixture = Fixture::new(&NAME_ONLY_READY.replace("READY", ready));
    fixture.run(&["up"]);
    // Text that is not JSON, JSON that is not a record, a check of the wrong
    // form, and a check that the field "ready" does not have.
    for label in ["pg_isready", "7", r#"{"exec":"pg_isready"}"#, r#"{"exec":["pg_isready"],"http":"/"}"#] {
        let recorded = fixture.docker.containers.borrow_mut()[0].labels.insert("berth.ready".into(), label.into());
        assert!(recorded.is_some());
        fixture.commands();
        *fixture.docker.exec_failures.borrow_mut() = 1;

        let out = fixture.run(&["status"]);

        assert!(out.contains("db: running, ready\n"), "{label}: {out}");
        assert_eq!(execs(&fixture.commands()), [] as [&str; 0], "{label}");
    }
}

#[test]
fn a_ready_hook_fails_for_a_definition_whose_ready_field_is_wrong() {
    let source = NAME_ONLY_READY
        .replace("READY", "{}")
        .replace(r#"berth.container_ready({ name = "db" }, context)"#, r#"berth.container_ready({ name = "db", ready = { exec = "pg_isready" } }, context)"#);
    let fixture = Fixture::new(&source);
    fixture.run(&["up"]);

    let out = fixture.run(&["status"]);

    assert!(
        out.contains(
            "container db: the field \"ready\" must be a record with \"exec\", a command to run in \
             the container, which is a list of the program and its arguments, or \"tcp\", the \
             label of a port of the container, or both"
        ),
        "{out}"
    );
}

#[test]
fn a_ready_check_fails_when_the_container_no_longer_runs() {
    let fixture = Fixture::new(POSTGRES);
    fixture.run(&["up", "--with", "postgres"]);
    fixture.docker.containers.borrow_mut()[0].running = false;
    // A second container component, which comes after the first, makes `up`
    // wait for the first.
    fixture.write(
        "containers.lua",
        &format!(
            r#"
            local postgres = (function() {POSTGRES} end)()
            postgres.status = function() return {{ state = "running" }} end
            local later = berth.container_component({{ name = "later", image = "mysql", version = "8.4" }})
            later.after = {{ "postgres" }}
            return {{ postgres, later }}
            "#
        ),
    );

    assert_eq!(
        fixture.error(&["up", "--with", "later"]),
        "component postgres: its container is not running (berth logs postgres prints what the \
         container wrote)"
    );
}

#[test]
fn restart_stops_and_starts_the_container() {
    let fixture = Fixture::new(POSTGRES);
    fixture.run(&["up", "--with", "postgres"]);
    fixture.commands();

    fixture.run(&["restart", "postgres"]);

    let commands = fixture.commands();
    let changes: Vec<&str> = commands
        .iter()
        .map(String::as_str)
        .filter(|command| command.starts_with("docker stop") || command.starts_with("docker start"))
        .collect();
    assert_eq!(changes, ["docker stop c1", "docker start c1"], "{commands:#?}");
}

#[test]
fn a_change_of_another_option_leaves_a_running_container_alone() {
    let fixture = Fixture::new(&format!(
        r#"
        local postgres = (function() {POSTGRES} end)()
        postgres.options = {{ {{ name = "edition", default = "oss" }} }}
        return postgres
        "#
    ));
    fixture.run(&["up", "--with", "postgres"]);

    let out = fixture.run(&["up", "--edition", "ee"]);

    assert!(out.ends_with("postgres: unchanged\n"), "{out}");
}

#[test]
fn the_config_file_names_another_container_program() {
    let fixture = Fixture::new(POSTGRES);
    fixture.write(
        "config.toml",
        "components = [\"containers.lua\"]\ncontainer_program = \"podman\"\n",
    );

    fixture.run(&["up", "--with", "postgres"]);

    let commands = fixture.commands();
    assert!(commands.iter().all(|command| command.starts_with("podman ")), "{commands:#?}");
    assert!(commands.contains(&"podman start c1".to_string()), "{commands:#?}");
}

#[test]
fn a_file_can_write_its_own_hooks_with_a_definition_that_it_computes() {
    let fixture = Fixture::new(
        r#"
        local function definition(settings)
          local engine, version = string.match(settings.options["app-db"], "^(%w+):(.+)$")
          return { name = "app-db", image = engine, version = version, ports = { port = 3306 } }
        end
        return {
          name = "app-db",
          ports = { "port" },
          options = { { name = "app-db", default = "mysql:8.4" } },
          configure = function(settings)
            berth.container_check(definition(settings), settings)
            return settings
          end,
          start = function(context)
            return berth.container_start(definition(context.settings), context)
          end,
          stop = function(context)
            berth.container_stop({ name = "app-db" }, context)
          end,
          status = function(context)
            return berth.container_status({ name = "app-db" }, context)
          end,
        }
        "#,
    );

    fixture.run(&["up"]);

    assert_eq!(fixture.docker.containers.borrow()[0].image, "mysql:8.4");
    let error = fixture.error(&["up", "--app-db", "postgres:17"]);
    assert!(error.contains("was created with the image mysql, and this run asks for the image postgres"), "{error}");

    fixture.run(&["down"]);
    assert!(fixture.docker.containers.borrow().is_empty());
}

#[test]
fn a_definition_with_a_wrong_field_fails_as_the_file_loads() {
    for (definition, message) in [
        (
            r#"{ name = "postgres", version = "17" }"#,
            r#"container postgres: the field "image" must be text, such as "postgres""#,
        ),
        (
            r#"{ name = "postgres", image = "postgres", version = 17 }"#,
            r#"container postgres: the field "version" must be text, such as "17""#,
        ),
        (
            r#"{ name = "postgres", image = "postgres", version = "17", port = 5432 }"#,
            "container postgres: unknown field \"port\" (the fields are: name, image, version, \
             end_of_life, ports, env, command, ready)",
        ),
        (
            r#"{ name = "postgres", image = "postgres", version = "17", ready = { tcp = "port" } }"#,
            "container postgres: the field \"ready\" names the port \"port\", and the field \
             \"ports\" has no such label",
        ),
    ] {
        let fixture = Fixture::new(&format!("return berth.container_component({definition})"));
        let file = fixture.config_home.path().join("berth/containers.lua");
        assert_eq!(fixture.error(&["up"]), format!("{}: {message}", file.display()));
    }
}

#[test]
fn a_definition_names_the_product_of_its_end_of_life_data() {
    let fixture = Fixture::new(&POSTGRES.replace("version = \"17\",", "version = \"17\", end_of_life = \"postgresql\","));

    assert_eq!(fixture.run(&["up", "--with", "postgres"]), "postgres: started\n");
}

/// The machine's runner, which `berth::run` uses unless it is given another, runs the
/// container program as a process. The program here is a shell script that
/// stands in for Docker.
#[test]
fn the_container_program_runs_as_a_process_and_its_logs_are_streamed() {
    use std::os::unix::fs::PermissionsExt;

    let fixture = Fixture::new(POSTGRES);
    let scratch = tempfile::tempdir().unwrap();
    let program = scratch.path().join("containers");
    let (record, listing) = (scratch.path().join("record"), scratch.path().join("listing"));
    let script = format!(
        r#"#!/bin/sh
echo "$*" >> {record}
case "$1" in
  ps) if [ -e {listing} ]; then read -r line < {listing}; echo "$line"; fi ;;
  create) printf 'abc\tcreated\tpostgres:17\n' > {listing}; echo warning >&2; echo abc ;;
  start) printf 'abc\trunning\tpostgres:17\n' > {listing} ;;
  logs) echo "to the output"; echo "to the errors" >&2 ;;
esac
"#,
        record = record.display(),
        listing = listing.display(),
    );
    std::fs::write(&program, script).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    fixture.write(
        "config.toml",
        &format!("components = [\"containers.lua\"]\ncontainer_program = \"{}\"\n", program.display()),
    );
    let run = |args: &[&str]| {
        let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        let env = BTreeMap::from([(
            "XDG_CONFIG_HOME".to_string(),
            fixture.config_home.path().to_str().unwrap().to_string(),
        )]);
        let mut out = Vec::new();
        berth::run(Invocation {
            args: &args,
            root: Some(fixture.worktree.path()),
            components: &[],
            env: &env,
            containment: &NoProcesses,
            out: &mut out,
            machine: berth::Machine {
                clock: Some(&fixture.clock),
                port_is_free: Some(&|_| true),
                ..Default::default()
            },
        })
        .unwrap();
        String::from_utf8(out).unwrap()
    };

    assert_eq!(run(&["up", "--with", "postgres"]), "postgres: started\n");
    let recorded = std::fs::read_to_string(&record).unwrap();
    assert!(recorded.ends_with("postgres:17\nstart abc\n"), "{recorded}");

    assert_eq!(run(&["logs", "postgres"]), "to the output\nto the errors\n");
}

#[test]
fn a_container_program_that_is_not_installed_is_named_in_the_error() {
    let fixture = Fixture::new(POSTGRES);
    fixture.write(
        "config.toml",
        "components = [\"containers.lua\"]\ncontainer_program = \"/nonexistent/docker\"\n",
    );
    let args = ["up".to_string(), "--with".to_string(), "postgres".to_string()];
    let env = BTreeMap::from([(
        "XDG_CONFIG_HOME".to_string(),
        fixture.config_home.path().to_str().unwrap().to_string(),
    )]);
    let result = berth::run(Invocation {
        args: &args,
        root: Some(fixture.worktree.path()),
        components: &[],
        env: &env,
        containment: &NoProcesses,
        out: &mut Vec::new(),
        machine: berth::Machine {
            clock: Some(&fixture.clock),
            port_is_free: Some(&|_| true),
            ..Default::default()
        },
    });

    let error = result.unwrap_err().to_string();
    assert!(error.starts_with("cannot run /nonexistent/docker: "), "{error}");
    assert!(error.contains("\"container_program\""), "{error}");
}

#[test]
fn the_command_of_a_definition_replaces_the_command_of_the_image() {
    let fixture = Fixture::new(
        r#"
        return berth.container_component({
          name = "postgres",
          image = "postgres",
          version = "17",
          command = { "postgres", "-c", "fsync=off" },
        })
        "#,
    );

    fixture.run(&["up", "--with", "postgres"]);

    let commands = fixture.commands();
    let create = commands.iter().find(|command| command.starts_with("docker create")).unwrap();
    assert!(create.ends_with(" postgres:17 postgres -c fsync=off"), "{create}");
}

/// A PostgreSQL container whose definition names its end-of-life data.
fn postgres_with_end_of_life() -> String {
    POSTGRES.replace("version = \"17\",", "version = \"17\", end_of_life = \"postgresql\",")
}

/// A MySQL container whose definition names its end-of-life data.
const MYSQL: &str = r#"
return berth.container_component({
  name = "mysql",
  image = "mysql",
  version = "8.4",
  end_of_life = "mysql",
  ports = { port = 3306 },
})
"#;

impl Fixture {
    /// Puts the images `images` in the registry.
    fn registry(&self, images: &[&str]) {
        self.docker.registry.borrow_mut().extend(images.iter().map(|image| image.to_string()));
    }
}

#[test]
fn latest_is_the_newest_supported_version_of_the_end_of_life_data() {
    let fixture = Fixture::new(&postgres_with_end_of_life());
    fixture.registry(&["postgres:19", "postgres:15"]);

    let out = fixture.run(&["up", "--with", "postgres:latest"]);

    assert_eq!(
        out,
        "postgres: latest is the version 19\n\
         postgres: downloading the image postgres:19\n\
         postgres: started\n"
    );
    let containers = fixture.docker.containers.borrow();
    assert_eq!(containers[0].image, "postgres:19");
    assert_eq!(containers[0].labels["berth.version"], "19");
    assert_eq!(containers[0].labels["berth.requested"], "latest");
}

/// The commands in `commands` that use the network to find a version.
fn lookups(commands: &[String]) -> Vec<&String> {
    let lookup = |command: &&String| command.starts_with("curl ") || command.starts_with("docker manifest");
    commands.iter().filter(lookup).collect()
}

#[test]
fn oldest_is_the_supported_version_that_was_released_first() {
    // In the data, the version 14 ended on a date before the day of the
    // test, and the versions 6.0 to 6.2 have ended without a date.
    let fixture = Fixture::new(&postgres_with_end_of_life());
    fixture.registry(&["postgres:19", "postgres:15", "postgres:14"]);

    let out = fixture.run(&["up", "--with", "postgres:oldest"]);

    assert_eq!(
        out,
        "postgres: oldest is the version 15\n\
         postgres: downloading the image postgres:15\n\
         postgres: started\n"
    );
    let containers = fixture.docker.containers.borrow();
    assert_eq!(containers[0].image, "postgres:15");
    assert_eq!(containers[0].labels["berth.version"], "15");
    assert_eq!(containers[0].labels["berth.requested"], "oldest");
}

#[test]
fn a_version_without_an_announced_end_is_supported() {
    // In the data, the newest version of MySQL, 26.10, has `"eol": false`.
    let fixture = Fixture::new(MYSQL);
    fixture.registry(&["mysql:26.10"]);

    let out = fixture.run(&["up", "--with", "mysql:latest"]);

    assert!(out.starts_with("mysql: latest is the version 26.10\n"), "{out}");
    assert_eq!(fixture.docker.containers.borrow()[0].image, "mysql:26.10");
}

#[test]
fn the_end_of_life_data_is_fetched_from_the_page_of_the_product() {
    let fixture = Fixture::new(MYSQL);

    fixture.run(&["up", "--with", "mysql:oldest"]);

    let commands = fixture.commands();
    assert_eq!(
        lookups(&commands),
        ["curl --fail --silent --show-error --location --max-time 30 https://endoflife.date/api/mysql.json"]
    );
    // The machine has the image mysql:8.4, so the registry is not asked.
    assert_eq!(fixture.docker.containers.borrow()[0].image, "mysql:8.4");
}

#[test]
fn latest_is_the_newest_supported_version_that_has_an_image() {
    let fixture = Fixture::new(&postgres_with_end_of_life());
    fixture.registry(&["postgres:18"]);

    let out = fixture.run(&["up", "--with", "postgres:latest"]);

    assert_eq!(
        out,
        "postgres: latest is the version 18 (the newer supported version 19 has no image)\n\
         postgres: downloading the image postgres:18\n\
         postgres: started\n"
    );
    let containers = fixture.docker.containers.borrow();
    assert_eq!(containers[0].image, "postgres:18");
    assert_eq!(containers[0].labels["berth.version"], "18");
}

#[test]
fn oldest_is_the_oldest_supported_version_that_has_an_image() {
    let fixture = Fixture::new(&postgres_with_end_of_life());
    fixture.docker.images.borrow_mut().clear();
    fixture.registry(&["postgres:17", "postgres:18"]);

    let out = fixture.run(&["up", "--with", "postgres:oldest"]);

    assert!(
        out.starts_with(
            "postgres: oldest is the version 17 (the older supported versions 15, 16 have no image)\n"
        ),
        "{out}"
    );
    assert_eq!(fixture.docker.containers.borrow()[0].image, "postgres:17");
}

#[test]
fn a_container_keeps_the_version_that_its_word_stood_for_and_needs_no_network_again() {
    let fixture = Fixture::new(&postgres_with_end_of_life());
    fixture.registry(&["postgres:18"]);
    fixture.run(&["up", "--with", "postgres:latest"]);
    // A newer version gets an image, and then the network goes away.
    fixture.registry(&["postgres:19"]);
    *fixture.docker.offline.borrow_mut() = true;
    fixture.commands();

    assert_eq!(fixture.run(&["up"]), "from the last up: --with postgres:latest\npostgres: unchanged\n");
    fixture.run(&["stop"]);
    assert_eq!(fixture.run(&["up", "--with", "postgres:latest"]), "postgres: started\n");

    let commands = fixture.commands();
    assert!(lookups(&commands).is_empty(), "{commands:#?}");
    let containers = fixture.docker.containers.borrow();
    assert_eq!(containers.len(), 1);
    assert_eq!(containers[0].image, "postgres:18");
    assert!(containers[0].running);
}

#[test]
fn a_definition_without_end_of_life_data_rejects_oldest_and_latest() {
    for word in ["oldest", "latest"] {
        let fixture = Fixture::new(POSTGRES);

        let error = fixture.error(&["up", "--with", &format!("postgres:{word}")]);

        assert_eq!(
            error,
            format!(
                "component postgres: the version {word} stands for a version that berth looks \
                 up in end-of-life data, and the container definition of postgres names no such \
                 data (its field \"end_of_life\" would name a product of endoflife.date). Ask \
                 for a version of the image postgres in place of {word}"
            )
        );
        assert!(fixture.commands().is_empty(), "the container program ran");
    }
}

#[test]
fn a_definition_can_have_a_word_as_its_version() {
    let fixture = Fixture::new(&postgres_with_end_of_life().replace("version = \"17\"", "version = \"oldest\""));
    fixture.registry(&["postgres:15"]);

    let out = fixture.run(&["up", "--with", "postgres"]);

    assert!(out.starts_with("postgres: oldest is the version 15\n"), "{out}");
    assert_eq!(fixture.docker.containers.borrow()[0].image, "postgres:15");
    assert_eq!(fixture.run(&["up"]), "from the last up: --with postgres\npostgres: unchanged\n");
}

/// Asserts that an `up` that asks for `postgres:latest` fails with `reason`
/// and creates no container.
fn assert_unresolved(fixture: &Fixture, reason: &str) {
    let error = fixture.error(&["up", "--with", "postgres:latest"]);

    assert_eq!(
        error,
        format!(
            "component postgres: cannot find the version that latest stands for, which berth \
             looks up when it creates the container: {reason}. Ask for a version of the image \
             postgres in place of latest"
        )
    );
    assert!(fixture.docker.containers.borrow().is_empty());
}

#[test]
fn up_fails_when_the_end_of_life_data_cannot_be_fetched() {
    let fixture = Fixture::new(&postgres_with_end_of_life());
    *fixture.docker.offline.borrow_mut() = true;

    assert_unresolved(
        &fixture,
        "cannot fetch the end-of-life data of postgresql from \
         https://endoflife.date/api/postgresql.json (curl: (6) Could not resolve host: \
         endoflife.date)",
    );
}

#[test]
fn up_fails_when_the_product_has_no_end_of_life_data() {
    let fixture = Fixture::new(&postgres_with_end_of_life().replace("\"postgresql\"", "\"postgrez\""));

    assert_unresolved(
        &fixture,
        "cannot fetch the end-of-life data of postgrez from \
         https://endoflife.date/api/postgrez.json (curl: (22) The requested URL returned error: \
         404)",
    );
}

#[test]
fn up_fails_when_the_registry_cannot_say_whether_an_image_exists() {
    let fixture = Fixture::new(&postgres_with_end_of_life());
    fixture.registry(&["postgres:18"]);
    *fixture.docker.registry_down.borrow_mut() = true;

    assert_unresolved(
        &fixture,
        "cannot ask the registry whether the image postgres:19 exists (toomanyrequests: You \
         have reached your pull rate limit)",
    );
}

#[test]
fn up_fails_when_no_supported_version_has_an_image() {
    let fixture = Fixture::new(&postgres_with_end_of_life());
    fixture.docker.images.borrow_mut().clear();

    assert_unresolved(
        &fixture,
        "no supported version of postgresql has an image (the supported versions are 19, 18, \
         17, 16, 15)",
    );
}

#[test]
fn up_fails_when_the_end_of_life_data_cannot_be_read() {
    for (page, wrong) in [
        ("<html>", "it is not JSON (expected value at line 1 column 1)"),
        (r#"{"cycle": "19"}"#, "it is not a list of versions"),
        (r#"[{"cycle": "19", "releaseDate": "2026-11-19"}]"#, "the \"eol\" of the version 19 is neither a date nor true nor false"),
        (r#"[{"cycle": "6.2", "eol": true}]"#, ""),
    ] {
        let fixture = Fixture::new(&postgres_with_end_of_life());
        let url = "https://endoflife.date/api/postgresql.json";
        fixture.docker.pages.borrow_mut().insert(url.to_string(), page.to_string());

        let reason = match wrong {
            "" => format!("the end-of-life data at {url} lists no supported version"),
            wrong => format!("cannot read the end-of-life data at {url}: {wrong}"),
        };
        assert_unresolved(&fixture, &reason);
    }
}

#[test]
fn a_fetch_program_that_is_not_installed_is_named_in_the_error() {
    let fixture = Fixture::new(&postgres_with_end_of_life());
    let args = ["up", "--with", "postgres:latest"].map(str::to_string);
    // The search path is empty, so the machine's runner finds neither the
    // container program nor curl. The first command of the container program
    // is the listing of the containers, so it is given by its path.
    let docker = fixture.worktree.path().join("docker");
    std::fs::write(&docker, "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&docker, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    fixture.write(
        "config.toml",
        &format!("components = [\"containers.lua\"]\ncontainer_program = \"{}\"\n", docker.display()),
    );
    let empty = tempfile::tempdir().unwrap();
    let env = BTreeMap::from([
        ("XDG_CONFIG_HOME".to_string(), fixture.config_home.path().to_str().unwrap().to_string()),
        ("PATH".to_string(), empty.path().to_str().unwrap().to_string()),
    ]);
    let result = berth::run(Invocation {
        args: &args,
        root: Some(fixture.worktree.path()),
        components: &[],
        env: &env,
        containment: &NoProcesses,
        out: &mut Vec::new(),
        machine: berth::Machine {
            clock: Some(&fixture.clock),
            port_is_free: Some(&|_| true),
            ..Default::default()
        },
    });

    let error = result.unwrap_err().to_string();
    assert!(error.starts_with("cannot run curl: "), "{error}");
    assert!(!error.contains("container_program"), "{error}");
}

/// A container component of the second form: its image and its version come
/// from the option `--app-db`.
const COMPUTED: &str = r#"
local component = berth.container_component({
  name = "app-db",
  port_labels = { "port" },
  definition = function(settings)
    local image, version = string.match(settings.options["app-db"], "^(%w+):(.+)$")
    return {
      image = image,
      version = version,
      ports = { port = 5432 },
      ready = { exec = { "pg_isready" } },
    }
  end,
})
component.on_by_default = true
component.options = { { name = "app-db", default = "postgres:17" } }
return component
"#;

#[test]
fn a_component_with_a_computed_definition_creates_the_container_of_the_image_that_an_option_names() {
    let fixture = Fixture::new(COMPUTED);

    let out = fixture.run(&["up", "--app-db", "mysql:8.4"]);

    assert_eq!(out, "app-db: started\n");
    let port = fixture.port("app-db", "port");
    let commands = fixture.commands();
    let create = commands.iter().find(|command| command.starts_with("docker create")).unwrap();
    assert!(create.contains(" --label berth.component=app-db "), "{create}");
    assert!(create.ends_with(&format!(" --publish 127.0.0.1:{port}:5432 mysql:8.4")), "{create}");
    assert_eq!(commands.last().unwrap(), "docker start c1");
    assert!(fixture.docker.containers.borrow()[0].running);
}

#[test]
fn the_ports_of_a_component_with_a_computed_definition_are_its_port_labels() {
    let fixture = Fixture::new(&COMPUTED.replace(r#"{ "port" }"#, r#"{ "port", "admin" }"#).replace(
        "ports = { port = 5432 }",
        "ports = { port = 5432, admin = 8080 }",
    ));

    fixture.run(&["up"]);

    let (port, admin) = (fixture.port("app-db", "port"), fixture.port("app-db", "admin"));
    let commands = fixture.commands();
    let create = commands.iter().find(|command| command.starts_with("docker create")).unwrap();
    assert!(
        create.contains(&format!(" --publish 127.0.0.1:{admin}:8080 --publish 127.0.0.1:{port}:5432 ")),
        "{create}"
    );
}

#[test]
fn a_computed_definition_whose_ports_have_other_labels_than_the_port_labels_fails() {
    for (ports, port_labels, returned, listed) in [
        ("{ port = 5432, admin = 8080 }", r#"{ "port" }"#, "the ports \"admin\", \"port\"", "\"port\""),
        ("{ db = 5432 }", r#"{ "port" }"#, "the port \"db\"", "\"port\""),
        ("nil", r#"{ "port" }"#, "no port", "\"port\""),
        ("{ port = 5432 }", "nil", "the port \"port\"", "nothing"),
    ] {
        let fixture = Fixture::new(
            &COMPUTED
                .replace("ports = { port = 5432 }", &format!("ports = {ports}"))
                .replace(r#"port_labels = { "port" }"#, &format!("port_labels = {port_labels}")),
        );

        assert_eq!(
            fixture.error(&["up"]),
            format!(
                "component app-db: the function \"definition\" of berth.container_component \
                 returned a definition with {returned}, and \"port_labels\" lists {listed}: the \
                 two must have the same labels"
            )
        );
        assert!(fixture.commands().is_empty(), "the container program ran");
    }
}

#[test]
fn a_computed_definition_that_holds_a_name_fails() {
    let fixture = Fixture::new(&COMPUTED.replace("image = image,", "name = \"other\", image = image,"));

    assert_eq!(
        fixture.error(&["up"]),
        "component app-db: the function \"definition\" of berth.container_component returned a \
         definition with the field \"name\", and the container has the name of its component"
    );
    assert!(fixture.commands().is_empty(), "the container program ran");
}

#[test]
fn a_definition_function_that_returns_no_table_fails() {
    let fixture = Fixture::new(&COMPUTED.replace("return {\n      image", "return \"postgres\", {\n      image"));

    assert_eq!(
        fixture.error(&["up"]),
        "component app-db: the function \"definition\" of berth.container_component must return \
         a table, the container definition without its name, and it returned text"
    );
}

impl Fixture {
    /// A fixture whose instance ran `berth ARGS` with the component file
    /// `source`, and then lost its instance directory, and with it the saved
    /// settings.
    fn without_saved_settings(source: &str, args: &[&str]) -> Fixture {
        let fixture = Fixture::new(source);
        fixture.run(args);
        std::fs::remove_dir_all(fixture.root().join(".berth")).unwrap();
        fixture.commands();
        fixture
    }
}

#[test]
fn status_stop_logs_and_down_of_a_computed_definition_work_without_saved_settings() {
    let fixture = Fixture::without_saved_settings(COMPUTED, &["up", "--app-db", "mysql:8.4"]);

    let out = fixture.run(&["status"]);
    assert!(out.contains("app-db: running, ready\n"), "{out}");
    assert!(out.contains("image: mysql:8.4\n"), "{out}");

    *fixture.docker.log.borrow_mut() = vec!["ready for connections\n".to_string()];
    assert_eq!(fixture.run(&["logs", "app-db"]), "ready for connections\n");

    fixture.run(&["stop"]);
    assert!(!fixture.docker.containers.borrow()[0].running);
    let out = fixture.run(&["status"]);
    assert!(out.contains("app-db: stopped\n"), "{out}");

    fixture.run(&["down"]);
    assert!(fixture.docker.containers.borrow().is_empty());
}

#[test]
fn ready_of_a_computed_definition_runs_the_recorded_check_when_the_function_fails_without_settings() {
    let fixture = Fixture::without_saved_settings(COMPUTED, &["up"]);
    *fixture.docker.exec_failures.borrow_mut() = 1;

    let out = fixture.run(&["status"]);
    assert!(out.contains("app-db: running, not ready\n"), "{out}");
    assert_eq!(execs(&fixture.commands()), ["docker exec c1 pg_isready"]);

    let out = fixture.run(&["status"]);
    assert!(out.contains("app-db: running, ready\n"), "{out}");
}

#[test]
fn ready_of_a_computed_definition_runs_the_check_that_the_function_returns() {
    let fixture = Fixture::new(COMPUTED);
    fixture.run(&["up"]);
    fixture.commands();

    fixture.write("containers.lua", &COMPUTED.replace(r#"{ "pg_isready" }"#, r#"{ "psql", "-c", "select 1" }"#));
    let out = fixture.run(&["status"]);

    assert!(out.contains("app-db: running, ready\n"), "{out}");
    assert_eq!(execs(&fixture.commands()), ["docker exec c1 psql -c select 1"]);
}

#[test]
fn a_file_can_wrap_the_configure_hook_of_a_computed_definition_and_set_a_variable_from_the_port() {
    let wrapped = COMPUTED.replace(
        "return component",
        r#"
        local configure = component.configure
        component.configure = function(settings)
          settings = configure(settings)
          settings.env.APP_DB_PORT = tostring(berth.port("app-db", "port"))
          return settings
        end
        return component
        "#,
    );
    let fixture = Fixture::new(&wrapped);

    fixture.run(&["up"]);

    let port = fixture.port("app-db", "port");
    let env = std::fs::read_to_string(fixture.root().join(".berth/env")).unwrap();
    assert_eq!(env, format!("export APP_DB_PORT='{port}'\n"));
    // The wrapped hook still refuses a change of the container that exists.
    let error = fixture.error(&["up", "--app-db", "mysql:8.4"]);
    assert!(error.contains("was created with the image postgres, and this run asks for the image mysql"), "{error}");
}

#[test]
fn a_computed_definition_with_a_wrong_form_fails_as_the_file_loads() {
    for form in [
        r#"{ port_labels = { "port" }, definition = function() return {} end }"#,
        r#"{ name = "app-db", port_labels = "port", definition = function() return {} end }"#,
        r#"{ name = "app-db", port_labels = { port = 5432 }, definition = function() return {} end }"#,
        r#"{ name = "app-db", definition = { image = "postgres" } }"#,
        r#"{ name = "app-db", image = "postgres", definition = function() return {} end }"#,
    ] {
        let fixture = Fixture::new(&format!("return berth.container_component({form})"));
        let file = fixture.config_home.path().join("berth/containers.lua");
        assert_eq!(
            fixture.error(&["up"]),
            format!(
                "{}: berth.container_component takes a container definition, or a table with \
                 \"name\", the name of the component, \"port_labels\", a list of the labels of the \
                 container's ports, and \"definition\", a function that takes the settings and \
                 returns the rest of the container definition",
                file.display()
            )
        );
    }
}
