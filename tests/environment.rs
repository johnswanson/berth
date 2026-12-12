//! The instance's environment, its secrets, and the helpers that start
//! processes, through the engine's entry point. Every test but the last has
//! a containment that starts nothing, and no test reads a user directory.

mod common;

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use berth::containment::{BestEffort, Containment, Member, MemoryCoverage, Start};
use berth::{Data, Description, Error, Invocation};
use serde_json::json;

/// A value that no other text of a test contains.
const SECRET: &str = "s3cr3t-9f1c7e-token";

/// One call of `start` that a [`Recording`] received.
#[derive(Clone)]
struct Started {
    component: String,
    command: Vec<String>,
    env: BTreeMap<String, String>,
    cwd: PathBuf,
    log: PathBuf,
}

/// A containment that starts nothing. It records each start, answers with
/// the process id 4242, and lists the processes in `members`.
#[derive(Default)]
struct Recording {
    started: Rc<RefCell<Vec<Started>>>,
    members: Rc<RefCell<Vec<Member>>>,
    /// What each stop was of: a component's name, or `every process`.
    stopped: Rc<RefCell<Vec<String>>>,
    /// The error that `start` fails with, when there is one.
    start_error: Option<String>,
}

impl Containment for Recording {
    fn start(&self, start: &Start) -> Result<u32, Error> {
        self.started.borrow_mut().push(Started {
            component: start.component.to_string(),
            command: start.command.to_vec(),
            env: start.env.clone(),
            cwd: start.cwd.to_path_buf(),
            log: start.log.to_path_buf(),
        });
        match &self.start_error {
            Some(message) => Err(Error::new(message.clone())),
            None => Ok(4242),
        }
    }
    fn members(&self, _identity: &str) -> Result<Vec<Member>, Error> {
        Ok(self.members.borrow().clone())
    }
    fn stop(&self, _identity: &str, component: Option<&str>, _grace: Duration) -> Result<(), Error> {
        self.stopped.borrow_mut().push(component.unwrap_or("every process").to_string());
        Ok(())
    }
    fn limit_memory(&self, _identity: &str, _bytes: Option<u64>) -> Result<MemoryCoverage, Error> {
        Ok(MemoryCoverage::NotEnforced)
    }
}

/// A temporary worktree, and the environment of the caller of berth.
struct Fixture {
    worktree: tempfile::TempDir,
    config_home: tempfile::TempDir,
    containment: Recording,
    env: BTreeMap<String, String>,
}

impl Fixture {
    fn new() -> Fixture {
        Fixture {
            worktree: tempfile::tempdir().unwrap(),
            config_home: tempfile::tempdir().unwrap(),
            containment: Recording::default(),
            env: BTreeMap::new(),
        }
    }

    /// Adds a variable to the caller's environment.
    fn inherit(mut self, name: &str, value: &str) -> Fixture {
        self.env.insert(name.to_string(), value.to_string());
        self
    }

    /// Makes the fixture's temporary configuration home the caller's, and
    /// writes `source` there as the one Lua component file.
    fn lua(mut self, source: &str) -> Fixture {
        let dir = self.config_home.path().join("berth");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("config.toml"), "components = [\"components.lua\"]\n").unwrap();
        std::fs::write(dir.join("components.lua"), source).unwrap();
        let home = self.config_home.path().to_str().unwrap().to_string();
        self.env.insert("XDG_CONFIG_HOME".to_string(), home);
        self
    }

    fn root(&self) -> PathBuf {
        self.worktree.path().canonicalize().unwrap()
    }

    fn instance_dir(&self) -> PathBuf {
        self.root().join(".berth")
    }

    fn run(&self, components: &[Description], args: &[&str]) -> Result<String, Error> {
        let mut out = Vec::new();
        berth::run(Invocation {
            args: &common::argv(args),
            root: Some(self.worktree.path()),
            components,
            env: &self.env,
            containment: &self.containment,
            out: &mut out,
            machine: berth::Machine::default(),
        })?;
        Ok(String::from_utf8(out).unwrap())
    }

    /// The one start that the containment received.
    fn started(&self) -> Started {
        let started = self.containment.started.borrow();
        assert_eq!(started.len(), 1, "the containment received one start");
        started[0].clone()
    }
}

