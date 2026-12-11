//! `status`, `logs NAME`, and `down`, and what `stop` and `down` do without
//! the saved files, through the engine's entry point. The tests of `status`
//! and of the hooks use fake components and a fake containment. The tests of
//! the log file and of what `down` kills start real, short-lived processes.

mod common;

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use berth::containment::{BestEffort, Containment, Member, MemoryCoverage, Start};
use berth::{Clock, Data, Description, Error, Helpers, Invocation};
use serde_json::json;

/// The calls that the hooks and the containment received, in order.
type Calls = Rc<RefCell<Vec<String>>>;

/// A containment that starts nothing. It lists the members that a test gave
/// it, and records each stop and each change of the memory limit.
struct Fake {
    calls: Calls,
    members: Vec<Member>,
}

impl Containment for Fake {
    fn start(&self, start: &Start) -> Result<u32, Error> {
        panic!("a fake component started the process {:?}", start.command)
    }
    fn members(&self, _identity: &str) -> Result<Vec<Member>, Error> {
        Ok(self.members.clone())
    }
    fn stop(&self, _identity: &str, component: Option<&str>, _grace: Duration) -> Result<(), Error> {
        self.calls.borrow_mut().push(format!("kill {}", component.unwrap_or("every process")));
        Ok(())
    }
    fn limit_memory(&self, _identity: &str, bytes: Option<u64>) -> Result<MemoryCoverage, Error> {
        self.calls.borrow_mut().push(format!("limit memory to {bytes:?}"));
        Ok(MemoryCoverage::NotEnforced)
    }
}

/// The machine's clock.
struct Machine(Instant);

impl Clock for Machine {
    fn now(&self) -> Duration {
        self.0.elapsed()
    }
    fn sleep(&self, duration: Duration) {
        std::thread::sleep(duration)
    }
}

/// A temporary worktree and a record of the calls made during its commands.
/// Every real process of its instance is stopped when the value is dropped.
struct Fixture {
    dir: tempfile::TempDir,
    config_home: tempfile::TempDir,
    calls: Calls,
    /// The argument of the latest call of each recording hook, by the text
    /// that the hook records.
    arguments: Rc<RefCell<BTreeMap<String, Data>>>,
    /// The members that the fake containment lists.
    members: Vec<Member>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = BestEffort.stop(&self.identity(), None, Duration::ZERO);
    }
}

fn member(pid: u32, component: &str) -> Member {
    Member { pid, component: Some(component.to_string()) }
}

impl Fixture {
    fn new() -> Fixture {
        Fixture {
            dir: tempfile::tempdir().unwrap(),
            config_home: tempfile::tempdir().unwrap(),
            calls: Calls::default(),
            arguments: Default::default(),
            members: Vec::new(),
        }
    }

    fn root(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap()
    }

    fn identity(&self) -> String {
        berth::identity_for_root(&self.root())
    }

    /// The instance directory.
    fn instance_dir(&self) -> PathBuf {
        self.root().join(".berth")
    }

    /// Writes `config` as the config file of the user directory.
    fn write_config(&self, config: &str) {
        let user_dir = self.config_home.path().join("berth");
        std::fs::create_dir_all(&user_dir).unwrap();
        std::fs::write(user_dir.join("config.toml"), config).unwrap();
    }

