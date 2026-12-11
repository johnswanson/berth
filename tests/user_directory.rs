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
