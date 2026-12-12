//! `require` in a component file and in a port mapper file: it loads a module
//! from the directory of the config file that lists the file or from a
//! directory below it, and from nowhere else. The tests go through the engine's entry point. Every test
//! here has its own temporary worktree and its own temporary configuration
//! home, and no test starts a process.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use berth::container::{Output, Runner};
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
        panic!("a test of require waited")
    }
}

/// A container program that has no containers. It records the program of
/// each command that it is asked to run.
#[derive(Default)]
struct NoContainers {
    programs: RefCell<Vec<String>>,
}

impl Runner for NoContainers {
    fn run(&self, command: &[String]) -> Result<Output, Error> {
        self.programs.borrow_mut().push(command[0].clone());
        Ok(Output { success: true, stdout: String::new(), stderr: String::new() })
    }
    fn stream(
        &self,
        command: &[String],
        _line: &mut dyn FnMut(&str) -> Result<(), Error>,
    ) -> Result<bool, Error> {
        self.programs.borrow_mut().push(command[0].clone());
        Ok(true)
    }
}

/// A temporary worktree and a temporary configuration home.
struct Fixture {
    worktree: tempfile::TempDir,
    config_home: tempfile::TempDir,
    containment: Recording,
    containers: NoContainers,
}

impl Fixture {
    fn new() -> Fixture {
        Fixture {
            worktree: tempfile::tempdir().unwrap(),
            config_home: tempfile::tempdir().unwrap(),
            containment: Recording::default(),
            containers: NoContainers::default(),
        }
    }

    fn root(&self) -> &Path {
        self.worktree.path()
    }

    /// Writes `content` to the file `name` in the worktree, and returns the
    /// file's path.
    fn in_repository(&self, name: &str, content: &str) -> PathBuf {
        write(&self.root().join(name), content)
    }

    /// Writes `content` to the file `name` in the user directory, and returns
    /// the file's path.
    fn in_user_directory(&self, name: &str, content: &str) -> PathBuf {
        write(&self.config_home.path().join("berth").join(name), content)
    }

    /// The calls that the containment received.
    fn calls(&self) -> Vec<String> {
        self.containment.calls.borrow().clone()
    }

    /// Runs berth with the fixture's configuration home and no component of
    /// its own, in the worktree `root`, and returns what it printed with its
    /// result. Every port is free, so that no test probes a port of the
    /// machine.
    fn run_in(&self, root: Option<&Path>, args: &[&str]) -> (String, Result<(), Error>) {
        self.run_with(&[], root, args)
    }

    fn run_with(
        &self,
        components: &[Description],
        root: Option<&Path>,
        args: &[&str],
    ) -> (String, Result<(), Error>) {
        let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        let env = BTreeMap::from([(
            "XDG_CONFIG_HOME".to_string(),
            self.config_home.path().to_str().unwrap().to_string(),
        )]);
        let mut out = Vec::new();
        let result = berth::run(Invocation {
            args: &args,
            root,
            components,
            env: &env,
            containment: &self.containment,
            out: &mut out,
            machine: berth::Machine {
                clock: Some(&NoWaits),
                port_is_free: Some(&|_| true),
                containers: Some(&self.containers),
            },
        });
        (String::from_utf8(out).unwrap(), result)
    }

    /// Runs berth in the fixture's worktree, and returns what it printed.
    fn run(&self, args: &[&str]) -> Result<String, Error> {
        let (out, result) = self.run_in(Some(self.root()), args);
        result.map(|()| out)
    }

    /// The message of the error that the command fails with.
    fn error(&self, args: &[&str]) -> String {
        self.run(args).expect_err("the command succeeded").to_string()
    }

    /// The file `name` of the instance directory `.berth`, as JSON.
    fn saved(&self, name: &str) -> serde_json::Value {
        let text = std::fs::read_to_string(self.root().join(".berth").join(name)).unwrap();
        serde_json::from_str(&text).unwrap()
    }
}

