//! Whether a component is on: the helper `berth.is_on` and the field
//! `on_with`, through the engine's entry point, with Lua component files in a
//! temporary user directory. No test here starts a process.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use berth::containment::{Containment, Member, MemoryCoverage, Start};
use berth::{Clock, Error, Invocation};

/// A containment that starts nothing and has no processes.
struct NoProcesses;

impl Containment for NoProcesses {
    fn start(&self, _start: &Start) -> Result<u32, Error> {
        Ok(4242)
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

/// A clock for commands that never wait.
struct NoWaits;

impl Clock for NoWaits {
    fn now(&self) -> Duration {
        Duration::ZERO
    }
    fn sleep(&self, _duration: Duration) {
        panic!("a test of the selection waited")
    }
}

/// A temporary worktree and a temporary configuration home.
struct Fixture {
    worktree: tempfile::TempDir,
    config_home: tempfile::TempDir,
}

impl Fixture {
    /// A fixture whose user directory lists one file for each of
    /// `components`. Each is a name and the fields of the component's table
    /// after `name`, as Lua source. The fields can call `trace(line)`, which
    /// appends a line to the trace, and `on(name)`, which is the text of
    /// what `berth.is_on(name)` returns.
    fn with(components: &[(&str, &str)]) -> Fixture {
        let fixture = Fixture {
            worktree: tempfile::tempdir().unwrap(),
            config_home: tempfile::tempdir().unwrap(),
        };
        let files: Vec<String> = components.iter().map(|(name, _)| format!("\"{name}.lua\"")).collect();
        fixture.write("config.toml", &format!("components = [{}]\n", files.join(", ")));
        for (name, fields) in components {
            fixture.component(name, fields);
        }
        fixture
    }

    fn write(&self, name: &str, content: &str) {
        let user_dir = self.config_home.path().join("berth");
        std::fs::create_dir_all(&user_dir).unwrap();
        std::fs::write(user_dir.join(name), content).unwrap();
    }

    /// Writes the file of the component `name`, whose table has `fields`
    /// after its name.
    fn component(&self, name: &str, fields: &str) {
        let trace = self.worktree.path().join("trace");
        self.write(
            &format!("{name}.lua"),
            &format!(
                "local function trace(line)\n\
                   local file = assert(io.open({trace:?}, 'a'))\n\
                   file:write(line, '\\n')\n\
                   file:close()\n\
                 end\n\
                 local function on(name) return tostring(berth.is_on(name)) end\n\
                 return {{ name = '{name}', {fields} }}\n"
            ),
        );
    }

    /// The lines that the hooks wrote to the trace since the last call of
    /// this function.
    fn trace(&self) -> Vec<String> {
        let path = self.worktree.path().join("trace");
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        let _ = std::fs::remove_file(path);
        text.lines().map(str::to_string).collect()
    }

    /// A file of the instance directory.
    fn saved(&self, file: &str) -> PathBuf {
        self.worktree.path().join(".berth").join(file)
    }

    /// Runs berth in the worktree, and returns what it printed.
    fn run(&self, args: &[&str]) -> Result<String, Error> {
        let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        let env = BTreeMap::from([(
            "XDG_CONFIG_HOME".to_string(),
            self.config_home.path().to_str().unwrap().to_string(),
        )]);
        let mut out = Vec::new();
        berth::run(Invocation {
            args: &args,
            root: Some(self.worktree.path()),
            components: &[],
            env: &env,
            containment: &NoProcesses,
            out: &mut out,
            machine: berth::Machine {
                clock: Some(&NoWaits),
                port_is_free: Some(&|_| true),
                ..Default::default()
            },
        })?;
        Ok(String::from_utf8(out).unwrap())
    }

    /// The message of the error that the command fails with.
    fn error(&self, args: &[&str]) -> String {
        self.run(args).expect_err("the command succeeded").to_string()
    }
}

/// A start hook that does nothing, so that a component does more than
/// configure.
const STARTS: &str = "start = function() end";

#[test]
fn is_on_is_true_for_a_component_that_is_on_in_the_run_and_false_for_one_that_is_off() {
    let fixture = Fixture::with(&[
        ("web", STARTS),
        ("mail", "on_by_default = false, start = function() end"),
        (
            "probe",
            "configure = function(settings) trace('configure: web ' .. on('web') .. ', mail ' .. on('mail')) return settings end,
             start = function() trace('start: web ' .. on('web') .. ', mail ' .. on('mail')) end",
        ),
    ]);

    fixture.run(&["up"]).unwrap();
    assert_eq!(fixture.trace(), ["configure: web true, mail false", "start: web true, mail false"]);

    fixture.run(&["up", "--with", "mail", "--without", "web"]).unwrap();
    assert_eq!(fixture.trace(), ["configure: web false, mail true", "start: web false, mail true"]);

    fixture.run(&["restart", "probe"]).unwrap();
    assert_eq!(fixture.trace(), ["configure: web false, mail true", "start: web false, mail true"]);
}

#[test]
fn is_on_fails_for_a_name_that_no_component_has_during_up_and_restart() {
    let fixture = Fixture::with(&[("web", STARTS), ("probe", STARTS)]);
    fixture.run(&["up"]).unwrap();
    fixture.component("probe", "start = function() trace('wbe ' .. on('wbe')) end");

    for command in [&["up"][..], &["restart", "probe"]] {
        assert_eq!(
            fixture.error(command),
            "is on: no component has the name \"wbe\" (the components are: web, probe)"
        );
    }
    assert_eq!(fixture.trace(), Vec::<String>::new());
}

#[test]
fn is_on_called_wrongly_or_while_a_file_loads_is_an_error_that_says_so() {
    let fixture = Fixture::with(&[("web", "start = function() berth.is_on() end")]);
    assert_eq!(fixture.error(&["up"]), "berth.is_on takes a component's name");

    fixture.component("web", "start = function() berth.is_on('web', 'probe') end");
    assert_eq!(fixture.error(&["up"]), "berth.is_on takes a component's name");

    fixture.write("web.lua", "berth.is_on('web')\nreturn { name = 'web' }\n");
    let error = fixture.error(&["up"]);
    assert!(error.ends_with("web.lua: berth.is_on can be called only from a hook"), "{error}");
}

/// The hooks of a component that say, in every command that runs no
/// configure hook, whether `web`, `mail`, and a name that no component has
/// are on.
const SAYS_IN_EVERY_COMMAND: &str = "
    start = function() end,
    status = function() trace('status: ' .. on('web') .. ' ' .. on('mail') .. ' ' .. on('wbe')) return { state = 'stopped' } end,
    stop = function(context)
      trace((context.down and 'down: ' or 'stop: ') .. on('web') .. ' ' .. on('mail') .. ' ' .. on('wbe'))
    end,
    logs = function() trace('logs: ' .. on('web') .. ' ' .. on('mail') .. ' ' .. on('wbe')) end";

#[test]
fn in_status_stop_down_and_logs_is_on_answers_from_the_saved_selection() {
    let fixture = Fixture::with(&[
        ("web", STARTS),
        ("mail", "on_by_default = false, start = function() end"),
        ("probe", STARTS),
    ]);
    fixture.run(&["up"]).unwrap();
    fixture.component("probe", SAYS_IN_EVERY_COMMAND);
    // The files now turn mail on and web off. The saved selection is that of
    // the last up.
    fixture.component("mail", STARTS);
    fixture.component("web", "on_by_default = false, start = function() end");

    fixture.run(&["status"]).unwrap();
    fixture.run(&["logs", "probe"]).unwrap();
    fixture.run(&["stop"]).unwrap();
    fixture.run(&["down"]).unwrap();

    assert_eq!(
        fixture.trace(),
        ["status: true false false", "logs: true false false", "stop: true false false", "down: true false false"]
    );
}

#[test]
fn restart_saves_its_selection_and_an_instance_that_was_never_up_has_no_component_on() {
    let fixture = Fixture::with(&[
        ("web", STARTS),
        ("mail", "on_by_default = false, start = function() end"),
        ("probe", SAYS_IN_EVERY_COMMAND),
    ]);
    fixture.run(&["status"]).unwrap();
    assert_eq!(fixture.trace(), ["status: false false false"]);

    fixture.component("probe", STARTS);
    fixture.run(&["up"]).unwrap();
    std::fs::remove_file(fixture.saved("selection.json")).unwrap();
    fixture.run(&["restart", "probe"]).unwrap();
    fixture.component("probe", SAYS_IN_EVERY_COMMAND);
    fixture.run(&["stop"]).unwrap();
    assert_eq!(fixture.trace(), ["stop: true false false"]);
}

/// The fields of a component whose start hook writes the component's name to
/// the trace, after `fields`.
fn started(name: &str, fields: &str) -> String {
    format!("{fields} start = function() trace('{name}') end")
}

/// A fixture with three pairs of components, each a component and one whose
/// `on_with` field names it: `web`, which is on by default, with `worker`;
/// `mail`, which is off by default, with `relay`; and `db`, whose `on` hook
/// turns it on when `--with postgres` is given, with `migrations`.
fn pairs() -> Fixture {
    let db_on = "on = function(options)
        for _, entry in ipairs(options.with) do
          if entry.name == 'postgres' then return true end
        end
        return false
      end,";
    Fixture::with(&[
        ("worker", &started("worker", "on_with = 'web',")),
        ("web", &started("web", "")),
        ("relay", &started("relay", "on_with = 'mail',")),
        ("mail", &started("mail", "on_by_default = false,")),
        ("migrations", &started("migrations", "on_with = 'db',")),
        ("db", &started("db", db_on)),
        ("postgres", "on_by_default = false"),
    ])
}

#[test]
fn a_component_with_on_with_is_on_exactly_when_the_named_component_is() {
    let fixture = pairs();

    fixture.run(&["up"]).unwrap();
    assert_eq!(fixture.trace(), ["worker", "web"]);

    fixture.run(&["up", "--with", "mail"]).unwrap();
    assert_eq!(fixture.trace(), ["worker", "web", "relay", "mail"]);

    fixture.run(&["up", "--with", "postgres", "--without", "mail"]).unwrap();
    assert_eq!(fixture.trace(), ["worker", "web", "migrations", "db"]);

    fixture.run(&["up", "--without", "web", "--without", "postgres"]).unwrap();
    assert_eq!(fixture.trace(), Vec::<String>::new());
}

#[test]
fn the_with_option_does_not_turn_on_a_component_whose_on_with_names_a_component_that_is_off() {
    let fixture = pairs();

    fixture.run(&["up", "--with", "relay", "--with", "migrations"]).unwrap();

    assert_eq!(fixture.trace(), ["worker", "web"]);
}

#[test]
fn the_without_option_turns_off_a_component_whose_on_with_names_a_component_that_is_on() {
    let fixture = pairs();

    fixture.run(&["up", "--without", "worker"]).unwrap();

    assert_eq!(fixture.trace(), ["web"]);
}

#[test]
fn on_with_together_with_an_on_hook_is_an_error_that_names_the_component() {
    let fixture = Fixture::with(&[
        ("web", &started("web", "")),
        ("worker", &started("worker", "on_with = 'web', on = function() return true end,")),
    ]);

    for command in ["up", "status"] {
        let error = fixture.error(&[command]);
        assert!(
            error.ends_with(
                "worker.lua: component worker: the fields \"on\" and \"on_with\" both decide whether the \
                 component is on: give one of them"
            ),
            "{error}"
        );
    }
    assert_eq!(fixture.trace(), Vec::<String>::new());
}

#[test]
fn an_on_with_that_names_no_loaded_component_is_an_error_that_names_the_component() {
    let fixture =
        Fixture::with(&[("web", &started("web", "")), ("worker", &started("worker", "on_with = 'wbe',"))]);

    let error = fixture.error(&["up"]);

    assert!(
        error.ends_with(
            "worker.lua: component worker: the field \"on_with\" names \"wbe\", and no component has that name"
        ),
        "{error}"
    );
    assert_eq!(fixture.trace(), Vec::<String>::new());
}

#[test]
fn restart_of_a_component_that_on_with_turned_off_fails_with_a_message_that_names_the_other_component() {
    let fixture = pairs();
    fixture.run(&["up"]).unwrap();
    fixture.trace();

    assert_eq!(
        fixture.error(&["restart", "relay"]),
        "restart relay: the component relay is off: its \"on_with\" field names mail, and the component \
         mail is off"
    );
    assert_eq!(fixture.trace(), Vec::<String>::new());

    // The control: the same command restarts the component once mail is on.
    fixture.run(&["up", "--with", "mail"]).unwrap();
    fixture.trace();
    fixture.run(&["restart", "relay"]).unwrap();
    assert_eq!(fixture.trace(), ["relay"]);
}

#[test]
fn restart_of_a_component_that_the_without_option_turned_off_says_how_to_turn_it_on() {
    let fixture = pairs();
    fixture.run(&["up", "--without", "worker"]).unwrap();

    assert_eq!(
        fixture.error(&["restart", "worker"]),
        "restart worker: the component worker is off: turn it on with berth up --with worker"
    );
}

#[test]
fn a_chain_of_on_with_fields_follows_the_last_component_that_it_names() {
    let fixture = Fixture::with(&[
        ("first", &started("first", "on_with = 'second',")),
        ("second", &started("second", "on_with = 'third',")),
        ("third", &started("third", "on_by_default = false,")),
    ]);

    fixture.run(&["up"]).unwrap();
    assert_eq!(fixture.trace(), Vec::<String>::new());

    fixture.run(&["up", "--with", "third"]).unwrap();
    assert_eq!(fixture.trace(), ["first", "second", "third"]);

    fixture.run(&["up", "--without", "second"]).unwrap();
    assert_eq!(fixture.trace(), ["third"]);
}

#[test]
fn a_cycle_of_on_with_fields_is_an_error_for_up_and_does_not_keep_stop_from_stopping() {
    let fixture = Fixture::with(&[
        ("other", &started("other", "")),
        ("first", "on_with = 'second', stop = function() trace('stop first') end"),
        ("second", "on_with = 'first', stop = function() trace('stop second') end"),
        ("alone", "on_with = 'alone', stop = function() trace('stop alone') end"),
    ]);

    assert_eq!(fixture.error(&["up"]), "the \"on_with\" fields of these components form a cycle: first, second");
    assert_eq!(fixture.trace(), Vec::<String>::new());

    fixture.run(&["stop"]).unwrap();
    assert_eq!(fixture.trace(), ["stop alone", "stop second", "stop first"]);
}

#[test]
fn a_component_with_on_with_is_on_in_status_and_in_help_as_the_named_component_is() {
    let fixture = pairs();
    fixture.run(&["up"]).unwrap();

    let status = fixture.run(&["status", "--json"]).unwrap();
    let status: serde_json::Value = serde_json::from_str(&status).unwrap();
    assert_eq!(status["components"]["worker"]["on"], true);
    assert_eq!(status["components"]["relay"]["on"], false);

    let help = fixture.run(&["up", "--help"]).unwrap();
    let line = help.lines().find(|line| line.trim_start().starts_with("relay")).unwrap();
    assert_eq!(line.split_whitespace().collect::<Vec<_>>().join(" "), "relay on when mail is on");
}

#[test]
fn an_on_hook_that_calls_is_on_is_an_error_that_says_to_use_on_with() {
    let fixture = Fixture::with(&[
        ("web", &started("web", "")),
        ("worker", &started("worker", "on = function() return berth.is_on('web') end,")),
    ]);

    assert_eq!(
        fixture.error(&["up"]),
        "berth.is_on: an \"on\" hook cannot ask whether a component is on, because the run has not \
         settled that yet: to be on with another component, use the field \"on_with\""
    );
    assert_eq!(fixture.trace(), Vec::<String>::new());
}
