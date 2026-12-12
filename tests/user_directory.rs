//! The user directory: the config file and the Lua component files that it
//! lists, through the engine's entry point. Every test here has its own
//! temporary configuration home, and no test starts a process.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use berth::containment::{Containment, Member, MemoryCoverage, Start};
use berth::{Clock, Description, Error, Invocation};

/// A containment that starts nothing. It records each command that it is
/// asked to start, answers with the process id 4242, and records each stop.
#[derive(Default)]
struct Recording {
    calls: Rc<RefCell<Vec<String>>>,
}

impl Containment for Recording {
    fn start(&self, start: &Start) -> Result<u32, Error> {
        self.calls
            .borrow_mut()
            .push(format!("start {}: {}", start.component, start.command.join(" ")));
        Ok(4242)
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
        panic!("a test of the user directory waited")
    }
}

/// A temporary worktree and a temporary configuration home.
struct Fixture {
    worktree: tempfile::TempDir,
    config_home: tempfile::TempDir,
    containment: Recording,
}

impl Fixture {
    fn new() -> Fixture {
        Fixture {
            worktree: tempfile::tempdir().unwrap(),
            config_home: tempfile::tempdir().unwrap(),
            containment: Recording::default(),
        }
    }

    /// The user directory. It does not exist until a test writes a file.
    fn user_dir(&self) -> PathBuf {
        self.config_home.path().join("berth")
    }

    /// Writes `content` to the file `name` in the user directory, and returns
    /// the file's path.
    fn write(&self, name: &str, content: &str) -> PathBuf {
        std::fs::create_dir_all(self.user_dir()).unwrap();
        let path = self.user_dir().join(name);
        std::fs::write(&path, content).unwrap();
        path
    }

    /// A path in the worktree, as text for a Lua string. A Lua hook writes
    /// there to show that it ran.
    fn trace_path(&self) -> String {
        self.worktree.path().join("trace").to_str().unwrap().to_string()
    }

    /// The lines that Lua hooks wrote to the trace.
    fn trace(&self) -> Vec<String> {
        let text = std::fs::read_to_string(self.trace_path()).unwrap_or_default();
        text.lines().map(str::to_string).collect()
    }

    /// Lua source that defines `trace(line)`, which appends a line to the
    /// trace.
    fn trace_function(&self) -> String {
        format!(
            "local function trace(line)\n\
               local file = assert(io.open({:?}, 'a'))\n\
               file:write(line, '\\n')\n\
               file:close()\n\
             end\n",
            self.trace_path()
        )
    }

    /// The calls that the containment received.
    fn calls(&self) -> Vec<String> {
        self.containment.calls.borrow().clone()
    }

    fn env(&self) -> BTreeMap<String, String> {
        BTreeMap::from([(
            "XDG_CONFIG_HOME".to_string(),
            self.config_home.path().to_str().unwrap().to_string(),
        )])
    }

    /// Runs berth in the worktree with the fixture's configuration home, and
    /// returns what it printed with its result. Every port is free, so that
    /// no test probes a port of the machine.
    fn run_with(
        &self,
        components: &[Description],
        env: &BTreeMap<String, String>,
        args: &[&str],
    ) -> (String, Result<(), Error>) {
        let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        let mut out = Vec::new();
        let result = berth::run(Invocation {
            args: &args,
            root: Some(self.worktree.path()),
            components,
            env,
            containment: &self.containment,
            out: &mut out,
            machine: berth::Machine {
                clock: Some(&NoWaits),
                port_is_free: Some(&|_| true),
                ..Default::default()
            },
        });
        (String::from_utf8(out).unwrap(), result)
    }

    /// Runs berth with no components but those of the user directory, and
    /// returns what it printed.
    fn run(&self, args: &[&str]) -> Result<String, Error> {
        let (out, result) = self.run_with(&[], &self.env(), args);
        result.map(|()| out)
    }

    /// The message of the error that the command fails with.
    fn error(&self, args: &[&str]) -> String {
        self.run(args).expect_err("the command succeeded").to_string()
    }
}

#[test]
fn a_listed_lua_file_defines_a_component_whose_functions_are_its_hooks() {
    let fixture = Fixture::new();
    fixture.write("config.toml", "components = [\"greeter.lua\"]\n");
    fixture.write(
        "greeter.lua",
        &format!(
            "{}\
             return {{\n\
               name = 'greeter',\n\
               start = function(context) trace('start for ' .. context.settings.identity) end,\n\
             }}\n",
            fixture.trace_function()
        ),
    );

    let out = fixture.run(&["up"]).unwrap();

    assert_eq!(out, "greeter: started\n");
    let identity = berth::identity_for_root(&fixture.worktree.path().canonicalize().unwrap());
    assert_eq!(fixture.trace(), [format!("start for {identity}")]);
}

#[test]
fn one_file_defines_several_components() {
    let fixture = Fixture::new();
    fixture.write("config.toml", "components = [\"pair.lua\"]\n");
    fixture.write(
        "pair.lua",
        "return {\n\
           { name = 'first', start = function() end },\n\
           { name = 'second', start = function() end },\n\
         }\n",
    );

    assert_eq!(fixture.run(&["up"]).unwrap(), "first: started\nsecond: started\n");
}

#[test]
fn a_file_that_the_config_file_does_not_list_is_not_loaded() {
    let fixture = Fixture::new();
    fixture.write("config.toml", "components = [\"listed.lua\"]\n");
    fixture.write("listed.lua", "return { name = 'listed', start = function() end }\n");
    fixture.write(
        "draft.lua",
        &format!(
            "{}trace('draft loaded')\nreturn {{ name = 'draft', start = function() end }}\n",
            fixture.trace_function()
        ),
    );

    assert_eq!(fixture.run(&["up"]).unwrap(), "listed: started\n");
    assert_eq!(fixture.trace(), [] as [&str; 0]);
}

#[test]
fn an_unknown_field_of_the_config_file_is_an_error() {
    let fixture = Fixture::new();
    let config = fixture.write("config.toml", "componets = [\"greeter.lua\"]\n");
    fixture.write("greeter.lua", "return { name = 'greeter', start = function() end }\n");

    assert_eq!(
        fixture.error(&["up"]),
        format!("{}: unknown field \"componets\" (the fields are: components, container_program, default_options, instance_dir, port_mapper, values)", config.display())
    );
}

#[test]
fn a_components_field_that_is_not_a_list_of_file_names_is_an_error() {
    let fixture = Fixture::new();
    let config = fixture.write("config.toml", "components = \"greeter.lua\"\n");

    assert_eq!(
        fixture.error(&["up"]),
        format!("{}: the field \"components\" must be a list of file names", config.display())
    );
}

#[test]
fn a_config_file_that_is_not_toml_is_an_error_that_names_it() {
    let fixture = Fixture::new();
    let config = fixture.write("config.toml", "components = [\n");

    let error = fixture.error(&["up"]);

    assert!(error.starts_with(&format!("{}: ", config.display())), "{error}");
}