fn write(path: &Path, content: &str) -> PathBuf {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, content).unwrap();
    path.to_path_buf()
}

#[test]
fn two_component_files_of_one_config_file_require_one_module_and_each_gets_its_definitions() {
    let fixture = Fixture::new();
    fixture.in_repository("berth.toml", "components = [\"web.lua\", \"worker.lua\"]\n");
    fixture.in_repository("commands.lua", "return { web = { 'serve', '--web' }, worker = { 'work' } }\n");
    fixture.in_repository(
        "web.lua",
        "local commands = require('commands')\nreturn berth.process_component('web', commands.web)\n",
    );
    fixture.in_repository(
        "worker.lua",
        "local commands = require('commands')\nreturn berth.process_component('worker', commands.worker)\n",
    );

    fixture.run(&["up"]).unwrap();

    assert_eq!(fixture.calls(), ["start web: serve --web", "start worker: work"]);
}

#[test]
fn a_change_that_one_file_makes_to_the_table_of_a_module_is_not_seen_by_the_other_file() {
    let fixture = Fixture::new();
    fixture.in_repository("berth.toml", "components = [\"first.lua\", \"second.lua\"]\n");
    let loads = fixture.root().join("loads");
    fixture.in_repository(
        "shared.lua",
        &format!(
            "local file = assert(io.open({loads:?}, 'a'))\n\
             file:write('loaded\\n')\n\
             file:close()\n\
             return {{ word = 'original' }}\n"
        ),
    );
    fixture.in_repository(
        "first.lua",
        "local shared = require('shared')\n\
         shared.word = 'changed'\n\
         return berth.process_component('first', { require('shared').word })\n",
    );
    fixture.in_repository(
        "second.lua",
        "return berth.process_component('second', { require('shared').word })\n",
    );

    fixture.run(&["up"]).unwrap();

    // The second `require` of the first file returns the table that the
    // first one returned, and the second file gets a table of its own.
    assert_eq!(fixture.calls(), ["start first: changed", "start second: original"]);
    // The module ran once for each of the two files.
    assert_eq!(std::fs::read_to_string(loads).unwrap(), "loaded\nloaded\n");
}

#[test]
fn a_module_calls_the_helpers_that_the_file_that_requires_it_can_call() {
    let fixture = Fixture::new();
    fixture.in_repository("berth.toml", "components = [\"web.lua\"]\n");
    fixture.in_repository(
        "processes.lua",
        "local processes = {}\n\
         function processes.component(name)\n\
           local component = berth.process_component(name, { name })\n\
           component.start = function(context) return processes.start(name) end\n\
           return component\n\
         end\n\
         function processes.start(name)\n\
           return { pid = berth.start_process(name, { name, '--from-module' }) }\n\
         end\n\
         return processes\n",
    );
    fixture.in_repository("web.lua", "return require('processes').component('web')\n");

    assert_eq!(fixture.run(&["up"]).unwrap(), "web: started\n");

    assert_eq!(fixture.calls(), ["start web: web --from-module"]);
}

#[test]
fn a_module_calls_a_helper_that_works_everywhere_while_it_loads_for_a_component_file_and_for_a_mapper() {
    let fixture = Fixture::new();
    fixture.in_repository("berth.toml", "components = [\"web.lua\"]\nport_mapper = \"ports.lua\"\n");
    fixture.in_repository("quoted.lua", "return berth.shell_quote(\"it's\")\n");
    fixture.in_repository("web.lua", "return berth.process_component('web', { (require('quoted')) })\n");
    fixture.in_repository(
        "ports.lua",
        "assert(require('quoted') == [['it'\\''s']])\nreturn { port = function() end }\n",
    );

    fixture.run(&["up"]).unwrap();

    assert_eq!(fixture.calls(), [r"start web: 'it'\''s'"]);
}

