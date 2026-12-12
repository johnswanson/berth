//! The free-form values of the config files: the table `[values]` of each
//! layer, what the hooks read at `settings.values`, and the helper
//! `berth.required_value`, through the engine's entry point. Every test here
//! has its own temporary home, which holds the user directory and the
//! worktree. No test starts a process.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use berth::container::{Output, Runner};
use berth::containment::{Containment, Member, MemoryCoverage, Start};
use berth::{Clock, Error, Invocation};
use serde_json::json;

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
        panic!("a test of the values waited")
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

/// A temporary home. It holds the user directory, `.config/berth`, and the
/// worktree, `work/app`.
struct Fixture {
    home: tempfile::TempDir,
    containment: Recording,
    containers: NoContainers,
}

impl Fixture {
    fn new() -> Fixture {
        let fixture = Fixture {
            home: tempfile::tempdir().unwrap(),
            containment: Recording::default(),
            containers: NoContainers::default(),
        };
        std::fs::create_dir_all(fixture.root()).unwrap();
        fixture
    }

    /// The canonical path of the home.
    fn home(&self) -> PathBuf {
        self.home.path().canonicalize().unwrap()
    }

    /// The canonical path of the worktree's root.
    fn root(&self) -> PathBuf {
        self.home().join("work/app")
    }

    /// Writes `content` to the file `name` in the worktree, and returns the
    /// file's path.
    fn in_repository(&self, name: &str, content: &str) -> PathBuf {
        write(&self.root().join(name), content)
    }

    /// Writes `content` to the file `name` in the user directory, and returns
    /// the file's path.
    fn in_user_directory(&self, name: &str, content: &str) -> PathBuf {
        write(&self.home().join(".config/berth").join(name), content)
    }

    /// Writes `content` to the file `name` of the project `project`, and
    /// returns the file's path.
    fn in_project(&self, project: &str, name: &str, content: &str) -> PathBuf {
        self.in_user_directory(&format!("projects/{project}/{name}"), content)
    }

    /// Writes the config file of the project `project`: a `paths` field that
    /// holds the worktree's root, and then `fields`. Returns the file's path.
    fn project_here(&self, project: &str, fields: &str) -> PathBuf {
        let config = format!("paths = [{:?}]\n{fields}", self.root().to_str().unwrap());
        self.in_project(project, "config.toml", &config)
    }

    /// The calls that the containment received.
    fn calls(&self) -> Vec<String> {
        self.containment.calls.borrow().clone()
    }