#[test]
fn a_lua_component_can_use_every_field_of_the_contract() {
    let fixture = Fixture::new();
    fixture.write("config.toml", "components = [\"full.lua\"]\n");
    fixture.write(
        "full.lua",
        &format!(
            "{}\
             return {{\n\
               {{\n\
                 name = 'full',\n\
                 after = {{ 'early' }},\n\
                 before = {{}},\n\
                 on_by_default = false,\n\
                 on = function(options) return #options.with == 0 end,\n\
                 off_message = 'full is off',\n\
                 ports = {{ 'web' }},\n\
                 configure = function(settings)\n\
                   trace('configure full')\n\
                   settings.greeting = 'hello'\n\
                   return settings\n\
                 end,\n\
                 restart_value = function(settings) return settings.greeting end,\n\
                 start = function(context)\n\
                   trace('start full, greeting ' .. context.settings.greeting)\n\
                   return {{ answer = 42 }}\n\
                 end,\n\
                 ready = function(context) return true end,\n\
                 status = function(context)\n\
                   trace('status full')\n\
                   return {{ state = 'stopped' }}\n\
                 end,\n\
                 stop = function(context) trace('stop full, down ' .. tostring(context.down)) end,\n\
                 logs = function(context) end,\n\
               }},\n\
               {{ name = 'early', start = function() trace('start early') end }},\n\
             }}\n",
            fixture.trace_function()
        ),
    );

    assert_eq!(fixture.run(&["up"]).unwrap(), "early: started\nfull: started\n");
    assert_eq!(
        fixture.trace(),
        ["configure full", "status full", "start early", "start full, greeting hello"]
    );
    let state = std::fs::read_to_string(fixture.worktree.path().join(".berth/state.json")).unwrap();
    let state: serde_json::Value = serde_json::from_str(&state).unwrap();
    assert_eq!(state["components"]["full"],
        serde_json::json!({ "state": { "answer": 42 }, "restart_value": "hello" }));

    fixture.run(&["stop"]).unwrap();
    assert_eq!(fixture.trace().last().unwrap(), "stop full, down false");
}

#[test]
fn a_description_from_lua_gets_the_checks_of_the_contract_and_the_error_names_the_file() {
    let fixture = Fixture::new();
    fixture.write("config.toml", "components = [\"typo.lua\", \"kind.lua\", \"order.lua\"]\n");
    let typo = fixture.write("typo.lua", "return { name = 'typo', strat = function() end }\n");

    let error = fixture.error(&["up"]);
    assert!(
        error.starts_with(&format!("{}: component typo: unknown field \"strat\" (", typo.display())),
        "{error}"
    );

    fixture.write("typo.lua", "return { name = 'typo' }\n");
    let kind = fixture.write("kind.lua", "return { name = 'kind', start = 'sleep 30' }\n");
    assert_eq!(
        fixture.error(&["up"]),
        format!(
            "{}: component kind: the field \"start\" must be a function, and it is text",
            kind.display()
        )
    );

    fixture.write("kind.lua", "return { name = 'kind' }\n");
    let order = fixture.write("order.lua", "return { name = 'order', after = { 'nobody' } }\n");
    assert_eq!(
        fixture.error(&["up"]),
        format!(
            "{}: component order: the field \"after\" names \"nobody\", and no component has \
             that name",
            order.display()
        )
    );
}

#[test]
fn a_component_with_the_name_of_another_of_the_user_directory_is_an_error_that_names_the_file() {
    let fixture = Fixture::new();
    fixture.write("config.toml", "components = [\"one.lua\", \"two.lua\"]\n");
    let one = fixture.write("one.lua", "return { name = 'web' }\n");
    let two = fixture.write("two.lua", "return { name = 'web' }\n");

    assert_eq!(
        fixture.error(&["up"]),
        format!(
            "{}: the component \"web\" has the same name as a component of {}",
            two.display(),
            one.display()
        )
    );

    fixture.write("two.lua", "return { { name = 'api' }, { name = 'api' } }\n");
    assert_eq!(
        fixture.error(&["up"]),
        format!(
            "{}: the component \"api\" has the same name as another component of this file",
            two.display()
        )
    );
}

#[test]
fn choices_that_are_not_a_list_of_texts_or_are_empty_make_the_file_a_broken_file() {
    let fixture = Fixture::new();
    fixture.write("config.toml", "components = [\"api.lua\"]\n");
    for (choices, shown) in [("{}", "[]"), ("\"oss\"", "\"oss\""), ("{ \"oss\", 7 }", "[\"oss\",7]")] {
        let file = fixture.write(
            "api.lua",
            &format!("return {{ name = \"api\", options = {{ {{ name = \"edition\", choices = {choices} }} }} }}\n"),
        );
        assert_eq!(
            fixture.error(&["up"]),
            format!(
                "{}: component api: the field \"options\": \"choices\" of the option \"edition\" must be a \
                 list of texts with at least one entry, and it is {shown}",
                file.display()
            )
        );
    }
}

#[test]
fn a_file_that_does_not_load_is_one_error_that_names_the_file() {
    let fixture = Fixture::new();
    fixture.write("config.toml", "components = [\"broken.lua\"]\n");
    let broken = fixture.write("broken.lua", "return { name = }\n");
    assert_eq!(
        fixture.error(&["up"]),
        format!("{}: broken.lua:1: unexpected symbol near '}}'", broken.display())
    );

    fixture.write("broken.lua", "local settings = nil\nreturn { name = settings.name }\n");
    assert_eq!(
        fixture.error(&["up"]),
        format!(
            "{}: broken.lua:2: attempt to index a nil value (local 'settings')",
            broken.display()
        )
    );

    fixture.write("broken.lua", "return 7\n");
    assert_eq!(
        fixture.error(&["up"]),
        format!(
            "{}: the file must return a component or a list of components, and it returned a \
             number",
            broken.display()
        )
    );

    std::fs::remove_file(&broken).unwrap();
    assert_eq!(
        fixture.error(&["up"]),
        format!("{}: No such file or directory (os error 2)", broken.display())
    );
}

/// A fixture whose user directory lists a file that loads, `good.lua`, with
/// the component `good`, and a file that does not, `broken.lua`. Returns the
/// fixture and the error that names the broken file.
fn with_a_broken_file() -> (Fixture, String) {
    let fixture = Fixture::new();
    fixture.write("config.toml", "components = [\"broken.lua\", \"good.lua\"]\n");
    let broken = fixture.write("broken.lua", "error('the proxy is not installed')\n");
    fixture.write(
        "good.lua",
        &format!(
            "{}\
             return {{\n\
               name = 'good',\n\
               start = function() trace('start good') end,\n\
               stop = function() trace('stop good') end,\n\
             }}\n",
            fixture.trace_function()
        ),
    );
    let error = format!("{}: the proxy is not installed", broken.display());
    (fixture, error)
}

#[test]
fn a_broken_file_stops_up_and_status_with_its_error_before_they_do_anything() {
    let (fixture, error) = with_a_broken_file();

    for command in ["up", "status"] {
        let (out, result) = fixture.run_with(&[], &fixture.env(), &[command]);

        assert_eq!(result.unwrap_err().to_string(), error, "berth {command}");
        assert_eq!(out, "", "berth {command}");
    }
    assert_eq!(fixture.trace(), [] as [&str; 0]);
    assert!(!fixture.worktree.path().join(".berth").exists());
}

#[test]
fn stop_goes_on_with_the_components_that_loaded_and_then_reports_the_broken_file() {
    let (fixture, error) = with_a_broken_file();

    let (out, result) = fixture.run_with(&[], &fixture.env(), &["stop"]);

    assert_eq!(fixture.trace(), ["stop good"]);
    assert_eq!(fixture.calls(), ["kill every process"]);
    let identity = berth::identity_for_root(&fixture.worktree.path().canonicalize().unwrap());
    assert_eq!(out, format!("stopped {identity}\n"));
    assert_eq!(result.unwrap_err().to_string(), error);
}