    /// A hook that records `call` and its argument, and returns nothing.
    fn recorder(&self, call: &str) -> impl Fn(&Helpers, &Data) -> Result<Data, Error> + 'static + use<> {
        let (calls, arguments) = (self.calls.clone(), self.arguments.clone());
        let call = call.to_string();
        move |_, argument| {
            calls.borrow_mut().push(call.clone());
            arguments.borrow_mut().insert(call.clone(), argument.clone());
            Ok(Data::Null)
        }
    }

    /// A status hook that records `status NAME` and its argument, and says
    /// that the component is running.
    fn running(&self, name: &str) -> impl Fn(&Helpers, &Data) -> Result<Data, Error> + 'static {
        let record = self.recorder(&format!("status {name}"));
        move |helpers, context| {
            record(helpers, context)?;
            Ok(json!({ "state": "running" }))
        }
    }

    /// A configure hook that records `configure NAME`, and returns the
    /// settings with the field `configured_by` set to the name.
    fn configure(&self, name: &str) -> impl Fn(&Helpers, &Data) -> Result<Data, Error> + 'static {
        let record = self.recorder(&format!("configure {name}"));
        let name = name.to_string();
        move |helpers, settings| {
            record(helpers, settings)?;
            let mut settings = settings.clone();
            settings["configured_by"] = json!(name);
            Ok(settings)
        }
    }

    /// The argument of the latest call that recorded `call`.
    fn argument(&self, call: &str) -> Data {
        self.arguments.borrow().get(call).unwrap_or_else(|| panic!("no call {call:?}")).clone()
    }

    /// The calls made since the last call of this function.
    fn calls(&self) -> Vec<String> {
        self.calls.take()
    }

    /// A component whose start hook returns the state `{"started": NAME}`,
    /// and whose stop hook records `stop NAME`.
    fn fake(&self, name: &str) -> Description {
        let state = json!({ "started": name });
        Description::named(name)
            .hook("start", move |_, _| Ok(state.clone()))
            .hook("stop", self.recorder(&format!("stop {name}")))
    }

    /// The settings that a hook receives when the instance saved none.
    fn bare_settings(&self) -> Data {
        json!({
            "root": self.root(),
            "instance_dir": self.instance_dir(),
            "identity": self.identity(),
            "options": {},
        })
    }

    fn run_in(
        &self,
        containment: &dyn Containment,
        components: &[Description],
        args: &[&str],
    ) -> (String, Result<(), Error>) {
        let mut env = common::plain_env();
        env.insert("XDG_CONFIG_HOME".to_string(), self.config_home.path().to_str().unwrap().to_string());
        let mut out = Vec::new();
        let result = berth::run(Invocation {
            args: &common::argv(args),
            root: Some(self.dir.path()),
            components,
            env: &env,
            containment,
            out: &mut out,
            machine: berth::Machine {
                clock: Some(&Machine(Instant::now())),
                port_is_free: Some(&|_| true),
                ..Default::default()
            },
        });
        (String::from_utf8(out).unwrap(), result)
    }

    /// Runs berth in the worktree with the fake containment, and returns
    /// what it printed.
    fn run(&self, components: &[Description], args: &[&str]) -> String {
        let fake = Fake { calls: self.calls.clone(), members: self.members.clone() };
        let (out, result) = self.run_in(&fake, components, args);
        result.unwrap_or_else(|error| panic!("berth {args:?} failed: {error}"));
        out
    }

    /// The error of a run of berth with the fake containment.
    fn error(&self, components: &[Description], args: &[&str]) -> String {
        let fake = Fake { calls: self.calls.clone(), members: self.members.clone() };
        self.run_in(&fake, components, args).1.unwrap_err().to_string()
    }

    /// Runs berth in the worktree with real processes, and returns what it
    /// printed.
    fn run_real(&self, components: &[Description], args: &[&str]) -> String {
        let (out, result) = self.run_in(&BestEffort, components, args);
        result.unwrap_or_else(|error| panic!("berth {args:?} failed: {error}"));
        out
    }

    fn status_json(&self, components: &[Description]) -> Data {
        serde_json::from_str(&self.run(components, &["status", "--json"])).unwrap()
    }
}