    /// Runs berth in the worktree `root`, with the fixture's home as `HOME`,
    /// and returns what it printed with its result. Every port is free, so
    /// that no test probes a port of the machine.
    fn run_in(&self, root: &Path, args: &[&str]) -> (String, Result<(), Error>) {
        let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        let env = BTreeMap::from([("HOME".to_string(), self.home().to_str().unwrap().to_string())]);
        let mut out = Vec::new();
        let result = berth::run(Invocation {
            args: &args,
            root: Some(root),
            components: &[],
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
        let (out, result) = self.run_in(&self.root(), args);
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


/// Lua source of the component `show`. Its configure hook fails unless
/// `check`, a Lua expression over `values`, the settings' values, is true.
/// Its status hook reports the values of its settings in the field `values`.
fn show(check: &str) -> String {
    format!(
        "return {{\n\
           name = 'show',\n\
           configure = function(settings)\n\
             local values = settings.values\n\
             assert({check}, 'the check of the values failed')\n\
             return settings\n\
           end,\n\
           start = function() end,\n\
           status = function(context)\n\
             return {{ state = 'stopped', values = context.settings.values }}\n\
           end,\n\
         }}\n"
    )
}

/// What the status hook of the component `show` reads at `settings.values`.
fn values_at_status(fixture: &Fixture) -> serde_json::Value {
    let status = fixture.run(&["status", "--json"]).unwrap();
    let status: serde_json::Value = serde_json::from_str(&status).unwrap();
    status["components"]["show"]["extra"]["values"].clone()
}

#[test]
fn a_key_of_three_layers_resolves_to_the_most_personal_one_and_a_key_of_one_layer_is_kept() {
    let fixture = Fixture::new();
    fixture.in_repository(
        "berth.toml",
        "components = [\"show.lua\"]\n\
         [values]\nshared = \"repository\"\nof_two = \"repository\"\nof_repository = \"kept\"\n",
    );
    fixture.in_repository(
        "show.lua",
        &show(
            "values.shared == 'project' and values.of_two == 'global' \
             and values.of_repository == 'kept' and values.of_global == 'kept' \
             and values.of_project == 'kept'",
        ),
    );
    fixture.in_user_directory(
        "config.toml",
        "[values]\nshared = \"global\"\nof_two = \"global\"\nof_global = \"kept\"\n",
    );
    fixture.project_here("app", "[values]\nshared = \"project\"\nof_project = \"kept\"\n");

    fixture.run(&["up"]).unwrap();

    assert_eq!(
        values_at_status(&fixture),
        json!({
            "shared": "project",
            "of_two": "global",
            "of_repository": "kept",
            "of_global": "kept",
            "of_project": "kept",
        })
    );
}

#[test]
fn a_value_can_be_a_text_a_number_true_or_false_a_list_or_a_table_and_reaches_the_hook_as_plain_data() {
    let fixture = Fixture::new();
    fixture.in_repository(
        "berth.toml",
        "components = [\"show.lua\"]\n\
         [values]\n\
         host = \"db.example.com\"\n\
         workers = 4\n\
         ratio = 0.5\n\
         verbose = true\n\
         quiet = false\n\
         regions = [\"north\", \"south\"]\n\
         [values.database]\n\
         name = \"app\"\n\
         replicas = [{ host = \"one\" }, { host = \"two\" }]\n",
    );
    fixture.in_repository(
        "show.lua",
        &show(
            "values.host == 'db.example.com' and values.workers + 1 == 5 and values.ratio * 2 == 1 \
             and values.verbose == true and values.quiet == false \
             and #values.regions == 2 and values.regions[2] == 'south' \
             and values.database.name == 'app' and values.database.replicas[2].host == 'two'",
        ),
    );

    fixture.run(&["up"]).unwrap();

    assert_eq!(
        fixture.saved("settings.json")["values"],
        json!({
            "host": "db.example.com",
            "workers": 4,
            "ratio": 0.5,
            "verbose": true,
            "quiet": false,
            "regions": ["north", "south"],
            "database": { "name": "app", "replicas": [{ "host": "one" }, { "host": "two" }] },
        })
    );
}

#[test]
fn the_values_are_an_empty_table_when_no_layer_sets_the_field() {
    let fixture = Fixture::new();
    fixture.in_repository("berth.toml", "components = [\"show.lua\"]\n");
    fixture.in_repository("show.lua", &show("type(values) == 'table' and next(values) == nil"));
    fixture.in_user_directory("config.toml", "default_options = []\n");

    fixture.run(&["up"]).unwrap();
}

#[test]
fn a_status_hook_after_up_sees_the_values_that_up_saw_even_when_the_config_file_changed_since() {
    let fixture = Fixture::new();
    fixture.in_repository("berth.toml", "components = [\"show.lua\"]\n");
    fixture.in_repository("show.lua", &show("true"));
    fixture.in_user_directory("config.toml", "[values]\nhost = \"at-up\"\nonly_at_up = 1\n");
    fixture.run(&["up"]).unwrap();

    fixture.in_user_directory("config.toml", "[values]\nhost = \"changed\"\nadded = 2\n");

    assert_eq!(values_at_status(&fixture), json!({ "host": "at-up", "only_at_up": 1 }));

    // The next `up` reads the config file again.
    fixture.run(&["up"]).unwrap();
    assert_eq!(values_at_status(&fixture), json!({ "host": "changed", "added": 2 }));
}

/// Lua source of the component `needs`, whose configure hook puts the result
/// of `berth.required_value(ARGUMENTS)` in the field `required` of the
/// settings. `arguments` is the Lua text of the arguments.
fn needs(arguments: &str) -> String {
    format!(
        "return {{\n\
           name = 'needs',\n\
           configure = function(settings)\n\
             settings.required = {{ berth.required_value({arguments}) }}\n\
             return settings\n\
           end,\n\
           start = function() end,\n\
           status = function(context)\n\
             return {{ state = 'stopped', host = berth.required_value(context.settings, 'host') }}\n\
           end,\n\
         }}\n"
    )
}

#[test]
fn required_value_returns_a_value_that_is_present_also_when_the_value_is_false() {
    let fixture = Fixture::new();
    fixture.in_repository("berth.toml", "components = [\"needs.lua\"]\n");
    fixture.in_user_directory("config.toml", "[values]\nhost = \"db.example.com\"\nverbose = false\n");

    for (key, value) in [("host", json!("db.example.com")), ("verbose", json!(false))] {
        fixture.in_repository("needs.lua", &needs(&format!("settings, '{key}'")));
        fixture.run(&["up"]).unwrap();
        assert_eq!(fixture.saved("settings.json")["required"], json!([value]), "{key}");
    }

    // A status hook reads the value from the saved settings.
    let status = fixture.run(&["status", "--json"]).unwrap();
    let status: serde_json::Value = serde_json::from_str(&status).unwrap();
    assert_eq!(status["components"]["needs"]["extra"]["host"], "db.example.com");
}

#[test]
fn required_value_of_an_absent_key_fails_and_names_the_key_the_table_and_the_global_config_file() {
    let fixture = Fixture::new();
    fixture.in_repository("berth.toml", "components = [\"needs.lua\"]\n[values]\nhost = \"here\"\n");
    fixture.in_repository("needs.lua", &needs("settings, 'license_key'"));

    assert_eq!(
        fixture.error(&["up"]),
        "the value \"license_key\" is not set: set it in the table [values] of the global config file, \
         ~/.config/berth/config.toml"
    );
    assert_eq!(fixture.calls(), [] as [&str; 0]);
}

#[test]
fn required_value_called_with_the_wrong_arguments_is_an_error_that_says_what_it_takes() {
    let fixture = Fixture::new();
    fixture.in_repository("berth.toml", "components = [\"needs.lua\"]\n");
    for arguments in ["'host'", "settings", "settings, 1", "settings, 'host', 'default'"] {
        fixture.in_repository("needs.lua", &needs(arguments));
        assert_eq!(
            fixture.error(&["up"]),
            "berth.required_value takes the settings and a key of the table [values]",
            "berth.required_value({arguments})"
        );
    }
}

/// Lua source of the component `loaded`, whose file calls
/// `berth.required_value` as it loads, with a table that it builds and the
/// key `key`. Its configure hook puts the result in the field `loaded` of the
/// settings.
fn loaded(key: &str) -> String {
    format!(
        "local built = {{ values = {{ host = 'built.example.com' }} }}\n\
         local value = berth.required_value(built, '{key}')\n\
         return {{\n\
           name = 'loaded',\n\
           configure = function(settings)\n\
             settings.loaded = value\n\
             return settings\n\
           end,\n\
           start = function() end,\n\
         }}\n"
    )
}

#[test]
fn required_value_works_while_a_file_loads_with_a_table_that_the_file_builds() {
    let fixture = Fixture::new();
    fixture.in_repository("berth.toml", "components = [\"loaded.lua\"]\n");
    fixture.in_repository("loaded.lua", &loaded("host"));

    fixture.run(&["up"]).unwrap();

    assert_eq!(fixture.saved("settings.json")["loaded"], "built.example.com");

    // An absent key fails with the same message as in a hook.
    let file = fixture.in_repository("loaded.lua", &loaded("license_key"));
    assert_eq!(
        fixture.error(&["up"]),
        format!(
            "{}: the value \"license_key\" is not set: set it in the table [values] of the global config \
             file, ~/.config/berth/config.toml",
            file.display()
        )
    );
}

#[test]
fn required_value_works_in_the_function_of_a_port_mapper_with_the_settings_that_the_mapper_gets() {
    let fixture = Fixture::new();
    fixture.in_repository(
        "berth.toml",
        "components = [\"web.lua\"]\nport_mapper = \"mapper.lua\"\n[values]\nweb_port = 4100\n",
    );
    fixture.in_repository("web.lua", "return { name = 'web', ports = { 'http' }, start = function() end }\n");
    let mapper = |key: &str| {
        format!(
            "return {{ port = function(settings, component, label)\n\
               return berth.required_value(settings, '{key}')\n\
             end }}\n"
        )
    };
    fixture.in_repository("mapper.lua", &mapper("web_port"));

    fixture.run(&["up"]).unwrap();

    assert_eq!(fixture.saved("ports.json")["web"]["http"]["port"], 4100);

    fixture.in_repository("mapper.lua", &mapper("license_key"));
    assert_eq!(
        fixture.error(&["up"]),
        "the value \"license_key\" is not set: set it in the table [values] of the global config file, \
         ~/.config/berth/config.toml"
    );
}

#[test]
fn values_that_are_not_a_table_are_a_fault_of_that_config_file_and_its_other_fields_still_count() {
    let fixture = Fixture::new();
    let files = [
        fixture.in_repository("berth.toml", ""),
        fixture.in_user_directory("config.toml", ""),
        fixture.project_here("app", ""),
    ];
    fixture.in_repository("show.lua", &show("values.kept == 'yes' and values.host == nil"));
    for faulty in &files {
        for file in &files {
            let paths = match file == &files[2] {
                true => format!("paths = [{:?}]\n", fixture.root().to_str().unwrap()),
                false => String::new(),
            };
            let components = if file == &files[0] { "components = [\"show.lua\"]\n" } else { "" };
            let values = match file == faulty {
                true => "values = [\"host\"]\n",
                false if file == &files[0] => "[values]\nkept = \"yes\"\n",
                false => "",
            };
            write(file, &format!("{paths}{components}{values}"));
        }

        assert_eq!(
            fixture.error(&["up"]),
            format!("{}: the field \"values\" must be a table", faulty.display())
        );
    }

    // `stop` goes on without the faulty field, and then reports it, as it
    // does for every faulty field.
    let (_, result) = fixture.run_in(&fixture.root(), &["stop"]);
    assert_eq!(fixture.calls(), ["kill every process"]);
    assert_eq!(
        result.unwrap_err().to_string(),
        format!("{}: the field \"values\" must be a table", files[2].display())
    );
}