#[test]
fn stop_goes_on_when_the_config_file_is_broken() {
    let fixture = Fixture::new();
    let config = fixture.write("config.toml", "files = []\n");

    let (_, result) = fixture.run_with(&[], &fixture.env(), &["stop"]);

    assert_eq!(fixture.calls(), ["kill every process"]);
    assert_eq!(
        result.unwrap_err().to_string(),
        format!("{}: unknown field \"files\" (the fields are: components, container_program, default_options, instance_dir, port_mapper, values)", config.display())
    );
}

#[test]
fn help_still_prints_with_a_broken_file_and_the_error_follows_it() {
    let (fixture, error) = with_a_broken_file();

    let (out, result) = fixture.run_with(&[], &fixture.env(), &["--help"]);

    assert!(out.starts_with(berth::USAGE), "{out}");
    assert_eq!(component_lines(&out), ["good"], "{out}");
    assert_eq!(result.unwrap_err().to_string(), error);
}

#[test]
fn a_lua_component_declares_an_option_that_up_accepts_and_saves() {
    let fixture = Fixture::new();
    fixture.write("config.toml", "components = [\"backend.lua\"]\n");
    fixture.write(
        "backend.lua",
        &format!(
            "{}\
             return {{\n\
               name = 'backend',\n\
               options = {{\n\
                 {{ name = 'edition', value = 'KIND', default = 'oss', help = 'The edition to run' }},\n\
               }},\n\
               start = function(context) trace('edition ' .. context.settings.options.edition) end,\n\
             }}\n",
            fixture.trace_function()
        ),
    );

    fixture.run(&["up", "--edition", "ee"]).unwrap();

    assert_eq!(fixture.trace(), ["edition ee"]);
    let saved = std::fs::read_to_string(fixture.worktree.path().join(".berth/options.json")).unwrap();
    let saved: serde_json::Value = serde_json::from_str(&saved).unwrap();
    assert_eq!(saved["edition"], "ee");
    let help = fixture.run(&["--help"]).unwrap();
    assert!(help.contains("  --edition KIND  The edition to run (default: oss) [backend]\n"), "{help}");
}

#[test]
fn a_lua_component_with_an_empty_options_list_is_accepted() {
    let fixture = Fixture::new();
    fixture.write("config.toml", "components = [\"plain.lua\"]\n");
    fixture.write("plain.lua", "return { name = 'plain', options = {}, start = function() end }\n");

    assert_eq!(fixture.run(&["up"]).unwrap(), "plain: started\n");
}

#[test]
fn an_error_that_a_lua_hook_raises_with_a_message_is_shown_as_that_message() {
    let fixture = Fixture::new();
    fixture.write("config.toml", "components = [\"token.lua\"]\n");
    fixture.write(
        "token.lua",
        "return {\n\
           name = 'token',\n\
           configure = function(settings) error('set TOKEN before you run berth up') end,\n\
         }\n",
    );

    assert_eq!(fixture.error(&["up"]), "set TOKEN before you run berth up");
}

#[test]
fn a_mistake_in_a_lua_hook_is_an_error_with_its_position_in_the_file() {
    let fixture = Fixture::new();
    fixture.write("config.toml", "components = [\"slip.lua\"]\n");
    fixture.write(
        "slip.lua",
        "return {\n\
           name = 'slip',\n\
           start = function(context) return context.nothing.here end,\n\
         }\n",
    );

    assert_eq!(
        fixture.error(&["up"]),
        "slip.lua:3: attempt to index a nil value (field 'nothing')"
    );
}

#[test]
fn without_a_user_directory_berth_behaves_as_it_does_with_an_empty_one() {
    let absent = Fixture::new();
    let empty = Fixture::new();
    std::fs::create_dir_all(empty.user_dir()).unwrap();
    let empty_config = Fixture::new();
    empty_config.write("config.toml", "");
    let no_variables = Fixture::new();

    for fixture in [&absent, &empty, &empty_config] {
        let root = fixture.worktree.path().canonicalize().unwrap();
        assert_eq!(
            fixture.error(&["up"]),
            format!(
                "nothing is configured for this repository: no configuration that applies to {root} \
                 defines a component. Configuration can go in any of three places:\n\
                 \x20 {root}/berth.toml, for everyone who uses the repository\n\
                 \x20 {user}/config.toml, for you in every repository\n\
                 \x20 {user}/projects/NAME/config.toml, for you in the repositories that the project names",
                root = root.display(),
                user = fixture.user_dir().display(),
            )
        );
        assert!(fixture.run(&["stop"]).is_ok());
    }
    // Nothing says where the user directory is.
    let (out, result) = no_variables.run_with(&[], &BTreeMap::new(), &["up"]);
    let root = no_variables.worktree.path().canonicalize().unwrap();
    let expected = format!(
        "nothing is configured for this repository: no configuration that applies to {root} defines \
         a component. Configuration can go in any of three places:\n\
         \x20 {root}/berth.toml, for everyone who uses the repository\n\
         \x20 config.toml of the user directory, for you in every repository\n\
         \x20 projects/NAME/config.toml of the user directory, for you in the repositories that the \
         project names",
        root = root.display(),
    );
    assert_eq!((out.as_str(), result.map_err(|error| error.to_string())), ("", Err(expected)));
    assert!(no_variables.run_with(&[], &BTreeMap::new(), &["stop"]).1.is_ok());
    assert!(!absent.user_dir().exists(), "berth created the user directory");
}

#[test]
fn the_user_directory_is_under_dot_config_in_home_unless_xdg_config_home_is_absolute() {
    let fixture = Fixture::new();
    let home = fixture.config_home.path();
    let dir = home.join(".config/berth");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("config.toml"), "components = [\"home.lua\"]\n").unwrap();
    std::fs::write(dir.join("home.lua"), "return { name = 'from-home', start = function() end }\n")
        .unwrap();
    fixture.write("config.toml", "components = [\"xdg.lua\"]\n");
    fixture.write("xdg.lua", "return { name = 'from-xdg', start = function() end }\n");
    let home = home.to_str().unwrap().to_string();
    let env = |xdg: Option<&str>| {
        let mut env = BTreeMap::from([("HOME".to_string(), home.clone())]);
        if let Some(xdg) = xdg {
            env.insert("XDG_CONFIG_HOME".to_string(), xdg.to_string());
        }
        env
    };

    let (out, _) = fixture.run_with(&[], &env(None), &["status"]);
    assert!(out.contains("\nfrom-home: stopped\n"), "{out}");
    // A relative path, which from the test's working directory names nothing.
    let (out, _) = fixture.run_with(&[], &env(Some("relative/config")), &["status"]);
    assert!(out.contains("\nfrom-home: stopped\n"), "{out}");
    let (out, _) = fixture.run_with(&[], &env(Some(&home)), &["status"]);
    assert!(out.contains("\nfrom-xdg: stopped\n"), "{out}");
}

#[test]
fn a_lua_hook_starts_and_stops_processes_through_the_helpers() {
    let fixture = Fixture::new();
    fixture.write("config.toml", "components = [\"server.lua\"]\n");
    fixture.write(
        "server.lua",
        "return {\n\
           name = 'server',\n\
           start = function(context)\n\
             return { pid = berth.start_process('server', { 'serve', '--port', '8080' }) }\n\
           end,\n\
           stop = function(context) berth.stop_processes('server') end,\n\
         }\n",
    );

    fixture.run(&["up"]).unwrap();

    assert_eq!(fixture.calls(), ["start server: serve --port 8080"]);
    let state = std::fs::read_to_string(fixture.worktree.path().join(".berth/state.json")).unwrap();
    let state: serde_json::Value = serde_json::from_str(&state).unwrap();
    assert_eq!(state["components"]["server"]["state"], serde_json::json!({ "pid": 4242 }));

    fixture.run(&["stop"]).unwrap();
    assert_eq!(fixture.calls()[1..], ["kill server", "kill every process"]);
}