#[test]
fn status_json_is_one_object_with_the_identity_the_components_the_ports_and_the_processes() {
    let mut fixture = Fixture::new();
    let components = [
        fixture.fake("web").set("ports", json!(["http", "debug"])).hook("status", |_, _| {
            Ok(json!({ "state": "running", "url": "http://localhost/", "workers": 3 }))
        }),
        fixture.fake("mail").set("ports", json!(["smtp"])),
    ];
    fixture.run(&components, &["up"]);
    fixture.members = vec![member(4242, "web"), Member { pid: 4243, component: None }];

    let status = fixture.status_json(&components);

    let saved: Data =
        serde_json::from_str(&std::fs::read_to_string(fixture.instance_dir().join("ports.json")).unwrap())
            .unwrap();
    let http = saved["web"]["http"]["port"].as_u64().unwrap();
    assert!(http >= 10000, "{saved}");
    assert_eq!(
        status,
        json!({
            "identity": fixture.identity(),
            "root": fixture.root(),
            "instance_dir": fixture.instance_dir(),
            "layers": [],
            "components": {
                "web": {
                    "on": true,
                    "state": "running",
                    "ready": true,
                    "ports": {
                        "http": { "port": http, "source": "assigned", "in_use": true },
                        "debug": {
                            "port": saved["web"]["debug"]["port"],
                            "source": "assigned",
                            "in_use": true,
                        },
                    },
                    "log": fixture.instance_dir().join("logs/web.log"),
                    "extra": { "url": "http://localhost/", "workers": 3 },
                },
                "mail": {
                    "on": true,
                    "state": "stopped",
                    "ready": false,
                    "ports": {
                        "smtp": { "port": saved["mail"]["smtp"]["port"], "source": "assigned", "in_use": true },
                    },
                    "log": fixture.instance_dir().join("logs/mail.log"),
                    "extra": {},
                },
            },
            "ports": saved,
            "processes": [
                { "pid": 4242, "component": "web" },
                { "pid": 4243, "component": null },
            ],
        })
    );
}

#[test]
fn status_shows_a_person_each_components_state_readiness_ports_log_and_extra_fields_then_the_processes() {
    let mut fixture = Fixture::new();
    let components = [
        Description::named("tweak").hook("configure", fixture.configure("tweak")),
        fixture
            .fake("web")
            .set("ports", json!(["http"]))
            .hook("status", |_, _| Ok(json!({ "state": "running", "url": "http://localhost/", "workers": 3 })))
            .hook("ready", |_, _| Ok(json!(false))),
        fixture.fake("mail").set("ports", json!(["smtp"])).set("on_by_default", json!(false)),
        fixture.fake("queue").hook("status", fixture.running("queue")),
    ];
    fixture.run(&components, &["up", "--with", "mail"]);
    fixture.run(&components, &["up", "--without", "mail"]);
    fixture.members = vec![member(4242, "web"), Member { pid: 4243, component: None }];

    let status = fixture.run(&components, &["status"]);

    let ports = &fixture.status_json(&components)["ports"];
    let dir = fixture.instance_dir();
    assert_eq!(
        status,
        format!(
            "instance {identity}\n\
             directory {dir}\n\
             layers: none\n\
             web: running, not ready\n\
             \x20 port http: {http} (assigned)\n\
             \x20 log: {dir}/logs/web.log\n\
             \x20 url: http://localhost/\n\
             \x20 workers: 3\n\
             queue: running, ready\n\
             \x20 log: {dir}/logs/queue.log\n\
             processes:\n\
             \x20 4242 web\n\
             \x20 4243 (no component)\n",
            identity = fixture.identity(),
            dir = dir.display(),
            http = ports["web"]["http"]["port"],
        )
    );
}

#[test]
fn status_says_that_there_are_no_processes_and_shows_why_a_component_cannot_become_ready() {
    let fixture = Fixture::new();
    let components = [fixture
        .fake("web")
        .hook("status", fixture.running("web"))
        .hook("ready", |_, _| Err(Error::new("the server exited")))];

    let status = fixture.run(&components, &["status"]);

    assert!(status.contains("\nweb: running, not ready: the server exited\n"), "{status}");
    assert!(status.ends_with("\nprocesses: none\n"), "{status}");
    let web = &fixture.status_json(&components)["components"]["web"];
    assert_eq!((&web["ready"], &web["ready_error"]), (&json!(false), &json!("the server exited")));
}

/// The components of the tests of what the hooks receive: `tweak` only
/// configures, and `web` has every hook that takes a context.
fn configured(fixture: &Fixture) -> [Description; 2] {
    [
        Description::named("tweak").hook("configure", fixture.configure("tweak")),
        fixture
            .fake("web")
            .hook("status", fixture.running("web"))
            .hook("logs", fixture.recorder("logs web")),
    ]
}

