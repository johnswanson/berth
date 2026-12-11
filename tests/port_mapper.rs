//! The user's port mapper, through the engine's entry point: the config file
//! names one Lua file, and the function of that file chooses port numbers.
//! Every test here has its own temporary configuration home. An injected
//! function says which ports are free, and no test starts a process.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use berth::containment::{Containment, Member, MemoryCoverage, Start};
use berth::{Clock, Data, Description, Error, Invocation};
use serde_json::json;

/// A containment that starts nothing, and records each stop.
#[derive(Default)]
struct Recording {
    calls: Rc<RefCell<Vec<String>>>,
}

impl Containment for Recording {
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

/// A clock for commands that never wait.
struct NoWaits;

impl Clock for NoWaits {
    fn now(&self) -> Duration {
        Duration::ZERO
    }
    fn sleep(&self, _duration: Duration) {
        panic!("a test of the port mapper waited")
    }
}

/// A temporary worktree, a temporary configuration home, and a record of
/// what the fake components did.
struct Fixture {
    worktree: tempfile::TempDir,
    config_home: tempfile::TempDir,
    containment: Recording,
    /// Ports that something listens on. Every other port is free.
    taken: RefCell<BTreeSet<u16>>,
    /// The starts of the fake components, as `start NAME`.
    starts: Rc<RefCell<Vec<String>>>,
}

impl Fixture {
    fn new() -> Fixture {
        Fixture {
            worktree: tempfile::tempdir().unwrap(),
            config_home: tempfile::tempdir().unwrap(),
            containment: Recording::default(),
            taken: RefCell::default(),
            starts: Rc::default(),
        }
    }

    /// Writes `content` to the file `name` in the user directory, and returns
    /// the file's path.
    fn write(&self, name: &str, content: &str) -> PathBuf {
        let dir = self.config_home.path().join("berth");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, content).unwrap();
        path
    }

    /// Writes a config file that names `ports.lua` as the port mapper, and
    /// writes `lua` to that file. Returns the mapper file's path.
    fn mapper(&self, lua: &str) -> PathBuf {
        self.write("config.toml", "port_mapper = \"ports.lua\"\n");
        self.write("ports.lua", lua)
    }

    /// Lua source that defines `trace(line)`, which appends a line to the
    /// trace file in the worktree.
    fn trace_function(&self) -> String {
        format!(
            "local function trace(line)\n\
               local file = assert(io.open({:?}, 'a'))\n\
               file:write(line, '\\n')\n\
               file:close()\n\
             end\n",
            self.worktree.path().join("trace").to_str().unwrap()
        )
    }

    /// The lines that Lua code wrote to the trace.
    fn trace(&self) -> Vec<String> {
        let text = std::fs::read_to_string(self.worktree.path().join("trace")).unwrap_or_default();
        text.lines().map(str::to_string).collect()
    }

    /// A component with the ports `ports`, whose start hook records
    /// `start NAME`. Its status is always stopped.
    fn fake(&self, name: &str, ports: &[&str]) -> Description {
        let starts = Rc::clone(&self.starts);
        let started = name.to_string();
        Description::named(name)
            .set("ports", json!(ports))
            .hook("start", move |_, _| {
                starts.borrow_mut().push(format!("start {started}"));
                Ok(Data::Null)
            })
            .hook("status", |_, _| Ok(json!({ "state": "stopped" })))
    }

    /// Runs berth in the worktree with the fixture's configuration home, and
    /// returns what it printed with its result.
    fn run(&self, components: &[Description], args: &[&str]) -> (String, Result<(), Error>) {
        let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        let env = BTreeMap::from([(
            "XDG_CONFIG_HOME".to_string(),
            self.config_home.path().to_str().unwrap().to_string(),
        )]);
        let mut out = Vec::new();
        let result = berth::run_with_ports(
            Invocation {
                args: &args,
                root: Some(self.worktree.path()),
                components,
                env: &env,
                containment: &self.containment,
                out: &mut out,
            },
            &NoWaits,
            &|port| !self.taken.borrow().contains(&port),
        );
        (String::from_utf8(out).unwrap(), result)
    }

    fn up(&self, components: &[Description], args: &[&str]) {
        let args = [&["up"], args].concat();
        self.run(components, &args).1.unwrap();
    }

    /// The message of the error that the command fails with.
    fn error(&self, components: &[Description], args: &[&str]) -> String {
        self.run(components, args).1.expect_err("the command succeeded").to_string()
    }

    /// A saved file of the instance, or `None` when the instance has no such
    /// file.
    fn saved(&self, file: &str) -> Option<Data> {
        let text = std::fs::read_to_string(self.worktree.path().join(".berth").join(file)).ok()?;
        Some(serde_json::from_str(&text).unwrap())
    }

    /// The saved record of the port `label` of the component `component`.
    fn port(&self, component: &str, label: &str) -> Data {
        self.saved("ports.json").expect("no ports are saved")[component][label].clone()
    }

    /// What the saved ports record as the source of a port that the mapper
    /// file `file` chose.
    fn by_mapper(file: &std::path::Path) -> String {
        format!("mapper {}", file.display())
    }
}

#[test]
fn the_mapper_that_the_config_file_names_chooses_a_port_and_is_recorded_as_its_source() {
    let fixture = Fixture::new();
    let file = fixture.mapper(
        "return {\n\
           port = function(settings, component, label)\n\
             if component == 'backend' and label == 'web' then return 3000 end\n\
           end,\n\
         }\n",
    );

    fixture.up(&[fixture.fake("backend", &["web", "repl"])], &[]);

    assert_eq!(
        fixture.port("backend", "web"),
        json!({ "port": 3000, "source": Fixture::by_mapper(&file), "in_use": true })
    );
    // The mapper had no opinion on the other port.
    let repl = fixture.port("backend", "repl");
    assert_eq!(repl["source"], "assigned");
    assert!((10000..=32767).contains(&repl["port"].as_u64().unwrap()), "{repl}");
}