#[test]
fn a_helper_called_wrongly_or_outside_a_hook_is_an_error_that_says_so() {
    let fixture = Fixture::new();
    fixture.write("config.toml", "components = [\"server.lua\"]\n");
    fixture.write(
        "server.lua",
        "return { name = 'server', start = function() berth.start_process('serve --port 8080') end }\n",
    );
    assert_eq!(
        fixture.error(&["up"]),
        "berth.start_process takes a component's name and a command, which is a list of the \
         program and its arguments"
    );

    let server = fixture.write("server.lua", "berth.stop_processes('server')\nreturn { name = 'server' }\n");
    assert_eq!(
        fixture.error(&["up"]),
        format!("{}: berth.stop_processes can be called only from a hook", server.display())
    );
}

#[test]
fn every_helper_called_with_the_wrong_arguments_is_an_error_that_says_what_the_helper_takes() {
    let command = "a command, which is a list of the program and its arguments";
    let timeout = "optionally a timeout in seconds, which is more than 0";
    let calls = [
        ("listens('localhost')", format!("a host, a port from 1 to 65535, and {timeout}")),
        ("listens('localhost', 70000)", format!("a host, a port from 1 to 65535, and {timeout}")),
        ("listens('localhost', 80, 0)", format!("a host, a port from 1 to 65535, and {timeout}")),
        (
            "http_status(80)",
            format!(
                "a URL of the form http://HOST[:PORT][/PATH], without a user name, and {timeout}; \
                 https is not supported"
            ),
        ),
        ("start_process('server', {})", format!("a component's name and {command}")),
        ("start_process('server', { 1 })", format!("a component's name and {command}")),
        ("stop_processes()", "a component's name".to_string()),
        ("stop_processes('server', nil)", "a component's name".to_string()),
        ("port('server')", "a component's name and a port's label".to_string()),
        ("ports_in_use({})", "a component's name".to_string()),
        (
            "mark_port_unused('server', 'web')",
            "the settings, a component's name, and a port's label".to_string(),
        ),
        ("has_processes(1)", "a component's name".to_string()),
        ("print()", "a text".to_string()),
        ("container_check({ name = 'db' })", "a container definition and the settings".to_string()),
        ("container_start('db', {})", "a container definition and the hook's context".to_string()),
        ("container_stop({ name = 'db' }, 1)", "a container definition and the hook's context".to_string()),
        ("container_status()", "a container definition and the hook's context".to_string()),
        ("container_ready({ name = 'db' })", "a container definition and the hook's context".to_string()),
        ("container_logs(nil, {})", "a container definition and the hook's context".to_string()),
    ];
    let fixture = Fixture::new();
    fixture.write("config.toml", "components = [\"server.lua\"]\n");
    for (call, takes) in calls {
        fixture.write(
            "server.lua",
            &format!("return {{ name = 'server', start = function() berth.{call} end }}\n"),
        );
        let helper = call.split_once('(').unwrap().0;
        assert_eq!(fixture.error(&["up"]), format!("berth.{helper} takes {takes}"), "berth.{call}");
    }
}

/// A text with a single quote, a space, and a newline, as a Lua string and
/// as itself.
const AWKWARD: (&str, &str) = (r#""it's a\nfile name""#, "it's a\nfile name");

/// What `sh` prints for `printf %s WORD`, where `word` is the content of
/// the file `file` of the worktree, which Lua code wrote.
fn read_back_by_sh(fixture: &Fixture, file: &str) -> String {
    let word = std::fs::read_to_string(fixture.worktree.path().join(file)).unwrap();
    let output = std::process::Command::new("sh").arg("-c").arg(format!("printf %s {word}")).output().unwrap();
    assert!(output.status.success(), "sh failed for {word}");
    String::from_utf8(output.stdout).unwrap()
}

/// Lua source that defines `keep(file, text)`, which writes the text to the
/// file `file` of the fixture's worktree.
fn keep_function(fixture: &Fixture) -> String {
    format!(
        "local function keep(file, text)\n\
           local out = assert(io.open({:?} .. '/' .. file, 'w'))\n\
           out:write(text)\n\
           out:close()\n\
         end\n",
        fixture.worktree.path().to_str().unwrap()
    )
}

#[test]
fn shell_quote_returns_a_text_that_sh_reads_back_as_the_original() {
    let fixture = Fixture::new();
    fixture.write("config.toml", "components = [\"server.lua\"]\n");
    let (lua, text) = AWKWARD;
    fixture.write(
        "server.lua",
        &format!(
            "{}return {{ name = 'server', start = function()\n\
               keep('quoted', berth.shell_quote({lua}))\n\
               keep('plain', berth.shell_quote('plain'))\n\
               keep('empty', berth.shell_quote(''))\n\
             end }}\n",
            keep_function(&fixture)
        ),
    );

    fixture.run(&["up"]).unwrap();

    assert_eq!(read_back_by_sh(&fixture, "quoted"), text);
    assert_eq!(std::fs::read_to_string(fixture.worktree.path().join("plain")).unwrap(), "'plain'");
    assert_eq!(read_back_by_sh(&fixture, "empty"), "");
}

#[test]
fn a_helper_that_needs_no_instance_can_be_called_while_a_file_loads() {
    let fixture = Fixture::new();
    fixture.write("config.toml", "components = [\"server.lua\"]\n");
    let (lua, text) = AWKWARD;
    fixture.write(
        "server.lua",
        &format!(
            "{}keep('quoted', berth.shell_quote({lua}))\nreturn {{ name = 'server' }}\n",
            keep_function(&fixture)
        ),
    );

    fixture.run(&["status"]).unwrap();

    assert_eq!(read_back_by_sh(&fixture, "quoted"), text);
}

#[test]
fn shell_quote_called_with_anything_but_one_text_is_an_error_that_says_what_it_takes() {
    let fixture = Fixture::new();
    fixture.write("config.toml", "components = [\"server.lua\"]\n");
    for arguments in ["", "7", "{ 'a' }", "nil", "'a', 'b'"] {
        fixture.write(
            "server.lua",
            &format!("return {{ name = 'server', start = function() berth.shell_quote({arguments}) end }}\n"),
        );
        assert_eq!(fixture.error(&["up"]), "berth.shell_quote takes a text", "in a hook: {arguments}");

        let server = fixture.write(
            "server.lua",
            &format!("berth.shell_quote({arguments})\nreturn {{ name = 'server' }}\n"),
        );
        assert_eq!(
            fixture.error(&["up"]),
            format!("{}: berth.shell_quote takes a text", server.display()),
            "while the file loads: {arguments}"
        );
    }
}

/// Runs `up` with a component whose start hook evaluates each of the Lua
/// expressions `expressions`, and returns what `tostring` gives for each.
fn values_in_a_start_hook(fixture: &Fixture, expressions: &[&str]) -> Vec<String> {
    fixture.write("config.toml", "components = [\"server.lua\"]\n");
    let lines: String = expressions.iter().map(|expression| format!("trace(tostring({expression}))\n")).collect();
    fixture.write(
        "server.lua",
        &format!("{}return {{ name = 'server', start = function()\n{lines}end }}\n", fixture.trace_function()),
    );
    fixture.run(&["up"]).unwrap();
    fixture.trace()
}

#[test]
fn file_exists_is_true_for_a_file_and_for_a_directory_and_false_for_nothing() {
    let fixture = Fixture::new();
    let root = fixture.worktree.path();
    std::fs::create_dir(root.join("data")).unwrap();
    std::fs::write(root.join("data/notes"), "one\n").unwrap();
    let absolute = |name: &str| format!("berth.file_exists({:?})", root.join(name).to_str().unwrap());

    let values = values_in_a_start_hook(
        &fixture,
        &[
            "berth.file_exists('data/notes')",
            "berth.file_exists('data')",
            "berth.file_exists('data/nothing')",
            "berth.file_exists('data/notes/below')",
            &absolute("data/notes"),
            &absolute("nothing"),
        ],
    );

    assert_eq!(values, ["true", "true", "false", "false", "true", "false"]);
}

/// Makes a file with the content `content` at `path` that its owner cannot
/// read. Returns false when the test can read it all the same, as the user
/// root can.
fn write_unreadable(path: &Path, content: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;

    std::fs::write(path, content).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o000)).unwrap();
    std::fs::read(path).is_err()
}