#[test]
fn status_and_stop_run_no_configure_hook_and_give_the_hooks_the_settings_that_the_last_up_saved() {
    let fixture = Fixture::new();
    let components = configured(&fixture);
    fixture.run(&components, &["up"]);
    fixture.calls();

    fixture.run(&components, &["status"]);

    assert_eq!(fixture.calls(), ["status web"]);
    let mut saved = fixture.bare_settings();
    saved["options"] = json!({ "with": [], "without": [] });
    saved["configured_by"] = json!("tweak");
    let context = fixture.argument("status web");
    for (field, value) in saved.as_object().unwrap() {
        assert_eq!(&context["settings"][field], value, "the field {field}");
    }
    assert_eq!(context["state"], json!({ "started": "web" }));

    fixture.run(&components, &["stop"]);

    assert_eq!(fixture.calls(), ["stop web", "kill every process"]);
    let context = fixture.argument("stop web");
    assert_eq!(context["settings"]["configured_by"], "tweak");
    assert_eq!(context["down"], false);
}

#[test]
fn down_tells_every_stop_hook_that_it_removes_the_instance_then_kills_the_rest_and_deletes_the_directory() {
    let fixture = Fixture::new();
    let components = [
        Description::named("tweak").hook("configure", fixture.configure("tweak")),
        fixture.fake("database").set("ports", json!(["sql"])),
        fixture.fake("web").set("after", json!(["database"])),
        fixture.fake("mail").set("on_by_default", json!(false)),
    ];
    fixture.run(&components, &["up"]);
    assert!(fixture.instance_dir().join("ports.json").is_file());
    fixture.calls();

    let output = fixture.run(&components, &["down"]);

    assert_eq!(
        fixture.calls(),
        ["stop mail", "stop web", "stop database", "kill every process", "limit memory to None"]
    );
    for call in ["stop mail", "stop web", "stop database"] {
        let context = fixture.argument(call);
        assert_eq!(context["down"], true, "{call}");
        assert_eq!(context["settings"]["configured_by"], "tweak", "{call}");
    }
    assert_eq!(fixture.argument("stop web")["state"], json!({ "started": "web" }));
    assert!(!fixture.instance_dir().exists(), "down left the instance directory");
    assert_eq!(
        output,
        format!("removed {}: deleted {}\n", fixture.identity(), fixture.instance_dir().display())
    );
}

#[test]
fn down_keeps_the_directory_when_a_stop_hook_fails_and_still_calls_the_rest_and_kills() {
    let fixture = Fixture::new();
    let components = [
        fixture.fake("database"),
        Description::named("web")
            .hook("start", |_, _| Ok(Data::Null))
            .hook("stop", |_, _| Err(Error::new("the container would not go"))),
    ];
    fixture.run(&components, &["up"]);
    fixture.calls();

    let error = fixture.error(&components, &["down"]);

    assert_eq!(error, "the container would not go");
    assert_eq!(fixture.calls(), ["stop database", "kill every process"]);
    assert!(fixture.instance_dir().join("settings.json").is_file());
}

#[test]
fn down_goes_on_with_the_components_that_loaded_when_a_file_is_broken_and_then_reports_the_file() {
    let fixture = Fixture::new();
    let components = [fixture.fake("web")];
    fixture.run(&components, &["up"]);
    fixture.write_config("components = [\n");
    fixture.calls();

    let error = fixture.error(&components, &["down"]);

    assert!(error.contains("config.toml"), "{error}");
    assert_eq!(fixture.calls(), ["stop web", "kill every process", "limit memory to None"]);
    assert!(!fixture.instance_dir().exists());
}

/// A component that is one real process, which writes its process id to the
/// file `NAME.pid` in the worktree and then sleeps. Its stop and status hooks
/// record their calls, and its stop hook stops nothing, so that only the
/// engine's own kill ends the process.
fn sleeper(fixture: &Fixture, name: &str) -> Description {
    let script = format!("echo $$ > {name}.pid; exec sleep 30");
    Description::process(name, common::sh(&script))
        .hook("stop", fixture.recorder(&format!("stop {name}")))
        .hook("status", fixture.running(name))
}