/// A component that only configures: its configure hook is `change`.
fn configures(name: &str, change: impl Fn(&mut Data) + 'static) -> Description {
    Description::named(name).hook("configure", move |_, settings| {
        let mut settings = settings.clone();
        change(&mut settings);
        Ok(settings)
    })
}

/// A component that is the one process `serve`.
fn server() -> Description {
    Description::process("server", common::argv(&["serve"])).set("after", json!(["settings"]))
}

fn map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect()
}

#[test]
fn a_process_of_the_instance_gets_the_environment_and_the_secret_environment_that_configure_hooks_set() {
    let fixture = Fixture::new().inherit("PATH", "/bin").inherit("PORT", "1");
    let seen = Rc::new(RefCell::new(Data::Null));
    let seen_by_hook = seen.clone();
    let components = [
        configures("settings", |settings| {
            settings["env"]["PORT"] = json!("3000");
            settings["secret_env"]["TOKEN"] = json!(SECRET);
        }),
        configures("reader", move |settings| *seen_by_hook.borrow_mut() = settings.clone())
            .set("after", json!(["settings"])),
        server(),
    ];

    fixture.run(&components, &["up"]).unwrap();

    assert_eq!(seen.borrow()["env"], json!({ "PORT": "3000" }));
    assert_eq!(seen.borrow()["secret_env"], json!({ "TOKEN": SECRET }));
    let started = fixture.started();
    assert_eq!(started.env, map(&[("PATH", "/bin"), ("PORT", "3000"), ("TOKEN", SECRET)]));
    assert_eq!(started.cwd, fixture.root());
    assert_eq!(started.log, fixture.instance_dir().join("logs/server.log"));
}

#[test]
fn a_configure_hook_declares_inherited_variables_to_remove_by_exact_name_or_by_prefix() {
    let fixture = Fixture::new()
        .inherit("PATH", "/bin")
        .inherit("JAVA_OPTS", "-Xmx1g")
        .inherit("JAVA_OPTS_EXTRA", "kept: the name JAVA_OPTS is exact")
        .inherit("MB_DB_HOST", "elsewhere")
        .inherit("MB_SITE_NAME", "inherited")
        .inherit("MB", "kept: MB_ is not a prefix of MB");
    let components = [
        configures("settings", |settings| {
            settings["env_remove"]["names"] = json!(["JAVA_OPTS"]);
            settings["env_remove"]["prefixes"] = json!(["MB_"]);
            // The removal is of inherited variables, not of the instance's.
            settings["env"]["MB_SITE_NAME"] = json!("instance");
        }),
        server(),
    ];

    fixture.run(&components, &["up"]).unwrap();

    assert_eq!(
        fixture.started().env,
        map(&[
            ("PATH", "/bin"),
            ("JAVA_OPTS_EXTRA", "kept: the name JAVA_OPTS is exact"),
            ("MB", "kept: MB_ is not a prefix of MB"),
            ("MB_SITE_NAME", "instance"),
        ])
    );
}

#[test]
fn a_lua_configure_hook_reads_and_sets_both_environments_and_the_removals() {
    let fixture = Fixture::new().inherit("PATH", "/bin").inherit("MB_DB_HOST", "elsewhere").lua(
        "return {\n\
           { name = 'settings',\n\
             configure = function(settings)\n\
               settings.env.PORT = '3000'\n\
               settings.secret_env.TOKEN = 's3cr3t-9f1c7e-token'\n\
               table.insert(settings.env_remove.prefixes, 'MB_')\n\
               table.insert(settings.env_remove.names, 'XDG_CONFIG_HOME')\n\
               return settings\n\
             end },\n\
           { name = 'reader', after = { 'settings' },\n\
             configure = function(settings)\n\
               settings.env.SEEN = settings.env.PORT .. ' ' .. settings.secret_env.TOKEN\n\
               return settings\n\
             end },\n\
           { name = 'server', after = { 'reader' },\n\
             start = function() return { pid = berth.start_process('server', { 'serve' }) } end },\n\
         }\n",
    );

    fixture.run(&[], &["up"]).unwrap();

    let seen = format!("3000 {SECRET}");
    assert_eq!(
        fixture.started().env,
        map(&[("PATH", "/bin"), ("PORT", "3000"), ("SEEN", &seen), ("TOKEN", SECRET)])
    );
}

