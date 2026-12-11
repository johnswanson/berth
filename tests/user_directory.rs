//! The user directory: the config file and the Lua component files that it
//! lists, through the engine's entry point. Every test here has its own
//! temporary configuration home, and no test starts a process.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use berth::containment::{Containment, Member, MemoryCoverage, Start};
use berth::{Description, Error, Invocation};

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
    /// returns what it printed with its result.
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
        format!("{}: unknown field \"componets\" (the fields are: components)", config.display())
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
        ["configure full", "start early", "status full", "start full, greeting hello"]
    );
    let state = std::fs::read_to_string(fixture.worktree.path().join(".berth/state.json")).unwrap();
    let state: serde_json::Value = serde_json::from_str(&state).unwrap();
    assert_eq!(state["components"]["full"], serde_json::json!({ "answer": 42 }));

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
fn a_component_with_the_name_of_an_existing_component_is_an_error_that_names_the_file() {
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

    fixture.write("two.lua", "return { name = 'other' }\n");
    let (_, result) = fixture.run_with(&[Description::named("web")], &fixture.env(), &["up"]);
    assert_eq!(
        result.unwrap_err().to_string(),
        format!(
            "{}: the component \"web\" has the same name as a component that berth already has",
            one.display()
        )
    );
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