#[test]
fn a_module_cannot_call_a_hook_helper_while_the_file_loads_as_the_file_cannot() {
    let fixture = Fixture::new();
    fixture.in_repository("berth.toml", "components = [\"web.lua\"]\n");
    fixture.in_repository("early.lua", "return berth.start_process('web', { 'web' })\n");
    let file = fixture.in_repository("web.lua", "require('early')\nreturn { name = 'web' }\n");

    assert_eq!(
        fixture.error(&["up"]),
        format!("{}: berth.start_process can be called only from a hook", file.display())
    );
}

#[test]
fn require_of_a_name_with_no_file_beside_the_config_file_fails_and_names_the_directory() {
    let fixture = Fixture::new();
    fixture.in_repository("berth.toml", "components = [\"dev/web.lua\"]\n");
    // A file beside the component file is not beside the config file.
    fixture.in_repository("dev/shared.lua", "return {}\n");
    let file = fixture.in_repository("dev/web.lua", "require('shared')\nreturn { name = 'web' }\n");

    assert_eq!(
        fixture.error(&["up"]),
        format!(
            "{}: require(\"shared\"): there is no file shared.lua in {}, the directory of the config file, \
             which is the only directory that require searches",
            file.display(),
            fixture.root().display()
        )
    );
}

#[test]
fn a_module_in_the_current_directory_is_not_found() {
    let fixture = Fixture::new();
    // Lua's default path has `./?.lua` and `./?/init.lua`. No other test of
    // this file reads the current directory.
    let current = tempfile::tempdir().unwrap();
    write(&current.path().join("shared.lua"), "return {}\n");
    write(&current.path().join("shared/init.lua"), "return {}\n");
    std::env::set_current_dir(current.path()).unwrap();
    fixture.in_repository("berth.toml", "components = [\"web.lua\"]\n");
    fixture.in_repository("web.lua", "require('shared')\nreturn { name = 'web' }\n");

    let error = fixture.error(&["up"]);

    assert!(error.contains(&format!("there is no file shared.lua in {},", fixture.root().display())), "{error}");
}

#[test]
fn a_module_in_the_directory_of_another_layer_is_not_found() {
    let fixture = Fixture::new();
    fixture.in_repository("berth.toml", "components = [\"web.lua\"]\n");
    fixture.in_repository("of_repository.lua", "return {}\n");
    fixture.in_repository("web.lua", "require('of_user')\nreturn { name = 'web' }\n");
    fixture.in_user_directory("config.toml", "components = [\"worker.lua\"]\n");
    fixture.in_user_directory("of_user.lua", "return {}\n");
    fixture.in_user_directory("worker.lua", "require('of_repository')\nreturn { name = 'worker' }\n");

    // The file of the repository is the first broken file.
    let error = fixture.error(&["up"]);
    assert!(error.contains(&format!("no file of_user.lua in {},", fixture.root().display())), "{error}");

    fixture.in_repository("web.lua", "require('of_repository')\nreturn { name = 'web' }\n");
    let error = fixture.error(&["up"]);
    let user_directory = fixture.config_home.path().join("berth");
    assert!(error.contains(&format!("no file of_repository.lua in {},", user_directory.display())), "{error}");

    // Each layer finds its own module.
    fixture.in_user_directory("worker.lua", "require('of_user')\nreturn { name = 'worker' }\n");
    fixture.run(&["up"]).unwrap();
}

#[test]
fn a_dotted_name_loads_a_file_of_a_subdirectory_for_a_component_file_and_for_a_port_mapper_file() {
    let fixture = Fixture::new();
    fixture.in_repository("berth.toml", "components = [\"berth/web.lua\"]\nport_mapper = \"berth/ports.lua\"\n");
    // The module of the root has the plain name, and is another module.
    fixture.in_repository("shared.lua", "return { http = 1, word = 'of the root' }\n");
    fixture.in_repository("berth/shared.lua", "return { http = 4100, word = 'of berth' }\n");
    fixture.in_repository(
        "berth/web.lua",
        "local web = berth.process_component('web', { require('berth.shared').word })\n\
         web.ports = { 'http' }\n\
         return web\n",
    );
    fixture.in_repository(
        "berth/ports.lua",
        "local numbers = require('berth.shared')\n\
         return { port = function(settings, component, label) return numbers[label] end }\n",
    );

    fixture.run(&["up"]).unwrap();

    assert_eq!(fixture.calls(), ["start web: of berth"]);
    assert_eq!(fixture.saved("ports.json")["web"]["http"]["port"], 4100);
}