#[test]
fn remove_env_appends_names_and_prefixes_to_the_removals_and_a_process_then_lacks_those_variables() {
    let fixture = Fixture::new()
        .inherit("PATH", "/bin")
        .inherit("KEPT", "kept")
        .inherit("FIRST", "1")
        .inherit("JAVA_OPTS", "-Xmx1g")
        .inherit("MB_DB_HOST", "elsewhere")
        .inherit("MB_SITE_NAME", "caller")
        .inherit("LAST", "9")
        .lua(
            "return {\n\
               { name = 'settings',\n\
                 configure = function(settings)\n\
                   table.insert(settings.env_remove.names, 'FIRST')\n\
                   local returned = table.pack(berth.remove_env(settings, {\n\
                     names = { 'JAVA_OPTS', 'XDG_CONFIG_HOME' },\n\
                     prefixes = { 'MB_' },\n\
                   }))\n\
                   berth.remove_env(settings, { names = { 'LAST' } })\n\
                   berth.remove_env(settings, {})\n\
                   settings.env.RETURNED = tostring(returned.n)\n\
                   settings.env.NAMES = table.concat(settings.env_remove.names, ' ')\n\
                   settings.env.PREFIXES = table.concat(settings.env_remove.prefixes, ' ')\n\
                   return settings\n\
                 end },\n\
               { name = 'server', after = { 'settings' },\n\
                 start = function() return { pid = berth.start_process('server', { 'serve' }) } end },\n\
             }\n",
        );

    fixture.run(&[], &["up"]).unwrap();

    assert_eq!(
        fixture.started().env,
        map(&[
            ("PATH", "/bin"),
            ("KEPT", "kept"),
            ("RETURNED", "0"),
            ("NAMES", "FIRST JAVA_OPTS XDG_CONFIG_HOME LAST"),
            ("PREFIXES", "MB_"),
        ])
    );
}

#[test]
fn a_configure_hook_that_leaves_a_wrong_environment_is_an_error_that_names_the_component_and_starts_nothing() {
    type Change = fn(&mut Data);
    let cases: [(Change, &str); 7] = [
        (
            |settings| settings["env"] = json!(["PORT=3000"]),
            "component settings: the setting \"env\" must be a record of variable names to values",
        ),
        (
            |settings| settings["env"]["PORT"] = json!(3000),
            "component settings: the setting \"env\": the value of PORT must be text",
        ),
        (
            |settings| settings["secret_env"]["TOKEN"] = json!(["s3cr3t-9f1c7e-token"]),
            "component settings: the setting \"secret_env\": the value of TOKEN must be text",
        ),
        (
            |settings| settings["env"]["MY PORT"] = json!("3000"),
            "component settings: the setting \"env\": \"MY PORT\" cannot name a variable: a name \
             has letters, digits, and underscores, and does not start with a digit",
        ),
        (
            |settings| settings["env_remove"] = json!(["MB_"]),
            "component settings: the setting \"env_remove\" must be a record with the fields \
             \"names\" and \"prefixes\", each a list of texts",
        ),
        (
            |settings| settings["env_remove"]["prefix"] = json!(["MB_"]),
            "component settings: the setting \"env_remove\" must be a record with the fields \
             \"names\" and \"prefixes\", each a list of texts",
        ),
        (
            |settings| settings["env_remove"]["prefixes"] = json!([""]),
            "component settings: the setting \"env_remove\": an empty prefix would remove every \
             inherited variable",
        ),
    ];
    for (change, message) in cases {
        let fixture = Fixture::new();
        let components = [configures("settings", change), server()];

        let error = fixture.run(&components, &["up"]).unwrap_err();

        assert_eq!(error.to_string(), message);
        assert!(fixture.containment.started.borrow().is_empty());
        assert!(!fixture.instance_dir().exists());
    }
}

