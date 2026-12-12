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
    /// The components of [`Fixture::service`] that are running.
    running: Rc<RefCell<BTreeSet<String>>>,
}

impl Fixture {
    fn new() -> Fixture {
        Fixture {
            worktree: tempfile::tempdir().unwrap(),
            config_home: tempfile::tempdir().unwrap(),
            containment: Recording::default(),
            taken: RefCell::default(),
            starts: Rc::default(),
            running: Rc::default(),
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

    /// A component with the ports `ports` that runs from its start to its
    /// stop. Its restart value never changes.
    fn service(&self, name: &str, ports: &[&str]) -> Description {
        let (started, stopped, asked) = (name.to_string(), name.to_string(), name.to_string());
        let (starts, stops, running) =
            (Rc::clone(&self.running), Rc::clone(&self.running), Rc::clone(&self.running));
        Description::named(name)
            .set("ports", json!(ports))
            .hook("restart_value", |_, _| Ok(json!("constant")))
            .hook("start", move |_, _| {
                starts.borrow_mut().insert(started.clone());
                Ok(Data::Null)
            })
            .hook("stop", move |_, _| {
                stops.borrow_mut().remove(&stopped);
                Ok(Data::Null)
            })
            .hook("status", move |_, _| {
                let state = if running.borrow().contains(&asked) { "running" } else { "stopped" };
                Ok(json!({ "state": state }))
            })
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
        let result = berth::run(Invocation {
            args: &args,
            root: Some(self.worktree.path()),
            components,
            env: &env,
            containment: &self.containment,
            out: &mut out,
            machine: berth::Machine {
                clock: Some(&NoWaits),
                port_is_free: Some(&|port| !self.taken.borrow().contains(&port)),
                ..Default::default()
            },
        });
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

#[test]
fn the_description_of_a_mapper_is_checked_against_the_fields_of_a_mapper() {
    for (lua, problem) in [
        (
            "return { prot = function() end }",
            "the port mapper: unknown field \"prot\" (the fields are: port, options)",
        ),
        // A field of a component is not a field of a mapper.
        (
            "return { name = 'ports', port = function() end }",
            "the port mapper: unknown field \"name\" (the fields are: port, options)",
        ),
        ("return { options = {} }", "the port mapper has no \"port\" field"),
        (
            "return { port = 3000 }",
            "the port mapper: the field \"port\" must be a function, and it is a number",
        ),
        (
            "return { port = function() end, options = 'slot' }",
            "the port mapper: the field \"options\" must be a list of option specifications, and \
             it is text",
        ),
        (
            "return { port = function() end, options = { { name = 'with' } } }",
            "the port mapper: the field \"options\": berth has an option --with of its own",
        ),
        ("return 3000", "the file must return a port mapper, and it returned a number"),
        (
            "return { { port = function() end } }",
            "a port mapper's fields have names, and one has the key a number",
        ),
    ] {
        let fixture = Fixture::new();
        let file = fixture.mapper(lua);

        let error = fixture.error(&[fixture.fake("backend", &["web"])], &["up"]);

        assert_eq!(error, format!("{}: {problem}", file.display()));
        assert_nothing_happened(&fixture);
    }
}

#[test]
fn an_option_of_the_mapper_that_a_component_already_adds_is_an_error_that_names_the_file() {
    let fixture = Fixture::new();
    let file = fixture.mapper(
        "return { port = function() end, options = { { name = 'edition' } } }\n",
    );
    let backend = fixture.fake("backend", &["web"]).set("options", json!([{ "name": "edition" }]));

    let error = fixture.error(&[backend], &["up"]);

    assert_eq!(
        error,
        format!(
            "{}: the port mapper: the field \"options\": the component backend already adds the \
             option --edition",
            file.display()
        )
    );
    assert_nothing_happened(&fixture);
}

#[test]
fn a_mapper_file_that_does_not_load_is_one_error_that_names_the_file() {
    let fixture = Fixture::new();
    let file = fixture.mapper("return { port = function() end\n");
    let components = [fixture.fake("backend", &["web"])];

    let error = fixture.error(&components, &["up"]);

    assert!(error.starts_with(&format!("{}: ports.lua:2:", file.display())), "{error}");
    assert_nothing_happened(&fixture);

    // A file that the config file names and that does not exist.
    std::fs::remove_file(&file).unwrap();
    let error = fixture.error(&components, &["up"]);
    assert!(error.starts_with(&format!("{}: No such file", file.display())), "{error}");
    assert_nothing_happened(&fixture);
}

#[test]
fn a_broken_mapper_file_stops_status_and_does_not_keep_stop_from_stopping() {
    let fixture = Fixture::new();
    let file = fixture.mapper("return { prot = function() end }\n");
    let components = [fixture.fake("backend", &["web"])];
    let message = format!(
        "{}: the port mapper: unknown field \"prot\" (the fields are: port, options)",
        file.display()
    );

    let (out, result) = fixture.run(&components, &["status"]);
    assert_eq!((out.as_str(), result.unwrap_err().to_string()), ("", message.clone()));
    assert_eq!(*fixture.containment.calls.borrow(), [] as [&str; 0]);

    // stop goes on, and reports the file afterward.
    let (_, result) = fixture.run(&components, &["stop"]);
    assert_eq!(*fixture.containment.calls.borrow(), ["kill every process"]);
    assert_eq!(result.unwrap_err().to_string(), message);
}

#[test]
fn the_config_file_names_at_most_one_mapper_file() {
    let fixture = Fixture::new();
    let config = fixture.write("config.toml", "port_mapper = [\"ports.lua\", \"more.lua\"]\n");

    let error = fixture.error(&[], &["up"]);

    assert_eq!(
        error,
        format!("{}: the field \"port_mapper\" must be the name of one file", config.display())
    );
}

#[test]
fn an_error_that_the_function_of_the_mapper_raises_fails_up_before_it_starts_anything() {
    let fixture = Fixture::new();
    fixture.mapper(
        "return { port = function(settings, component, label)\n\
           error('no slot is set for ' .. component .. ' ' .. label)\n\
         end }\n",
    );

    let error = fixture.error(&[fixture.fake("backend", &["web"])], &["up"]);

    assert_eq!(error, "no slot is set for backend web");
    assert_nothing_happened(&fixture);
}

#[test]
fn the_function_of_the_mapper_cannot_call_a_helper_that_needs_the_instance() {
    let fixture = Fixture::new();
    fixture.mapper("return { port = function() return berth.port('backend', 'web') end }\n");

    let error = fixture.error(&[fixture.fake("backend", &["web"])], &["up"]);

    assert!(error.ends_with("berth.port can be called only from a hook"), "{error}");
    assert_nothing_happened(&fixture);
}

#[test]
fn a_mapper_file_can_call_a_helper_that_needs_no_instance_as_it_loads_and_in_its_function() {
    let fixture = Fixture::new();
    let dir = fixture.worktree.path().to_str().unwrap().to_string();
    let mapper = fixture.mapper(&format!(
        "local function keep(file, text)\n\
           local out = assert(io.open({dir:?} .. '/' .. file, 'w'))\n\
           out:write(text)\n\
           out:close()\n\
         end\n\
         keep('loading', berth.shell_quote(\"it's a\\nfile name\"))\n\
         return {{ port = function(settings, component, label)\n\
           keep('asked', berth.shell_quote(\"it's a\\nfile name\"))\n\
           return 3000\n\
         end }}\n"
    ));

    fixture.up(&[fixture.fake("backend", &["web"])], &[]);

    for file in ["loading", "asked"] {
        let word = std::fs::read_to_string(fixture.worktree.path().join(file)).unwrap();
        let output =
            std::process::Command::new("sh").arg("-c").arg(format!("printf %s {word}")).output().unwrap();
        assert_eq!(String::from_utf8(output.stdout).unwrap(), "it's a\nfile name", "{file}");
    }
    assert_eq!(fixture.port("backend", "web")["source"], Fixture::by_mapper(&mapper));

    fixture.mapper("return { port = function() return berth.shell_quote(7) end }\n");
    let error = fixture.error(&[fixture.fake("backend", &["web"])], &["up"]);
    assert!(error.ends_with("berth.shell_quote takes a text"), "{error}");
}

#[test]
fn a_mapper_file_can_call_the_text_and_table_helpers_as_it_loads_and_in_its_function() {
    let fixture = Fixture::new();
    let dir = fixture.worktree.path().to_str().unwrap().to_string();
    fixture.mapper(&format!(
        "local function results(file)\n\
         local out = assert(io.open({dir:?} .. '/' .. file, 'w'))\n\
         local removals = {{}}\n\
         berth.remove_env(removals, {{ names = {{ 'TOKEN' }} }})\n\
         local subset = berth.env_subset({{ MB_A = '1', OTHER = '2' }}, {{ prefixes = {{ 'MB_' }} }})\n\
         out:write(table.concat({{\n\
           berth.dns_label('My Project'),\n\
           berth.connect_host('0.0.0.0'),\n\
           berth.http_url('::1', 3000, '/status'),\n\
           subset.MB_A .. tostring(subset.OTHER),\n\
           removals.env_remove.names[1],\n\
         }}, ' '))\n\
         out:close()\n\
         end\n\
         results('loading')\n\
         return {{ port = function(settings, component, label)\n\
           results('asked')\n\
           return 3000\n\
         end }}\n"
    ));

    fixture.up(&[fixture.fake("backend", &["web"])], &[]);

    for file in ["loading", "asked"] {
        assert_eq!(
            std::fs::read_to_string(fixture.worktree.path().join(file)).unwrap(),
            "my-project 127.0.0.1 http://[::1]:3000/status 1nil TOKEN",
            "{file}"
        );
    }

    for (call, takes) in [
        ("dns_label(7)", "a text"),
        ("connect_host(7)", "a host or nil"),
        ("http_url(7)", "a host, a port from 1 to 65535 or nil, and optionally a path"),
        (
            "env_subset(7)",
            "a table of variables or nil and a table that can have the fields prefixes, names, and except, \
             each a list of texts",
        ),
        (
            "remove_env(7)",
            "the settings and a table that can have the fields names and prefixes, each a list of texts",
        ),
    ] {
        fixture.mapper(&format!("return {{ port = function() return berth.{call} end }}\n"));
        let error = fixture.error(&[fixture.fake("backend", &["web"])], &["up"]);
        let helper = call.split_once('(').unwrap().0;
        assert!(error.ends_with(&format!("berth.{helper} takes {takes}")), "{error}");
    }
}

#[test]
fn a_mapper_file_can_call_the_file_helpers_as_it_loads_and_in_its_function() {
    let fixture = Fixture::new();
    let root = fixture.worktree.path();
    std::fs::create_dir(root.join("data")).unwrap();
    std::fs::create_dir(root.join("results")).unwrap();
    std::fs::write(root.join("data/notes"), "one").unwrap();
    let calls = |name: &str| {
        format!(
            "berth.write_file('results/{name}', table.concat({{\n\
               tostring(berth.file_exists('data/notes')),\n\
               tostring(berth.is_readable_file('data')),\n\
               berth.read_file('data/notes'),\n\
               berth.absolute_path('data/notes'),\n\
             }}, '\\n'))\n"
        )
    };
    fixture.mapper(&format!(
        "{}return {{ port = function(settings, component, label)\n{}return 3000\nend }}\n",
        calls("loading"),
        calls("asked")
    ));

    fixture.up(&[fixture.fake("backend", &["web"])], &[]);

    let expected = format!("true\nfalse\none\n{}", root.canonicalize().unwrap().join("data/notes").display());
    for name in ["loading", "asked"] {
        assert_eq!(std::fs::read_to_string(root.join("results").join(name)).unwrap(), expected, "{name}");
    }

    fixture.mapper("return { port = function() return berth.read_file(7) end }\n");
    let error = fixture.error(&[fixture.fake("backend", &["web"])], &["up"]);
    assert!(error.ends_with("berth.read_file takes a path"), "{error}");
}

/// A mapper that gives the port "web" of the component `web` the number 3000.
const MOVES_WEB: &str = "return { port = function(settings, component, label)\n\
       if component == 'web' then return 3000 end\n\
     end }\n";

#[test]
fn up_restarts_a_running_component_whose_port_the_mapper_moves_and_leaves_the_others() {
    let fixture = Fixture::new();
    let components = [fixture.service("web", &["web"]), fixture.service("db", &["sql"])];
    fixture.up(&components, &[]);
    let sql = fixture.port("db", "sql");

    fixture.mapper(MOVES_WEB);
    let (out, result) = fixture.run(&components, &["up"]);

    result.unwrap();
    assert_eq!(out, "web: restarted\ndb: unchanged\n");
    assert_eq!(fixture.port("web", "web")["port"], 3000);
    assert_eq!(fixture.port("db", "sql"), sql);
}

#[test]
fn up_fails_before_it_stops_anything_when_something_listens_on_the_port_that_a_running_component_moves_to() {
    let fixture = Fixture::new();
    let components = [fixture.service("web", &["web"])];
    fixture.up(&components, &[]);
    let before = fixture.saved("ports.json");
    // The running component listens on its own port, and another program on
    // the port that the mapper gives.
    let own = before.as_ref().unwrap()["web"]["web"]["port"].as_u64().unwrap() as u16;
    fixture.taken.borrow_mut().extend([own, 3000]);

    fixture.mapper(MOVES_WEB);
    let error = fixture.error(&components, &["up"]);

    assert_eq!(
        error,
        "cannot start: something already listens on a port that the instance needs:\n  port \
         3000 (web web)\nThe instance keeps its port numbers: stop what listens there, then run up \
         again"
    );
    assert_eq!(fixture.saved("ports.json"), before);
    assert!(fixture.running.borrow().contains("web"));
}

#[test]
fn restart_moves_only_the_ports_of_the_component_that_it_restarts() {
    let fixture = Fixture::new();
    let components = [fixture.service("web", &["web"]), fixture.service("db", &["sql"])];
    fixture.up(&components, &[]);
    let web = fixture.port("web", "web");
    fixture.mapper(MOVES_WEB);

    fixture.run(&components, &["restart", "db"]).1.unwrap();
    assert_eq!(fixture.port("web", "web"), web);

    fixture.run(&components, &["restart", "web"]).1.unwrap();
    assert_eq!(fixture.port("web", "web")["port"], 3000);
}