#[test]
fn a_name_of_three_parts_loads_a_file_two_directories_down() {
    let fixture = Fixture::new();
    fixture.in_repository("berth.toml", "components = [\"web.lua\"]\n");
    fixture.in_repository("berth/lib/commands.lua", "return { web = { 'serve', '--deep' } }\n");
    fixture.in_repository(
        "web.lua",
        "return berth.process_component('web', require('berth.lib.commands').web)\n",
    );

    fixture.run(&["up"]).unwrap();

    assert_eq!(fixture.calls(), ["start web: serve --deep"]);
}

#[test]
fn a_module_of_a_subdirectory_requires_a_module_by_its_name_from_the_directory_of_the_config_file() {
    let fixture = Fixture::new();
    fixture.in_repository("berth.toml", "components = [\"berth/web.lua\"]\n");
    fixture.in_repository("words.lua", "return { 'of', 'the', 'root' }\n");
    fixture.in_repository("berth/words.lua", "return { 'of', 'berth' }\n");
    // `words` is the module of the root, although berth/words.lua sits beside
    // the module that requires it.
    fixture.in_repository(
        "berth/commands.lua",
        "local command = { 'serve' }\n\
         for _, word in ipairs(require('words')) do command[#command + 1] = word end\n\
         for _, word in ipairs(require('berth.words')) do command[#command + 1] = word end\n\
         return { web = command }\n",
    );
    fixture.in_repository(
        "berth/web.lua",
        "return berth.process_component('web', require('berth.commands').web)\n",
    );

    fixture.run(&["up"]).unwrap();

    assert_eq!(fixture.calls(), ["start web: serve of the root of berth"]);
}

#[test]
fn require_of_a_dotted_name_with_no_file_fails_and_names_the_path_that_was_searched() {
    let fixture = Fixture::new();
    fixture.in_repository("berth.toml", "components = [\"berth/web.lua\"]\n");
    // The last part of the name is the name of a file of the root, and of a
    // file beside the component file in another directory.
    fixture.in_repository("shared.lua", "return {}\n");
    fixture.in_repository("dev/shared.lua", "return {}\n");
    let file = fixture.in_repository("berth/web.lua", "require('berth.shared')\nreturn { name = 'web' }\n");

    assert_eq!(
        fixture.error(&["up"]),
        format!(
            "{}: require(\"berth.shared\"): there is no file berth/shared.lua in {}, the directory of the \
             config file, which is the only directory that require searches",
            file.display(),
            fixture.root().display()
        )
    );
}

#[test]
fn a_name_that_is_not_parts_with_dots_between_them_is_an_error_and_loads_no_file_outside_the_directory() {
    let fixture = Fixture::new();
    fixture.in_repository("berth.toml", "components = []\n");
    // The config file's directory is the user directory, and each of these
    // files is outside it or is reached by a path that a name cannot be.
    let user_directory = fixture.config_home.path().join("berth");
    let outside = write(&fixture.config_home.path().join("outside.lua"), "error('loaded outside.lua')\n");
    fixture.in_user_directory("config.toml", "components = [\"web.lua\"]\n");
    fixture.in_user_directory("dev/shared.lua", "error('loaded dev/shared.lua')\n");
    fixture.in_user_directory("a/b.lua", "error('loaded a/b.lua')\n");
    fixture.in_user_directory("a.lua", "error('loaded a.lua')\n");
    let absolute = outside.with_extension("");
    let absolute = absolute.to_str().unwrap();
    for name in [
        "../outside",
        "..outside",
        "dev...outside",
        "dev/../../outside",
        absolute,
        "/outside",
        "dev/shared",
        "dev\\shared",
        "a..b",
        ".a",
        "a.",
        "..",
        ".",
        "",
    ] {
        let file = fixture.in_user_directory("web.lua", &format!("require([[{name}]])\nreturn {{ name = 'web' }}\n"));

        assert_eq!(
            fixture.error(&["up"]),
            format!(
                "{}: require(\"{name}\"): the name of a module is the path of a file from {} without \".lua\", \
                 with a dot in the place of each \"/\", as \"berth.shared\" is the name of berth/shared.lua: no \
                 part between the dots is empty, and no part has a slash or a backslash",
                file.display(),
                user_directory.display()
            )
        );
    }
}