/// A configure-only component that sets `PORT`, a greeting with characters
/// that a shell treats specially, and the secret `TOKEN`.
fn settings_with_a_secret() -> Description {
    configures("settings", |settings| {
        settings["env"]["PORT"] = json!("3000");
        settings["env"]["GREETING"] = json!("it's $HOME; `date`\nsecond line");
        settings["secret_env"]["TOKEN"] = json!(SECRET);
    })
}

/// The variables that a shell has after it sources `file`, given none.
fn sourced(file: &Path) -> BTreeMap<String, String> {
    let output = std::process::Command::new("/bin/sh")
        .args(["-c", ". \"$1\" && env -0", "sh"])
        .arg(file)
        .env_clear()
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let variables = String::from_utf8(output.stdout).unwrap();
    let mut sourced = BTreeMap::new();
    for variable in variables.split('\0').filter(|variable| !variable.is_empty()) {
        let (name, value) = variable.split_once('=').unwrap();
        // The shell sets these itself.
        if !["PWD", "SHLVL", "_", "OLDPWD"].contains(&name) {
            sourced.insert(name.to_string(), value.to_string());
        }
    }
    sourced
}

#[test]
fn up_writes_a_file_that_a_shell_sources_to_get_both_environments_and_only_the_owner_can_read_it() {
    let fixture = Fixture::new().inherit("PATH", "/bin");
    let file = fixture.instance_dir().join("env");

    fixture.run(&[settings_with_a_secret()], &["up"]).unwrap();

    assert_eq!(
        sourced(&file),
        map(&[
            ("PORT", "3000"),
            ("GREETING", "it's $HOME; `date`\nsecond line"),
            ("TOKEN", SECRET),
        ])
    );
    assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);

    // The next up replaces the file, whatever its mode had become.
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
    let changed = configures("settings", |settings| settings["env"]["PORT"] = json!("3001"));
    fixture.run(&[changed], &["up"]).unwrap();

    assert_eq!(sourced(&file), map(&[("PORT", "3001")]));
    assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
}

/// Every file under `dir`, with its content.
fn files_under(dir: &Path) -> Vec<(PathBuf, String)> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files.extend(files_under(&path));
        } else {
            let content = String::from_utf8_lossy(&std::fs::read(&path).unwrap()).into_owned();
            files.push((path, content));
        }
    }
    files
}

#[test]
fn a_secret_is_in_no_saved_file_but_the_environment_file() {
    let fixture = Fixture::new();
    let components = [
        settings_with_a_secret().set("options", json!([{ "name": "label" }])),
        // Its state holds the secret, alone and inside a longer text.
        Description::named("leaky").set("after", json!(["settings"])).hook("start", |_, context| {
            let token = context["settings"]["secret_env"]["TOKEN"].as_str().unwrap();
            Ok(json!({ "token": token, "url": format!("http://localhost/?token={token}&x=1") }))
        }),
    ];

    fixture.run(&components, &["up", "--label", &format!("label-{SECRET}")]).unwrap();

    let files = files_under(&fixture.instance_dir());
    let names: Vec<&str> =
        files.iter().map(|(path, _)| path.file_name().unwrap().to_str().unwrap()).collect();
    assert_eq!(names.len(), 6, "the saved files are {names:?}");
    for (path, content) in &files {
        let is_environment_file = path == &fixture.instance_dir().join("env");
        assert_eq!(content.contains(SECRET), is_environment_file, "{}", path.display());
    }
    let state: Data =
        serde_json::from_str(&std::fs::read_to_string(fixture.instance_dir().join("state.json")).unwrap())
            .unwrap();
    assert_eq!(
        state["components"]["leaky"]["state"],
        json!({ "token": "[secret TOKEN]", "url": "http://localhost/?token=[secret TOKEN]&x=1" })
    );
}

/// A hook that fails with a message that holds the secret of its context.
fn fails_with_the_secret(_: &berth::Helpers<'_>, context: &Data) -> Result<Data, Error> {
    let token = context["settings"]["secret_env"]["TOKEN"].as_str().unwrap();
    Err(Error::new(format!("cannot log in with the token {token}")))
}