#[test]
fn with_the_instance_directory_deleted_stop_and_down_still_stop_every_process_and_hooks_get_a_bare_context() {
    for command in ["stop", "down"] {
        let fixture = Fixture::new();
        let components = [
            Description::named("tweak").hook("configure", fixture.configure("tweak")),
            sleeper(&fixture, "web"),
            sleeper(&fixture, "worker"),
        ];
        fixture.run_real(&components, &["up"]);
        let pids = ["web", "worker"].map(|name| common::pid_from_file(&fixture.root().join(format!("{name}.pid"))));
        std::fs::remove_dir_all(fixture.instance_dir()).unwrap();
        fixture.calls();

        let status: Data =
            serde_json::from_str(&fixture.run_real(&components, &["status", "--json"])).unwrap();

        let listed: Vec<u64> =
            status["processes"].as_array().unwrap().iter().map(|p| p["pid"].as_u64().unwrap()).collect();
        for pid in pids {
            assert!(listed.contains(&u64::from(pid)), "{status}");
        }
        assert_eq!(fixture.calls(), ["status web", "status worker"]);
        assert_eq!(
            fixture.argument("status web"),
            json!({ "settings": fixture.bare_settings(), "state": null })
        );

        fixture.run_real(&components, &[command]);

        assert_eq!(fixture.calls(), ["stop worker", "stop web"], "{command}");
        assert_eq!(
            fixture.argument("stop web"),
            json!({ "settings": fixture.bare_settings(), "state": null, "down": command == "down" }),
            "{command}"
        );
        for pid in pids {
            assert!(!common::alive(pid), "{command} left the process {pid}");
        }
    }
}

#[test]
fn down_finds_the_processes_of_the_instance_after_the_instance_directory_changes() {
    let fixture = Fixture::new();
    fixture.write_config("instance_dir = \"first\"\n");
    let components = [sleeper(&fixture, "web")];
    fixture.run_real(&components, &["up"]);
    let pid = common::pid_from_file(&fixture.root().join("web.pid"));
    assert!(fixture.root().join("first/settings.json").is_file());

    fixture.write_config("instance_dir = \"second\"\n");
    let output = fixture.run_real(&components, &["down"]);

    assert!(!common::alive(pid), "down left the process {pid}");
    assert_eq!(
        output,
        format!("removed {}: deleted {}\n", fixture.identity(), fixture.root().join("second").display())
    );
    assert_eq!(fixture.argument("stop web")["settings"]["instance_dir"], json!(fixture.root().join("second")));
}

/// The numbers from `first` to `last`, one on each line.
fn lines(first: u32, last: u32) -> String {
    (first..=last).map(|number| format!("{number}\n")).collect()
}

/// Starts the one component `web`, a real process that runs `script` in a
/// shell, and waits until the process has exited.
fn run_to_the_end(fixture: &Fixture, script: &str) -> [Description; 1] {
    let components = [Description::process("web", common::sh(script))];
    fixture.run_real(&components, &["up"]);
    common::wait_for("the component to exit", || {
        BestEffort.members(&fixture.identity()).unwrap().is_empty()
    });
    components
}

#[test]
fn logs_prints_the_last_200_lines_of_the_components_log_or_as_many_as_tail_says() {
    let fixture = Fixture::new();
    let components = run_to_the_end(&fixture, "seq 1 250");

    assert_eq!(fixture.run_real(&components, &["logs", "web"]), lines(51, 250));
    assert_eq!(fixture.run_real(&components, &["logs", "web", "--tail", "3"]), lines(248, 250));
    assert_eq!(fixture.run_real(&components, &["logs", "--tail=300", "web"]), lines(1, 250));
    assert_eq!(fixture.run_real(&components, &["logs", "web", "--tail", "0"]), "");
}

