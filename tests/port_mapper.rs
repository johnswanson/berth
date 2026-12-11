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

#[test]
fn the_mapper_is_asked_about_each_declared_port_of_each_component_that_is_on() {
    let fixture = Fixture::new();
    fixture.mapper(&format!(
        "{}\
         return {{\n\
           port = function(settings, component, label)\n\
             trace(component .. ' ' .. label)\n\
           end,\n\
         }}\n",
        fixture.trace_function()
    ));
    let components = [
        fixture.fake("backend", &["web", "repl"]),
        fixture.fake("frontend", &["dev"]),
        fixture.fake("db", &["sql"]).set("on_by_default", json!(false)),
        fixture.fake("proxy", &[]),
    ];

    fixture.up(&components, &[]);

    assert_eq!(fixture.trace(), ["backend web", "backend repl", "frontend dev"]);
}

#[test]
fn the_mapper_sees_the_settings_as_they_are_before_the_configure_hooks() {
    let fixture = Fixture::new();
    fixture.mapper(&format!(
        "{}\
         return {{\n\
           port = function(settings, component, label)\n\
             trace(settings.identity .. ' ' .. settings.options.edition .. ' ' .. tostring(settings.configured))\n\
           end,\n\
         }}\n",
        fixture.trace_function()
    ));
    let backend = fixture
        .fake("backend", &["web"])
        .set("options", json!([{ "name": "edition", "default": "oss" }]))
        .hook("configure", |_, settings| {
            let mut settings = settings.clone();
            settings["configured"] = json!(true);
            Ok(settings)
        });

    fixture.up(&[backend], &["--edition", "ee"]);

    let identity = berth::identity_for_root(&fixture.worktree.path().canonicalize().unwrap());
    assert_eq!(fixture.trace(), [format!("{identity} ee nil")]);
    assert_eq!(fixture.saved("settings.json").unwrap()["configured"], true);
}

#[test]
fn the_answer_of_the_mapper_wins_over_the_port_that_the_instance_saved() {
    let fixture = Fixture::new();
    let components = [fixture.fake("backend", &["web", "repl"])];
    fixture.up(&components, &[]);
    let (web, repl) = (fixture.port("backend", "web"), fixture.port("backend", "repl"));
    assert_ne!(web["port"], 3000);

    let file = fixture.mapper(
        "return {\n\
           port = function(settings, component, label)\n\
             if label == 'web' then return 3000 end\n\
             return nil\n\
           end,\n\
         }\n",
    );
    fixture.up(&components, &[]);

    assert_eq!(
        fixture.port("backend", "web"),
        json!({ "port": 3000, "source": Fixture::by_mapper(&file), "in_use": true })
    );
    // No opinion: the saved port stays, with its source.
    assert_eq!(fixture.port("backend", "repl"), repl);
}

#[test]
fn a_port_that_the_mapper_chose_stays_after_the_mapper_is_removed() {
    let fixture = Fixture::new();
    let components = [fixture.fake("backend", &["web"])];
    let file = fixture.mapper("return { port = function() return 3000 end }\n");
    fixture.up(&components, &[]);
    let chosen = fixture.port("backend", "web");
    assert_eq!(chosen["source"], Fixture::by_mapper(&file));

    fixture.write("config.toml", "");
    fixture.up(&components, &[]);

    assert_eq!(fixture.port("backend", "web"), chosen);
}

/// A mapper with the option `--slot N`, which gives the port "web" the number
/// 3000 plus the slot.
const SLOTS: &str = "return {\n\
       options = {\n\
         { name = 'slot', value = 'N', default = '0', help = 'Which block of ports to use' },\n\
       },\n\
       port = function(settings, component, label)\n\
         if label == 'web' then return 3000 + tonumber(settings.options.slot) end\n\
       end,\n\
     }\n";

#[test]
fn an_option_of_the_mapper_is_an_option_of_up_that_the_instance_saves() {
    let fixture = Fixture::new();
    fixture.mapper(SLOTS);
    let components = [fixture.fake("backend", &["web"])];

    fixture.up(&components, &[]);
    assert_eq!(fixture.port("backend", "web")["port"], 3000);

    fixture.up(&components, &["--slot", "2"]);
    assert_eq!(fixture.port("backend", "web")["port"], 3002);
    assert_eq!(fixture.saved("options.json").unwrap()["slot"], "2");

    // The next up reads the saved option.
    let (out, result) = fixture.run(&components, &["up"]);
    result.unwrap();
    assert!(out.contains("from the last up: --slot 2\n"), "{out}");
    assert_eq!(fixture.port("backend", "web")["port"], 3002);
}

#[test]
fn help_lists_an_option_of_the_mapper() {
    let fixture = Fixture::new();
    fixture.mapper(SLOTS);

    let (help, result) = fixture.run(&[], &["--help"]);

    result.unwrap();
    assert!(
        help.contains("  --slot N  Which block of ports to use (default: 0) [port mapper]\n"),
        "{help}"
    );
}

/// Asserts that `up` failed before it started or saved anything.
fn assert_nothing_happened(fixture: &Fixture) {
    assert_eq!(*fixture.starts.borrow(), [] as [&str; 0]);
    assert_eq!(fixture.saved("ports.json"), None);
    assert_eq!(fixture.saved("options.json"), None);
}