#[test]
fn a_secret_is_in_no_error_message() {
    let after_settings = |name: &str| Description::named(name).set("after", json!(["settings"]));
    let cases = [
        (
            after_settings("reader").hook("configure", |helpers, settings| {
                fails_with_the_secret(helpers, &json!({ "settings": settings }))
            }),
            "cannot log in with the token [secret TOKEN]",
        ),
        (
            after_settings("server").hook("start", fails_with_the_secret),
            "cannot log in with the token [secret TOKEN]",
        ),
        (
            after_settings("server").hook("start", |_, _| Ok(Data::Null)).hook("status", |_, context| {
                Ok(json!({ "token": context["settings"]["secret_env"]["TOKEN"] }))
            }),
            "component server: the status hook must return a record whose state is \"running\" \
             or \"stopped\", and it returned {\"token\":\"[secret TOKEN]\"}",
        ),
        (
            after_settings("server").hook("configure", |_, settings| Ok(settings["secret_env"]["TOKEN"].clone())),
            "component server: the configure hook must return the settings, and it returned \
             \"[secret TOKEN]\"",
        ),
    ];
    for (component, message) in cases {
        let fixture = Fixture::new();

        let error = fixture.run(&[settings_with_a_secret(), component], &["up"]).unwrap_err();

        assert_eq!(error.to_string(), message);
    }
}

#[test]
fn a_secret_is_not_in_the_error_of_a_process_that_does_not_start_or_of_a_lua_hook() {
    let mut fixture = Fixture::new().lua(
        "return { name = 'lua', after = { 'settings' },\n\
           start = function(context) error('no login with ' .. context.settings.secret_env.TOKEN) end }\n",
    );
    let error = fixture.run(&[settings_with_a_secret()], &["up"]).unwrap_err();
    assert_eq!(error.to_string(), "no login with [secret TOKEN]");

    fixture.env.clear();
    fixture.containment.start_error = Some(format!("cannot start serve with TOKEN={SECRET}"));
    let error = fixture.run(&[settings_with_a_secret(), server()], &["up"]).unwrap_err();
    assert_eq!(error.to_string(), "cannot start serve with TOKEN=[secret TOKEN]");
}

#[test]
fn a_component_built_from_a_command_line_has_start_stop_and_status_hooks() {
    let fixture = Fixture::new().inherit("PATH", "/bin");
    let components = [Description::process("server", common::argv(&["serve", "--port", "3000"]))];

    assert!(fixture.run(&components, &["status"]).unwrap().contains("\nserver: stopped\n"));
    fixture.run(&components, &["up"]).unwrap();

    let started = fixture.started();
    assert_eq!(started.component, "server");
    assert_eq!(started.command, ["serve", "--port", "3000"]);

    let member = Member { pid: 4242, component: Some("server".to_string()) };
    fixture.containment.members.borrow_mut().push(member);
    assert!(fixture.run(&components, &["status"]).unwrap().contains("\nserver: running, ready\n"));
    assert_eq!(fixture.run(&components, &["up"]).unwrap(), "server: unchanged\n");
    fixture.run(&components, &["stop"]).unwrap();
    assert_eq!(*fixture.containment.stopped.borrow(), ["server", "every process"]);
}

#[test]
fn lua_builds_a_component_from_a_command_line_and_can_change_it() {
    let fixture = Fixture::new().inherit("PATH", "/bin");
    let trace = fixture.root().join("trace");
    let fixture = fixture.lua(&format!(
        "local server = berth.process_component('server', {{ 'serve', '--port', '3000' }})\n\
         local status = server.status\n\
         server.status = function(context)\n\
           local record = status(context)\n\
           local file = assert(io.open({trace:?}, 'a'))\n\
           file:write(record.state, '\\n')\n\
           file:close()\n\
           return record\n\
         end\n\
         server.on_by_default = true\n\
         return server\n",
    ));

    assert_eq!(fixture.run(&[], &["up"]).unwrap(), "server: started\n");

    let started = fixture.started();
    assert_eq!(started.component, "server");
    assert_eq!(started.command, ["serve", "--port", "3000"]);
    let state = std::fs::read_to_string(fixture.instance_dir().join("state.json")).unwrap();
    let state: Data = serde_json::from_str(&state).unwrap();
    assert_eq!(state["components"]["server"]["state"], json!({ "pid": 4242 }));

    let member = Member { pid: 4242, component: Some("server".to_string()) };
    fixture.containment.members.borrow_mut().push(member);
    assert!(fixture.run(&[], &["status"]).unwrap().contains("\nserver: running, ready\n"));
    assert_eq!(std::fs::read_to_string(&trace).unwrap(), "stopped\nrunning\n");
    fixture.run(&[], &["stop"]).unwrap();
    assert_eq!(*fixture.containment.stopped.borrow(), ["server", "every process"]);
}