#[test]
fn is_readable_file_is_true_for_a_file_that_can_be_read_and_false_for_a_directory_and_for_nothing() {
    let fixture = Fixture::new();
    let root = fixture.worktree.path();
    std::fs::create_dir(root.join("data")).unwrap();
    std::fs::write(root.join("data/notes"), "one\n").unwrap();
    let unreadable = write_unreadable(&root.join("data/sealed"), "one\n");
    let absolute = format!("berth.is_readable_file({:?})", root.join("data/notes").to_str().unwrap());

    let values = values_in_a_start_hook(
        &fixture,
        &[
            "berth.is_readable_file('data/notes')",
            "berth.is_readable_file('data')",
            "berth.is_readable_file('data/nothing')",
            &absolute,
            "berth.is_readable_file('data/sealed')",
        ],
    );

    assert_eq!(values[..4], ["true", "false", "false", "true"]);
    if unreadable {
        assert_eq!(values[4], "false");
    }
}

#[test]
fn read_file_returns_the_text_of_a_file_and_nil_when_there_is_no_file() {
    let fixture = Fixture::new();
    let root = fixture.worktree.path();
    std::fs::create_dir(root.join("data")).unwrap();
    std::fs::write(root.join("data/notes"), "one\n\ntwo, with no newline at the end").unwrap();
    std::fs::write(root.join("data/empty"), "").unwrap();
    fixture.write("config.toml", "components = [\"server.lua\"]\n");
    fixture.write(
        "server.lua",
        &format!(
            "{}{}return {{ name = 'server', start = function()\n\
               keep('relative', berth.read_file('data/notes'))\n\
               keep('absolute', berth.read_file({:?}))\n\
               trace(berth.read_file('data/empty') == '' and 'an empty text' or 'not an empty text')\n\
               trace(tostring(berth.read_file('data/nothing')))\n\
             end }}\n",
            keep_function(&fixture),
            fixture.trace_function(),
            root.join("data/notes").to_str().unwrap(),
        ),
    );

    fixture.run(&["up"]).unwrap();

    for copy in ["relative", "absolute"] {
        let text = std::fs::read_to_string(root.join(copy)).unwrap();
        assert_eq!(text, "one\n\ntwo, with no newline at the end", "{copy}");
    }
    assert_eq!(fixture.trace(), ["an empty text", "nil"]);
}

#[test]
fn read_file_fails_for_a_file_that_exists_and_cannot_be_read() {
    let fixture = Fixture::new();
    let root = fixture.worktree.path().canonicalize().unwrap();
    std::fs::create_dir(root.join("data")).unwrap();
    let unreadable = write_unreadable(&root.join("sealed"), "one\n");
    std::fs::write(root.join("binary"), [0xff, 0xfe]).unwrap();
    fixture.write("config.toml", "components = [\"server.lua\"]\n");
    let error_for = |path: &str| {
        fixture.write(
            "server.lua",
            &format!("return {{ name = 'server', start = function() berth.read_file('{path}') end }}\n"),
        );
        fixture.error(&["up"])
    };

    assert_eq!(
        error_for("data"),
        format!("cannot read {}: Is a directory (os error 21)", root.join("data").display())
    );
    assert_eq!(
        error_for("binary"),
        format!("cannot read {}: stream did not contain valid UTF-8", root.join("binary").display())
    );
    if unreadable {
        assert_eq!(
            error_for("sealed"),
            format!("cannot read {}: Permission denied (os error 13)", root.join("sealed").display())
        );
    }
}

#[test]
fn absolute_path_returns_an_absolute_path_unchanged_and_a_relative_path_below_the_root_of_the_worktree() {
    let fixture = Fixture::new();
    let root = fixture.worktree.path().canonicalize().unwrap();

    let values = values_in_a_start_hook(
        &fixture,
        &[
            "berth.absolute_path('/etc/hosts')",
            "berth.absolute_path('/no/such/../file')",
            "berth.absolute_path('data/notes')",
            "berth.absolute_path('no such file')",
        ],
    );

    let below = |path: &str| root.join(path).to_str().unwrap().to_string();
    assert_eq!(values, ["/etc/hosts", "/no/such/../file", &below("data/notes"), &below("no such file")]);
}

/// The names of the entries of the directory `dir`, in order.
fn entries(dir: &Path) -> Vec<String> {
    let names = std::fs::read_dir(dir).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap());
    let mut names: Vec<String> = names.collect();
    names.sort();
    names
}

#[test]
fn write_file_makes_a_new_file_and_replaces_the_content_of_an_existing_one() {
    use std::os::unix::fs::PermissionsExt;

    let fixture = Fixture::new();
    let root = fixture.worktree.path();
    std::fs::create_dir(root.join("data")).unwrap();
    std::fs::write(root.join("data/old"), "the old content, which is longer than the new\n").unwrap();
    std::fs::set_permissions(root.join("data/old"), std::fs::Permissions::from_mode(0o750)).unwrap();

    let values = values_in_a_start_hook(
        &fixture,
        &[
            "berth.write_file('data/new', 'one\\ntwo')",
            "berth.write_file('data/old', 'new\\n')",
            "berth.write_file('data/empty', '')",
            &format!("berth.write_file({:?}, 'three')", root.join("data/absolute").to_str().unwrap()),
        ],
    );

    assert_eq!(values, ["nil", "nil", "nil", "nil"]);
    let read = |name: &str| std::fs::read_to_string(root.join("data").join(name)).unwrap();
    assert_eq!(
        [read("new"), read("old"), read("empty"), read("absolute")],
        ["one\ntwo", "new\n", "", "three"]
    );
    assert_eq!(entries(&root.join("data")), ["absolute", "empty", "new", "old"], "no temporary file is left");
    let mode = |name: &str| std::fs::metadata(root.join("data").join(name)).unwrap().permissions().mode() & 0o7777;
    assert_eq!((mode("old"), mode("new")), (0o750, 0o644));
}

#[test]
fn write_file_puts_a_new_file_at_the_path_and_never_changes_the_file_that_was_there() {
    let fixture = Fixture::new();
    let root = fixture.worktree.path();
    std::fs::write(root.join("notes"), "old\n").unwrap();
    // A second name of the old file shows what a reader that has the old
    // file open goes on reading.
    std::fs::hard_link(root.join("notes"), root.join("the old file")).unwrap();

    values_in_a_start_hook(&fixture, &["berth.write_file('notes', 'new\\n')"]);

    assert_eq!(std::fs::read_to_string(root.join("notes")).unwrap(), "new\n");
    assert_eq!(std::fs::read_to_string(root.join("the old file")).unwrap(), "old\n");
}