#[test]
fn an_error_in_a_module_names_the_file_that_requires_it_and_the_line_of_the_module() {
    let fixture = Fixture::new();
    fixture.in_repository("berth.toml", "components = [\"web.lua\"]\n");
    fixture.in_repository("shared.lua", "local x = 1\nreturn x +\n");
    let file = fixture.in_repository("web.lua", "require('shared')\nreturn { name = 'web' }\n");

    assert_eq!(
        fixture.error(&["up"]),
        format!("{}: shared.lua:3: unexpected symbol near <eof>", file.display())
    );

    // A module of a subdirectory is named by its path from the config file's
    // directory.
    fixture.in_repository("berth/shared.lua", "local x = 1\nreturn x +\n");
    fixture.in_repository("web.lua", "require('berth.shared')\nreturn { name = 'web' }\n");

    assert_eq!(
        fixture.error(&["up"]),
        format!("{}: berth/shared.lua:3: unexpected symbol near <eof>", file.display())
    );
}

#[test]
fn require_loads_no_library_of_lua_from_a_file_and_still_returns_a_library_that_is_loaded() {
    let fixture = Fixture::new();
    fixture.in_repository("berth.toml", "components = [\"web.lua\"]\n");
    fixture.in_repository(
        "web.lua",
        "assert(require('string') == string)\n\
         assert(not pcall(package.loadlib, 'x', 'y'))\n\
         assert(package.path == '' and package.cpath == '' and #package.searchers == 1)\n\
         return berth.process_component('web', { 'web' })\n",
    );

    fixture.run(&["up"]).unwrap();
}

#[test]
fn a_port_mapper_file_requires_a_module_beside_its_config_file() {
    let fixture = Fixture::new();
    fixture.in_repository("berth.toml", "components = [\"web.lua\"]\n");
    fixture.in_repository(
        "web.lua",
        "local web = berth.process_component('web', { 'web' })\nweb.ports = { 'http' }\nreturn web\n",
    );
    fixture.in_user_directory("config.toml", "port_mapper = \"mappers/ports.lua\"\n");
    fixture.in_user_directory("numbers.lua", "return { http = 4100 }\n");
    fixture.in_user_directory(
        "mappers/ports.lua",
        "local numbers = require('numbers')\n\
         return { port = function(settings, component, label) return numbers[label] end }\n",
    );

    fixture.run(&["up"]).unwrap();

    assert_eq!(fixture.saved("ports.json")["web"]["http"]["port"], 4100);
}

#[test]
fn a_port_mapper_file_does_not_find_a_module_of_another_layer() {
    let fixture = Fixture::new();
    fixture.in_repository("berth.toml", "components = []\n");
    fixture.in_repository("numbers.lua", "return { http = 4100 }\n");
    fixture.in_user_directory("config.toml", "port_mapper = \"ports.lua\"\n");
    let file = fixture.in_user_directory("ports.lua", "require('numbers')\nreturn { port = function() end }\n");

    let error = fixture.error(&["up"]);

    let user_directory = fixture.config_home.path().join("berth");
    assert!(
        error.starts_with(&format!(
            "{}: require(\"numbers\"): there is no file numbers.lua in {},",
            file.display(),
            user_directory.display()
        )),
        "{error}"
    );
}