#[test]
fn logs_follow_prints_what_the_log_gains_and_ends_when_the_component_has_no_process() {
    let fixture = Fixture::new();
    let script = "echo one; while [ ! -e go ]; do sleep 0.05; done; echo two";
    let components = [Description::process("web", common::sh(script))];
    fixture.run_real(&components, &["up"]);
    let log = fixture.instance_dir().join("logs/web.log");
    common::wait_for("the first line", || std::fs::read_to_string(&log).is_ok_and(|text| text == "one\n"));
    assert_eq!(fixture.run_real(&components, &["logs", "web"]), "one\n");

    let go = fixture.root().join("go");
    let output = std::thread::scope(|scope| {
        scope.spawn(|| {
            std::thread::sleep(Duration::from_millis(300));
            std::fs::write(&go, "").unwrap();
        });
        fixture.run_real(&components, &["logs", "web", "--follow", "--tail", "1"])
    });

    assert_eq!(output, "one\ntwo\n");
    assert_eq!(BestEffort.members(&fixture.identity()).unwrap(), Vec::new());
    // A component that has stopped has nothing to follow.
    assert_eq!(fixture.run_real(&components, &["logs", "web", "--follow"]), "one\ntwo\n");
}

#[test]
fn a_logs_hook_replaces_the_log_file_and_gets_the_log_options_in_its_context() {
    let fixture = Fixture::new();
    let record = fixture.recorder("logs web");
    let components = [
        Description::named("tweak").hook("configure", fixture.configure("tweak")),
        fixture.fake("web").hook("logs", move |helpers, context| {
            record(helpers, context)?;
            helpers.print("from the container\n")?;
            helpers.print("no line end")?;
            Ok(Data::Null)
        }),
    ];
    fixture.run(&components, &["up"]);
    std::fs::create_dir_all(fixture.instance_dir().join("logs")).unwrap();
    std::fs::write(fixture.instance_dir().join("logs/web.log"), "from the file\n").unwrap();
    fixture.calls();

    let output = fixture.run(&components, &["logs", "web"]);

    assert_eq!(output, "from the container\nno line end");
    assert_eq!(fixture.calls(), ["logs web"]);
    let context = fixture.argument("logs web");
    assert_eq!(context["logs"], json!({ "tail": 200, "follow": false }));
    assert_eq!(context["state"], json!({ "started": "web" }));
    assert_eq!(context["settings"]["configured_by"], "tweak");
    assert_eq!(context["settings"]["identity"], json!(fixture.identity()));

    fixture.run(&components, &["logs", "web", "--follow", "--tail", "7"]);
    assert_eq!(fixture.argument("logs web")["logs"], json!({ "tail": 7, "follow": true }));

    let web = &fixture.status_json(&components)["components"]["web"];
    assert_eq!(web["log"], Data::Null);
    assert!(fixture.run(&components, &["status"]).contains("\n  log: berth logs web\n"));
}

#[test]
fn only_a_logs_hook_can_print() {
    let fixture = Fixture::new();
    let components = [Description::named("web").hook("status", |helpers, _| {
        helpers.print("text")?;
        Ok(json!({ "state": "running" }))
    })];

    assert_eq!(
        fixture.error(&components, &["status"]),
        "only a logs hook can print: no other hook has output"
    );
}

#[test]
fn a_logs_hook_of_a_lua_component_prints_with_the_print_helper() {
    let fixture = Fixture::new();
    fixture.write_config("components = [\"queue.lua\"]\n");
    std::fs::write(
        fixture.config_home.path().join("berth/queue.lua"),
        "return {\n\
           name = 'queue',\n\
           start = function() end,\n\
           logs = function(context)\n\
             berth.print('the last ' .. context.logs.tail .. ' lines of ' .. context.settings.identity .. '\\n')\n\
             if context.logs.follow then berth.print('following\\n') end\n\
           end,\n\
         }\n",
    )
    .unwrap();

    let output = fixture.run(&[], &["logs", "queue", "--tail", "5", "--follow"]);

    assert_eq!(output, format!("the last 5 lines of {}\nfollowing\n", fixture.identity()));
}