#[test]
fn a_reader_sees_the_whole_old_content_or_the_whole_new_content_while_write_file_writes() {
    use std::sync::atomic::{AtomicBool, Ordering};

    let fixture = Fixture::new();
    std::fs::create_dir(fixture.worktree.path().join("data")).unwrap();
    let file = fixture.worktree.path().join("data/big");
    let (first, second) = ("a".repeat(4_000_000), "b".repeat(3_000_000));
    std::fs::write(&file, &second).unwrap();
    fixture.write("config.toml", "components = [\"server.lua\"]\n");
    fixture.write(
        "server.lua",
        "return { name = 'server', start = function()\n\
           local first, second = string.rep('a', 4000000), string.rep('b', 3000000)\n\
           for round = 1, 30 do\n\
             berth.write_file('data/big', first)\n\
             berth.write_file('data/big', second)\n\
           end\n\
         end }\n",
    );
    let done = AtomicBool::new(false);

    let (seen, torn) = std::thread::scope(|scope| {
        let reader = scope.spawn(|| {
            let (mut seen, mut torn) = ([false, false], Vec::new());
            while !done.load(Ordering::Relaxed) {
                match std::fs::read_to_string(&file) {
                    Ok(text) if text == first => seen[0] = true,
                    Ok(text) if text == second => seen[1] = true,
                    Ok(text) => torn.push(format!("{} bytes", text.len())),
                    Err(error) => torn.push(error.to_string()),
                }
            }
            (seen, torn)
        });
        let result = fixture.run(&["up"]);
        done.store(true, Ordering::Relaxed);
        result.unwrap();
        reader.join().unwrap()
    });

    assert_eq!(torn, Vec::<String>::new(), "what a reader found that was neither content");
    assert_eq!(seen, [true, true], "the reader read during the writes");
    assert_eq!(entries(&fixture.worktree.path().join("data")), ["big"]);
}

#[test]
fn write_file_that_cannot_write_fails_with_the_path_and_the_reason_and_leaves_no_temporary_file() {
    let fixture = Fixture::new();
    let root = fixture.worktree.path().canonicalize().unwrap();
    std::fs::create_dir_all(root.join("data/taken")).unwrap();
    std::fs::write(root.join("data/taken/kept"), "kept\n").unwrap();
    fixture.write("config.toml", "components = [\"server.lua\"]\n");
    let error_for = |path: &str| {
        fixture.write(
            "server.lua",
            &format!("return {{ name = 'server', start = function() berth.write_file('{path}', 'new') end }}\n"),
        );
        fixture.error(&["up"])
    };

    // The temporary file is written, and then cannot take the place of a
    // directory.
    assert_eq!(
        error_for("data/taken"),
        format!("cannot write {}: Is a directory (os error 21)", root.join("data/taken").display())
    );
    assert_eq!(
        error_for("absent/notes"),
        format!("cannot write {}: No such file or directory (os error 2)", root.join("absent/notes").display())
    );
    assert_eq!(
        error_for("data/taken/kept/below"),
        format!("cannot write {}: Not a directory (os error 20)", root.join("data/taken/kept/below").display())
    );
    // The directory `.berth` is berth's own.
    assert_eq!(entries(&root), [".berth", "data"]);
    assert_eq!(entries(&root.join("data")), ["taken"]);
    assert_eq!(entries(&root.join("data/taken")), ["kept"]);
    assert_eq!(std::fs::read_to_string(root.join("data/taken/kept")).unwrap(), "kept\n");
}

#[test]
fn a_file_helper_called_with_the_wrong_arguments_is_an_error_that_says_what_it_takes() {
    let fixture = Fixture::new();
    fixture.write("config.toml", "components = [\"server.lua\"]\n");
    let calls = [
        ("file_exists()", "a path"),
        ("file_exists(7)", "a path"),
        ("is_readable_file(nil)", "a path"),
        ("is_readable_file('a', 'b')", "a path"),
        ("read_file({ 'a' })", "a path"),
        ("read_file('a', 'r')", "a path"),
        ("write_file('a')", "a path and a text"),
        ("write_file('a', 7)", "a path and a text"),
        ("write_file('a', 'text', true)", "a path and a text"),
        ("absolute_path()", "a path"),
        ("absolute_path(true)", "a path"),
    ];
    for (call, takes) in calls {
        let helper = call.split_once('(').unwrap().0;
        fixture.write(
            "server.lua",
            &format!("return {{ name = 'server', start = function() berth.{call} end }}\n"),
        );
        assert_eq!(fixture.error(&["up"]), format!("berth.{helper} takes {takes}"), "in a hook: {call}");

        let server = fixture.write("server.lua", &format!("berth.{call}\nreturn {{ name = 'server' }}\n"));
        assert_eq!(
            fixture.error(&["up"]),
            format!("{}: berth.{helper} takes {takes}", server.display()),
            "while the file loads: {call}"
        );
    }
    assert_eq!(entries(fixture.worktree.path()), [".berth"], "no call wrote a file");
}

/// Lua source that calls each file helper with a path that is relative to
/// the root of the worktree, and writes one line for each result to the
/// file `results/NAME` of the worktree. The worktree must have the file
/// `data/notes` with the content `one`, and the directory `results`.
fn calls_of_every_file_helper(name: &str) -> String {
    format!(
        "berth.write_file('results/{name}', table.concat({{\n\
           tostring(berth.file_exists('data/notes')),\n\
           tostring(berth.is_readable_file('data')),\n\
           berth.read_file('data/notes'),\n\
           berth.absolute_path('data/notes'),\n\
         }}, '\\n'))\n"
    )
}

/// What [`calls_of_every_file_helper`] writes for the worktree at `root`.
fn results_of_every_file_helper(root: &Path) -> String {
    format!("true\nfalse\none\n{}", root.canonicalize().unwrap().join("data/notes").display())
}

#[test]
fn the_file_helpers_can_be_called_while_a_file_loads() {
    let fixture = Fixture::new();
    let root = fixture.worktree.path();
    std::fs::create_dir(root.join("data")).unwrap();
    std::fs::create_dir(root.join("results")).unwrap();
    std::fs::write(root.join("data/notes"), "one").unwrap();
    fixture.write("config.toml", "components = [\"server.lua\"]\n");
    fixture.write("server.lua", &format!("{}return {{ name = 'server' }}\n", calls_of_every_file_helper("loading")));

    fixture.run(&["status"]).unwrap();

    assert_eq!(std::fs::read_to_string(root.join("results/loading")).unwrap(), results_of_every_file_helper(root));
}

#[test]
fn a_file_helper_fails_for_a_relative_path_and_works_for_an_absolute_path_when_berth_runs_in_no_worktree() {
    let fixture = Fixture::new();
    let outside = tempfile::tempdir().unwrap();
    let notes = outside.path().join("notes");
    std::fs::write(&notes, "one").unwrap();
    fixture.write("config.toml", "components = [\"server.lua\"]\n");
    let help_for = |lua: &str| {
        let server = fixture.write("server.lua", &format!("{lua}\nreturn {{ name = 'server' }}\n"));
        let mut out = Vec::new();
        let result = berth::run(Invocation {
            args: &["--help".to_string()],
            root: None,
            components: &[],
            env: &fixture.env(),
            containment: &fixture.containment,
            out: &mut out,
            machine: berth::Machine::default(),
        });
        (server, result.map_err(|error| error.to_string()))
    };

    let calls = [
        "file_exists('notes')",
        "is_readable_file('notes')",
        "read_file('notes')",
        "write_file('notes', 'two')",
        "absolute_path('notes')",
    ];
    for call in calls {
        let (server, result) = help_for(&format!("berth.{call}"));
        let expected = format!(
            "{}: cannot resolve the relative path notes: the current directory is not in a git worktree",
            server.display()
        );
        assert_eq!(result, Err(expected), "{call}");
    }

    let notes = notes.to_str().unwrap();
    let (_, result) = help_for(&format!(
        "assert(berth.file_exists({notes:?}) and berth.is_readable_file({notes:?}))\n\
         assert(berth.absolute_path({notes:?}) == {notes:?})\n\
         berth.write_file({notes:?}, berth.read_file({notes:?}) .. ' and two')"
    ));
    assert_eq!(result, Ok(()));
    assert_eq!(std::fs::read_to_string(notes).unwrap(), "one and two");
}