#[test]
fn up_fails_before_it_starts_anything_when_the_mapper_gives_a_value_that_is_not_a_port() {
    for (lua, shown) in [
        ("0", "0"),
        ("65536", "65536"),
        ("-1", "-1"),
        ("3000.5", "3000.5"),
        ("'3000'", "\"3000\""),
        ("true", "true"),
        ("{ 3000 }", "[3000]"),
    ] {
        let fixture = Fixture::new();
        let file = fixture.mapper(&format!("return {{ port = function() return {lua} end }}\n"));

        let error = fixture.error(&[fixture.fake("backend", &["web"])], &["up"]);

        assert_eq!(
            error,
            format!(
                "the port mapper {} gave {shown} for the port \"web\" of the component backend, \
                 and a port must be a whole number from 1 to 65535",
                file.display()
            )
        );
        assert_nothing_happened(&fixture);
    }
}

#[test]
fn the_mapper_can_give_the_first_and_the_last_port_and_a_whole_number_that_lua_holds_as_a_float() {
    let fixture = Fixture::new();
    fixture.mapper(
        "local numbers = { low = 1, high = 65535, half = 6000 / 2 }\n\
         return { port = function(settings, component, label) return numbers[label] end }\n",
    );

    fixture.up(&[fixture.fake("backend", &["low", "high", "half"])], &[]);

    assert_eq!(fixture.port("backend", "low")["port"], 1);
    assert_eq!(fixture.port("backend", "high")["port"], 65535);
    assert_eq!(fixture.port("backend", "half")["port"], 3000);
}

#[test]
fn up_fails_before_it_starts_anything_when_the_mapper_gives_one_port_to_two_labels() {
    let fixture = Fixture::new();
    let file = fixture.mapper("return { port = function() return 3000 end }\n");
    let components = [fixture.fake("backend", &["web"]), fixture.fake("frontend", &["dev"])];

    let error = fixture.error(&components, &["up"]);

    assert_eq!(
        error,
        format!(
            "the port mapper {} gave the port 3000 to two ports: port \"web\" of the component backend \
             and port \"dev\" of the component frontend",
            file.display()
        )
    );
    assert_nothing_happened(&fixture);
}

#[test]
fn up_fails_before_it_starts_anything_when_the_mapper_gives_a_port_that_the_instance_gave_to_another() {
    let fixture = Fixture::new();
    // The first up, without a mapper, gives "sql" its number.
    let components = [fixture.fake("backend", &["web"]), fixture.fake("db", &["sql"])];
    fixture.up(&components, &[]);
    let before = fixture.saved("ports.json");
    let sql = fixture.port("db", "sql")["port"].as_u64().unwrap();
    fixture.starts.borrow_mut().clear();
    let file = fixture.mapper(&format!(
        "return {{ port = function(settings, component, label)\n\
           if label == 'web' then return {sql} end\n\
         end }}\n"
    ));

    // The port stays given while its component is off.
    let error = fixture.error(&components, &["up", "--without", "db"]);

    assert_eq!(
        error,
        format!(
            "the port mapper {} gave the port {sql} to the port \"web\" of the component backend, \
             and the instance already gave that port to the port \"sql\" of the component db: \
             change the mapper, or run berth down to give up the instance's ports",
            file.display()
        )
    );
    assert_eq!(*fixture.starts.borrow(), [] as [&str; 0]);
    assert_eq!(fixture.saved("ports.json"), before);
    assert_eq!(fixture.saved("options.json").unwrap()["without"], json!([]));
}

#[test]
fn the_mapper_can_exchange_the_ports_of_two_labels() {
    let fixture = Fixture::new();
    let components = [fixture.fake("backend", &["web", "repl"])];
    fixture.mapper(
        "local numbers = { web = 3000, repl = 3001 }\n\
         return { port = function(settings, component, label) return numbers[label] end }\n",
    );
    fixture.up(&components, &[]);

    fixture.mapper(
        "local numbers = { web = 3001, repl = 3000 }\n\
         return { port = function(settings, component, label) return numbers[label] end }\n",
    );
    fixture.up(&components, &[]);

    assert_eq!(fixture.port("backend", "web")["port"], 3001);
    assert_eq!(fixture.port("backend", "repl")["port"], 3000);
}

#[test]
fn the_default_mapper_gives_no_port_that_the_mapper_chose_for_a_later_label() {
    let fixture = Fixture::new();
    let components = [fixture.fake("backend", &["web", "repl"])];
    // Find the number that "web" gets by default, then give it to "repl".
    fixture.up(&components, &[]);
    let web = fixture.port("backend", "web")["port"].as_u64().unwrap();
    std::fs::remove_file(fixture.worktree.path().join(".berth/ports.json")).unwrap();
    fixture.mapper(&format!(
        "return {{ port = function(settings, component, label)\n\
           if label == 'repl' then return {web} end\n\
         end }}\n"
    ));

    fixture.up(&components, &[]);

    assert_eq!(fixture.port("backend", "repl")["port"], web);
    assert_ne!(fixture.port("backend", "web")["port"], web);
}