#[test]
fn logs_names_what_is_wrong_with_its_arguments_or_the_component() {
    let fixture = Fixture::new();
    let components =
        [Description::named("tweak").hook("configure", fixture.configure("tweak")), fixture.fake("web")];

    let log = fixture.instance_dir().join("logs/web.log");
    for (args, error) in [
        (vec!["logs"], "logs: name the component whose log to print (see berth --help)".to_string()),
        (
            vec!["logs", "wbe"],
            "logs wbe: no component has that name (the components are: tweak, web)".to_string(),
        ),
        (
            vec!["logs", "tweak"],
            "logs tweak: the component tweak only configures, so it has no log".to_string(),
        ),
        (
            vec!["logs", "web", "--tail", "few"],
            "--tail few: the value must be a whole number of lines".to_string(),
        ),
        (
            vec!["logs", "web"],
            format!(
                "logs web: the component web has no log: {} does not exist, because the component \
                 has started no process",
                log.display()
            ),
        ),
    ] {
        assert_eq!(fixture.error(&components, &args), error, "{args:?}");
    }
    assert_eq!(fixture.calls(), Vec::<String>::new());
}

#[test]
fn status_text_says_in_one_line_that_every_component_is_off() {
    let fixture = Fixture::new();
    let components = [
        Description::named("tweak").hook("configure", fixture.configure("tweak")),
        fixture.fake("mail").set("ports", json!(["smtp"])).set("on_by_default", json!(false)),
        fixture.fake("search").set("on_by_default", json!(false)),
    ];

    let status = fixture.run(&components, &["status"]);

    assert_eq!(
        status,
        format!(
            "instance {}\ndirectory {}\nlayers: none\nevery component is off\nprocesses: none\n",
            fixture.identity(),
            fixture.instance_dir().display()
        )
    );
    let json = fixture.status_json(&components);
    assert_eq!(json["components"]["mail"]["on"], false);
    assert_eq!(json["components"]["search"]["on"], false);
}

#[test]
fn status_text_lists_a_component_that_is_off_only_while_it_still_runs() {
    let mut fixture = Fixture::new();
    let components = [
        fixture.fake("web"),
        fixture.fake("mail").set("on_by_default", json!(false)),
        fixture.fake("queue"),
        fixture.fake("search").hook("on", |_, options| Ok(json!(options["with"] == json!([])))),
    ];

    // Before the first up, a component is on when an up without options would turn it on.
    let on = |status: &Data, name: &str| status["components"][name]["on"].clone();
    let status = fixture.status_json(&components);
    assert_eq!(
        ["web", "mail", "queue", "search"].map(|name| on(&status, name)),
        [json!(true), json!(false), json!(true), json!(true)]
    );

    fixture.run(&components, &["up", "--with", "mail", "--without", "queue"]);
    fixture.members = vec![member(4242, "queue")];

    let status = fixture.status_json(&components);
    assert_eq!(
        ["web", "mail", "queue", "search"].map(|name| on(&status, name)),
        [json!(true), json!(true), json!(false), json!(false)]
    );
    assert_eq!(status["components"]["web"]["state"], "stopped");
    let text = fixture.run(&components, &["status"]);
    let headers: Vec<&str> = text.lines().skip(3).filter(|line| !line.starts_with(' ')).collect();
    assert_eq!(
        headers,
        [
            "web: stopped",
            "mail: stopped",
            "queue: running, ready (off: the next up stops it)",
            "processes:"
        ]
    );
    assert!(!text.contains("search"), "{text}");
}

#[test]
fn down_removes_the_block_of_the_mise_component_and_leaves_the_file_as_it_was() {
    for before in [Some("[tools]\nnode = \"22\"\n"), None] {
        let fixture = Fixture::new();
        let file = fixture.root().join("mise.local.toml");
        if let Some(before) = before {
            std::fs::write(&file, before).unwrap();
        }
        let components = [
            berth::mise::component(),
            Description::named("app").hook("configure", |_, settings| {
                let mut settings = settings.clone();
                settings["env"] = json!({ "APP_PORT": "3000" });
                Ok(settings)
            }),
        ];
        fixture.run(&components, &["up", "--with", "mise"]);
        let with_block = std::fs::read_to_string(&file).unwrap();
        assert!(with_block.contains("APP_PORT") && with_block.contains("berth"), "{with_block}");

        fixture.run(&components, &["down"]);

        assert_eq!(std::fs::read_to_string(&file).ok().as_deref(), before);
        assert!(!fixture.instance_dir().exists());
    }
}