/// A fixture whose user directory lists two files that each add the option
/// `--mode`: `first.lua`, with the component `first`, and `second.lua`, with
/// the component `second`. Returns the fixture and the error that names the
/// later file.
fn with_two_files_that_add_one_option() -> (Fixture, String) {
    let fixture = Fixture::new();
    fixture.write("config.toml", "components = [\"first.lua\", \"second.lua\"]\n");
    for name in ["first", "second"] {
        fixture.write(
            &format!("{name}.lua"),
            &format!(
                "{}\
                 return {{\n\
                   name = '{name}',\n\
                   options = {{ {{ name = 'mode' }} }},\n\
                   stop = function() trace('stop {name}') end,\n\
                 }}\n",
                fixture.trace_function()
            ),
        );
    }
    let error = format!(
        "{}: component second: the field \"options\": the component first already adds the option \
         --mode",
        fixture.user_dir().join("second.lua").display()
    );
    (fixture, error)
}

#[test]
fn a_file_that_adds_an_option_of_an_earlier_file_is_a_broken_file_and_stop_and_down_go_on() {
    for command in ["stop", "down"] {
        let (fixture, error) = with_two_files_that_add_one_option();

        let (_, result) = fixture.run_with(&[], &fixture.env(), &[command]);

        assert_eq!(fixture.trace(), ["stop first"], "berth {command}");
        assert_eq!(fixture.calls(), ["kill every process"], "berth {command}");
        assert_eq!(result.unwrap_err().to_string(), error, "berth {command}");
    }
}

#[test]
fn help_lists_the_components_that_loaded_when_two_files_add_one_option() {
    let (fixture, error) = with_two_files_that_add_one_option();

    let (out, result) = fixture.run_with(&[], &fixture.env(), &["--help"]);

    assert_eq!(component_lines(&out), ["first"], "{out}");
    assert_eq!(result.unwrap_err().to_string(), error);
}

#[test]
fn stop_and_down_call_the_stop_hook_of_a_file_that_names_a_component_of_a_broken_file() {
    for command in ["stop", "down"] {
        let fixture = Fixture::new();
        fixture.write("config.toml", "components = [\"a.lua\", \"b.lua\", \"c.lua\"]\n");
        let broken = fixture.write("a.lua", "error('a is not installed')\n");
        for (name, order) in [("b", "after = { 'a' }"), ("c", "before = { 'b' }")] {
            fixture.write(
                &format!("{name}.lua"),
                &format!(
                    "{}\
                     return {{\n\
                       name = '{name}',\n\
                       {order},\n\
                       stop = function() trace('stop {name}') end,\n\
                     }}\n",
                    fixture.trace_function()
                ),
            );
        }

        let (_, result) = fixture.run_with(&[], &fixture.env(), &[command]);

        // The name that no component has orders nothing; c is before b.
        assert_eq!(fixture.trace(), ["stop b", "stop c"], "berth {command}");
        assert_eq!(fixture.calls(), ["kill every process"], "berth {command}");
        assert_eq!(
            result.unwrap_err().to_string(),
            format!("{}: a is not installed", broken.display()),
            "berth {command}"
        );
    }
}

/// The lines of the components in `help`, without the lines of their files.
fn component_lines(help: &str) -> Vec<&str> {
    let heading = "\nComponents, each under the file that defines it:\n";
    let section = &help[help.find(heading).expect("the help has no components") + heading.len()..];
    let section = section.split("\n\n").next().unwrap_or_default();
    section.lines().filter_map(|line| line.strip_prefix("    ")).collect()
}

/// What `tostring` gives for each Lua expression of `expressions`, evaluated
/// in a start hook of a component file. An expression can call [`SHOW`].
fn evaluated_in_a_hook(expressions: &[&str]) -> Vec<String> {
    let fixture = Fixture::new();
    fixture.write("config.toml", "components = [\"server.lua\"]\n");
    let lines: String = expressions.iter().map(|expression| format!("trace(tostring({expression}))\n")).collect();
    fixture.write(
        "server.lua",
        &format!(
            "{}{SHOW}return {{ name = 'server', start = function()\n{lines}end }}\n",
            fixture.trace_function()
        ),
    );
    fixture.run(&["up"]).unwrap();
    fixture.trace()
}

/// Lua source that defines `show(variables)`, which returns the entries of
/// a table of variables as `NAME=VALUE`, in the order of the names, with a
/// space between two entries.
const SHOW: &str = "local function show(variables)\n\
       local names = {}\n\
       for name in pairs(variables) do names[#names + 1] = name end\n\
       table.sort(names)\n\
       local entries = {}\n\
       for _, name in ipairs(names) do entries[#entries + 1] = name .. '=' .. variables[name] end\n\
       return table.concat(entries, ' ')\n\
     end\n";

/// Asserts that each call of `calls`, such as `dns_label(7)`, fails with the
/// message that the helper takes `takes`, in a hook and while a file loads.
fn assert_each_call_says_what_the_helper_takes(calls: &[&str], takes: &str) {
    let fixture = Fixture::new();
    fixture.write("config.toml", "components = [\"server.lua\"]\n");
    for call in calls {
        let helper = call.split_once('(').unwrap().0;
        let message = format!("berth.{helper} takes {takes}");
        fixture.write(
            "server.lua",
            &format!("return {{ name = 'server', start = function() berth.{call} end }}\n"),
        );
        assert_eq!(fixture.error(&["up"]), message, "in a hook: {call}");

        let server = fixture.write("server.lua", &format!("berth.{call}\nreturn {{ name = 'server' }}\n"));
        assert_eq!(
            fixture.error(&["up"]),
            format!("{}: {message}", server.display()),
            "while the file loads: {call}"
        );
    }
}

#[test]
fn dns_label_returns_a_lower_case_label_of_at_most_63_characters_or_nil_when_nothing_remains() {
    let long = "a".repeat(70);
    let cut_at_a_hyphen = format!("{}_{}", "a".repeat(62), "b".repeat(5));
    let values = evaluated_in_a_hook(&[
        "berth.dns_label('My Project_2')",
        "berth.dns_label('--feature/ABC  (copy)--')",
        "berth.dns_label('caf\u{e9}s')",
        "berth.dns_label('plain')",
        "berth.dns_label('***')",
        "berth.dns_label('')",
        &format!("berth.dns_label('{long}')"),
        &format!("berth.dns_label('{cut_at_a_hyphen}')"),
    ]);

    assert_eq!(
        values,
        [
            "my-project-2",
            "feature-abc-copy",
            "caf-s",
            "plain",
            "nil",
            "nil",
            &"a".repeat(63),
            &"a".repeat(62),
        ]
    );
}

#[test]
fn dns_label_called_with_anything_but_one_text_is_an_error_that_says_what_it_takes() {
    assert_each_call_says_what_the_helper_takes(
        &["dns_label()", "dns_label(7)", "dns_label(nil)", "dns_label('a', 'b')"],
        "a text",
    );
}