#[test]
fn a_helper_that_lua_calls_wrongly_is_an_error_that_says_how_to_call_it() {
    let fixture = Fixture::new().lua("return berth.process_component('server', 'serve --port 3000')\n");
    let file = fixture.config_home.path().join("berth/components.lua");
    assert_eq!(
        fixture.run(&[], &["up"]).unwrap_err().to_string(),
        format!(
            "{}: berth.process_component takes a component's name and a command, which is a \
             list of the program and its arguments",
            file.display()
        )
    );

    let fixture = Fixture::new()
        .lua("return { name = 'server', status = function() return berth.has_processes() end }\n");
    assert_eq!(
        fixture.run(&[], &["status"]).unwrap_err().to_string(),
        "berth.has_processes takes a component's name"
    );
}

/// Stops every process of an instance when the value is dropped.
struct StopOnDrop(String);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        let _ = BestEffort.stop(&self.0, None, Duration::ZERO);
    }
}

#[test]
fn a_real_process_of_a_lua_component_has_the_instances_environment_directory_log_and_group() {
    let mut fixture = Fixture::new()
        .inherit("PATH", &std::env::var("PATH").unwrap())
        .inherit("MB_DB_HOST", "elsewhere")
        .lua(
            "local web = berth.process_component('web', { 'sh', '-c',\n\
               'echo \"$PORT $TOKEN ${MB_DB_HOST-removed} $PWD\"; echo $$ > pid; exec sleep 30' })\n\
             web.after = { 'settings' }\n\
             return {\n\
               web,\n\
               { name = 'settings',\n\
                 configure = function(settings)\n\
                   settings.env.PORT = '3000'\n\
                   settings.secret_env.TOKEN = 's3cr3t-9f1c7e-token'\n\
                   table.insert(settings.env_remove.prefixes, 'MB_')\n\
                   return settings\n\
                 end },\n\
             }\n",
        );
    let identity = berth::identity_for_root(&fixture.root());
    let _stop = StopOnDrop(identity.clone());
    let run = |fixture: &Fixture, args: &[&str]| {
        let mut out = Vec::new();
        berth::run(Invocation {
            args: &common::argv(args),
            root: Some(fixture.worktree.path()),
            components: &[],
            env: &fixture.env,
            containment: &BestEffort,
            out: &mut out,
            machine: berth::Machine::default(),
        })
        .unwrap();
        String::from_utf8(out).unwrap()
    };

    assert_eq!(run(&fixture, &["up"]), "web: started\n");

    let pid = common::pid_from_file(&fixture.root().join("pid"));
    let members = BestEffort.members(&identity).unwrap();
    assert!(members.iter().any(|member| member.pid == pid && member.component.as_deref() == Some("web")));
    assert_eq!(
        std::fs::read_to_string(fixture.instance_dir().join("logs/web.log")).unwrap(),
        format!("3000 {SECRET} removed {}\n", fixture.root().display())
    );
    assert!(run(&fixture, &["status"]).contains("\nweb: running, ready\n"));

    // A later caller has another environment, and stop still finds the process.
    fixture.env.remove("MB_DB_HOST");
    run(&fixture, &["stop"]);
    common::wait_for("the process to exit", || !common::alive(pid));
    assert!(run(&fixture, &["status"]).contains("\nweb: stopped\n"));
}