#[test]
fn connect_host_returns_the_loopback_address_for_a_host_that_means_every_interface_and_any_other_host_unchanged() {
    let values = evaluated_in_a_hook(&[
        "berth.connect_host(nil)",
        "berth.connect_host('')",
        "berth.connect_host('0.0.0.0')",
        "berth.connect_host('::')",
        "berth.connect_host('192.168.1.5')",
        "berth.connect_host('::1')",
        "berth.connect_host('localhost')",
        "berth.connect_host('db.example.com')",
    ]);

    assert_eq!(
        values,
        ["127.0.0.1", "127.0.0.1", "127.0.0.1", "127.0.0.1", "192.168.1.5", "::1", "localhost", "db.example.com"]
    );
}

#[test]
fn connect_host_called_with_anything_but_a_host_or_nil_is_an_error_that_says_what_it_takes() {
    assert_each_call_says_what_the_helper_takes(
        &["connect_host(7)", "connect_host({})", "connect_host(false)", "connect_host('a', 'b')"],
        "a host or nil",
    );
}

#[test]
fn http_url_returns_a_url_of_the_host_the_port_and_the_path_or_nil_when_the_port_is_nil() {
    let values = evaluated_in_a_hook(&[
        "berth.http_url('127.0.0.1', 3000)",
        "berth.http_url('127.0.0.1', 3000, '/')",
        "berth.http_url('localhost', 8080, '/api/health?full=1')",
        "berth.http_url('localhost', 8080, 'api/health')",
        "berth.http_url('::1', 3000, '/status')",
        "berth.http_url('[::1]', 3000)",
        "berth.http_url('127.0.0.1', nil)",
        "berth.http_url('127.0.0.1', nil, '/status')",
        "berth.http_url(nil, nil)",
        "berth.http_url(nil, nil, '/status')",
        "berth.http_url('127.0.0.1', 3000, nil)",
    ]);

    assert_eq!(
        values,
        [
            "http://127.0.0.1:3000",
            "http://127.0.0.1:3000/",
            "http://localhost:8080/api/health?full=1",
            "http://localhost:8080/api/health",
            "http://[::1]:3000/status",
            "http://[::1]:3000",
            "nil",
            "nil",
            "nil",
            "nil",
            "http://127.0.0.1:3000",
        ]
    );
}

#[test]
fn http_url_called_without_a_host_or_with_a_wrong_port_or_path_is_an_error_that_says_what_it_takes() {
    assert_each_call_says_what_the_helper_takes(
        &[
            "http_url()",
            "http_url(nil, 3000)",
            "http_url(3000)",
            "http_url('localhost', '3000')",
            "http_url('localhost', 0)",
            "http_url('localhost', 65536)",
            "http_url('localhost', 3000.5)",
            "http_url('localhost', 3000, 7)",
            "http_url('localhost', 3000, '/', '/')",
        ],
        "a host, a port from 1 to 65535 or nil, and optionally a path",
    );
}

/// A Lua table of six variables.
const VARIABLES: &str = "{ MB_DB_HOST = 'h', MB_DB_PORT = '5432', MB_SITE = 's', MBX = 'x', \
     JAVA_OPTS = '-Xmx1g', PATH = '/bin' }";

#[test]
fn env_subset_returns_the_variables_that_match_a_prefix_or_a_name_and_are_not_excepted() {
    let subset = |filter: &str| format!("show(berth.env_subset({VARIABLES}, {filter}))");
    let values = evaluated_in_a_hook(&[
        &subset("{ prefixes = { 'MB_' } }"),
        &subset("{ names = { 'JAVA_OPTS', 'ABSENT' } }"),
        &subset("{ prefixes = { 'MB_DB_', 'JAVA' }, names = { 'PATH' }, except = { 'MB_DB_PORT' } }"),
        &subset("{ names = { 'PATH', 'MBX' }, except = { 'PATH' } }"),
        &subset("{ except = { 'PATH' } }"),
        &subset("{ prefixes = {}, names = {} }"),
        &subset("{}"),
        "show(berth.env_subset({}, { prefixes = { 'MB_' } }))",
        "show(berth.env_subset(nil, { prefixes = { 'MB_' } }))",
        "type(berth.env_subset(nil, {}))",
    ]);

    assert_eq!(
        values,
        [
            "MB_DB_HOST=h MB_DB_PORT=5432 MB_SITE=s",
            "JAVA_OPTS=-Xmx1g",
            "JAVA_OPTS=-Xmx1g MB_DB_HOST=h PATH=/bin",
            "MBX=x",
            "",
            "",
            "",
            "",
            "",
            "table",
        ]
    );
}

#[test]
fn env_subset_called_without_variables_and_a_table_of_lists_of_texts_is_an_error_that_says_what_it_takes() {
    assert_each_call_says_what_the_helper_takes(
        &[
            "env_subset()",
            "env_subset({ A = '1' })",
            "env_subset('A', {})",
            "env_subset({ 'A' }, {})",
            "env_subset({ A = '1' }, 'A')",
            "env_subset({ A = '1' }, { 'A' })",
            "env_subset({ A = '1' }, { prefix = { 'A' } })",
            "env_subset({ A = '1' }, { prefixes = 'A' })",
            "env_subset({ A = '1' }, { names = { 7 } })",
            "env_subset({ A = '1' }, { except = { A = true } })",
            "env_subset({ A = '1' }, {}, {})",
        ],
        "a table of variables or nil and a table that can have the fields prefixes, names, and except, each a \
         list of texts",
    );
}

#[test]
fn remove_env_called_without_the_settings_and_a_table_of_lists_of_texts_is_an_error_that_says_what_it_takes() {
    assert_each_call_says_what_the_helper_takes(
        &[
            "remove_env()",
            "remove_env({})",
            "remove_env('settings', { names = { 'A' } })",
            "remove_env({}, 'A')",
            "remove_env({}, { 'A' })",
            "remove_env({}, { name = { 'A' } })",
            "remove_env({}, { names = 'A' })",
            "remove_env({}, { names = { 7 } })",
            "remove_env({}, { prefixes = { A = true } })",
            "remove_env({}, { names = { 'A' } }, {})",
        ],
        "the settings and a table that can have the fields names and prefixes, each a list of texts",
    );
}

#[test]
fn the_text_and_table_helpers_can_be_called_while_a_file_loads() {
    let fixture = Fixture::new();
    fixture.write("config.toml", "components = [\"server.lua\"]\n");
    fixture.write(
        "server.lua",
        &format!(
                "{}\
             local removals = {{}}\n\
             berth.remove_env(removals, {{ names = {{ 'TOKEN' }} }})\n\
             local subset = berth.env_subset({{ MB_A = '1', OTHER = '2' }}, {{ prefixes = {{ 'MB_' }} }})\n\
             keep('loading', table.concat({{\n\
               berth.dns_label('My Project'),\n\
               berth.connect_host('0.0.0.0'),\n\
               berth.http_url('::1', 3000, '/status'),\n\
               subset.MB_A .. tostring(subset.OTHER),\n\
               removals.env_remove.names[1],\n\
             }}, ' '))\n\
             return {{ name = 'server' }}\n",
                keep_function(&fixture)
        ),
    );

    fixture.run(&["status"]).unwrap();

    assert_eq!(
        std::fs::read_to_string(fixture.worktree.path().join("loading")).unwrap(),
        "my-project 127.0.0.1 http://[::1]:3000/status 1nil TOKEN"
    );
}
