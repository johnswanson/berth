//! Ports through the engine's entry point: assignment, the saved numbers,
//! the free check, the lookup, the ports in use, and the unused mark. The
//! components are fakes, and an injected function says which ports are free,
//! so no test here listens on a port or starts a process.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::time::Duration;

use berth::containment::{Containment, Member, MemoryCoverage, Start};
use berth::{Clock, Data, Description, Error, Helpers, Invocation};
use serde_json::json;

/// A containment with no processes.
struct NoProcesses;

impl Containment for NoProcesses {
    fn start(&self, start: &Start) -> Result<u32, Error> {
        panic!("a fake component started the process {:?}", start.command)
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

/// A clock that no test here lets a wait reach.
struct NoWaits;

impl Clock for NoWaits {
    fn now(&self) -> Duration {
        Duration::ZERO
    }
    fn sleep(&self, _duration: Duration) {
        panic!("a test of ports waited")
    }
}

/// What each lookup returned, with the name that the test gave the read.
type Reads = Rc<RefCell<Vec<(String, Option<u16>)>>>;

type HookFn = Box<dyn Fn(&Helpers, &Data) -> Result<Data, Error>>;

/// A temporary worktree, a temporary configuration home, the ports that are
/// free, and a record of what the fake components did and read.
struct Fixture {
    worktree: tempfile::TempDir,
    config_home: tempfile::TempDir,
    /// The only ports that are free, or `None` when every port is free.
    only_free: RefCell<Option<BTreeSet<u16>>>,
    /// Ports that something listens on.
    taken: RefCell<BTreeSet<u16>>,
    /// The names of the fake components that are running.
    running: Rc<RefCell<BTreeSet<String>>>,
    /// The starts of the fake components, as `start NAME`.
    calls: Rc<RefCell<Vec<String>>>,
    reads: Reads,
}

impl Fixture {
    fn new() -> Fixture {
        Fixture {
            worktree: tempfile::tempdir().unwrap(),
            config_home: tempfile::tempdir().unwrap(),
            only_free: RefCell::default(),
            taken: RefCell::default(),
            running: Rc::default(),
            calls: Rc::default(),
            reads: Rc::default(),
        }
    }

    /// From now on, `ports` are the only free ports.
    fn only_free(&self, ports: &[u16]) {
        *self.only_free.borrow_mut() = Some(ports.iter().copied().collect());
    }

    /// From now on, something listens on `port`.
    fn take(&self, port: u16) {
        self.taken.borrow_mut().insert(port);
    }

    /// A component with the ports `ports`. Its start hook records
    /// `start NAME`, and the component is then running until its stop hook
    /// is called.
    fn fake(&self, name: &str, ports: &[&str]) -> Description {
        let (calls, running, name_at_start) = (self.calls.clone(), self.running.clone(), name.to_string());
        let (running_at_status, name_at_status) = (self.running.clone(), name.to_string());
        let (running_at_stop, name_at_stop) = (self.running.clone(), name.to_string());
        Description::named(name)
            .set("ports", json!(ports))
            .hook("start", move |_, _| {
                calls.borrow_mut().push(format!("start {name_at_start}"));
                running.borrow_mut().insert(name_at_start.clone());
                Ok(Data::Null)
            })
            .hook("status", move |_, _| {
                let running = running_at_status.borrow().contains(&name_at_status);
                Ok(json!({ "state": if running { "running" } else { "stopped" } }))
            })
            .hook("stop", move |_, _| {
                running_at_stop.borrow_mut().remove(&name_at_stop);
                Ok(Data::Null)
            })
    }

    /// A hook that looks up the port `label` of `component`, records the
    /// answer under the name `read`, and returns its argument.
    fn read(&self, read: &str, component: &str, label: &str) -> HookFn {
        let reads = self.reads.clone();
        let (read, component, label) = (read.to_string(), component.to_string(), label.to_string());
        Box::new(move |helpers, argument| {
            let port = helpers.port(&component, &label)?;
            reads.borrow_mut().push((read.clone(), port));
            Ok(argument.clone())
        })
    }

    /// The answers of the lookups since the last call of this function, by
    /// the name of the read. A read that happened twice has its last answer.
    fn reads(&self) -> BTreeMap<String, Option<u16>> {
        self.reads.take().into_iter().collect()
    }

    /// The starts of the fake components since the last call of this
    /// function.
    fn starts(&self) -> Vec<String> {
        self.calls.take()
    }

    fn write_user_file(&self, name: &str, content: &str) {
        let dir = self.config_home.path().join("berth");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(name), content).unwrap();
    }

    /// A path in the worktree, as text for a Lua string.
    fn trace_path(&self) -> String {
        self.worktree.path().join("trace").to_str().unwrap().to_string()
    }

    /// The lines that Lua hooks wrote to the trace.
    fn trace(&self) -> Vec<String> {
        let text = std::fs::read_to_string(self.trace_path()).unwrap_or_default();
        text.lines().map(str::to_string).collect()
    }

    /// The saved ports of the instance, as the file holds them.
    fn saved_ports(&self) -> Data {
        let file = self.worktree.path().join(".berth/ports.json");
        serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap()
    }

    /// Runs berth in the worktree, and returns what it printed.
    fn run(&self, components: &[Description], args: &[&str]) -> Result<String, Error> {
        let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        let env = BTreeMap::from([(
            "XDG_CONFIG_HOME".to_string(),
            self.config_home.path().to_str().unwrap().to_string(),
        )]);
        let is_free = |port: u16| {
            let free = self.only_free.borrow();
            !self.taken.borrow().contains(&port) && free.as_ref().is_none_or(|free| free.contains(&port))
        };
        let mut out = Vec::new();
        berth::run(Invocation {
            args: &args,
            root: Some(self.worktree.path()),
            components,
            env: &env,
            containment: &NoProcesses,
            out: &mut out,
            machine: berth::Machine {
                clock: Some(&NoWaits),
                port_is_free: Some(&is_free),
                ..Default::default()
            },
        })?;
        Ok(String::from_utf8(out).unwrap())
    }

    /// The message of the error that the command fails with.
    fn error(&self, components: &[Description], args: &[&str]) -> String {
        self.run(components, args).expect_err("the command succeeded").to_string()
    }
}

#[test]
fn every_hook_of_every_component_reads_one_number_for_a_port() {
    let fixture = Fixture::new();
    let components = [
        fixture
            .fake("backend", &["web"])
            .hook("configure", fixture.read("backend configure", "backend", "web"))
            .hook("ready", {
                let read = fixture.read("backend ready", "backend", "web");
                move |helpers, context| read(helpers, context).map(|_| json!(true))
            }),
        Description::named("proxy")
            .set("after", json!(["backend"]))
            .hook("configure", fixture.read("proxy configure", "backend", "web"))
            .hook("start", fixture.read("proxy start", "backend", "web"))
            .hook("stop", fixture.read("proxy stop", "backend", "web")),
    ];

    fixture.run(&components, &["up", "--wait"]).unwrap();
    let during_up = fixture.reads();
    fixture.run(&components, &["stop"]).unwrap();
    let during_stop = fixture.reads();

    let port = during_up["backend configure"].expect("the port has a number before configure");
    assert!((10000..=32767).contains(&port), "the port is {port}");
    for read in ["backend ready", "proxy configure", "proxy start"] {
        assert_eq!(during_up[read], Some(port), "{read}");
    }
    assert_eq!(during_stop["proxy stop"], Some(port));
}

#[test]
fn each_declared_port_gets_a_free_number_of_its_own() {
    let fixture = Fixture::new();
    fixture.only_free(&[20000, 20001, 20002]);
    let components = [
        fixture.fake("backend", &["web", "repl"]),
        fixture.fake("frontend", &["dev"]),
        Description::named("probe")
            .hook("configure", fixture.read("web", "backend", "web"))
            .hook("start", fixture.read("repl", "backend", "repl"))
            .hook("stop", fixture.read("dev", "frontend", "dev")),
    ];

    fixture.run(&components, &["up"]).unwrap();
    fixture.run(&components, &["stop"]).unwrap();

    let numbers: BTreeSet<u16> = fixture.reads().into_values().flatten().collect();
    assert_eq!(numbers, BTreeSet::from([20000, 20001, 20002]));
}

#[test]
fn up_fails_when_no_port_is_free_for_a_new_port() {
    let fixture = Fixture::new();
    fixture.only_free(&[]);
    let components = [fixture.fake("backend", &["web"])];

    let error = fixture.error(&components, &["up"]);

    assert_eq!(error, "component backend: no port from 10000 to 32767 is free for the port \"web\"");
    assert_eq!(fixture.starts(), [] as [&str; 0]);
}

#[test]
fn the_saved_ports_record_the_number_and_that_it_was_assigned() {
    let fixture = Fixture::new();
    fixture.only_free(&[20000]);
    let components = [fixture.fake("backend", &["web"])];

    fixture.run(&components, &["up"]).unwrap();

    let saved = fixture.saved_ports();
    assert_eq!(saved["backend"]["web"]["port"], 20000);
    assert_eq!(saved["backend"]["web"]["source"], "assigned");
}

#[test]
fn a_running_component_keeps_its_port_and_the_port_is_not_checked() {
    let fixture = Fixture::new();
    fixture.only_free(&[20000]);
    let components = [fixture
        .fake("backend", &["web"])
        .hook("configure", fixture.read("web", "backend", "web"))];
    fixture.run(&components, &["up"]).unwrap();
    assert_eq!(fixture.starts(), ["start backend"]);

    // The backend now listens on its port, and another port is free.
    fixture.only_free(&[30000]);
    let output = fixture.run(&components, &["up"]).unwrap();

    assert_eq!(output, "backend: unchanged\n");
    assert_eq!(fixture.reads()["web"], Some(20000));
    assert_eq!(fixture.starts(), [] as [&str; 0]);
}

#[test]
fn a_component_that_up_restarts_keeps_its_port_and_the_port_is_not_checked() {
    let fixture = Fixture::new();
    fixture.only_free(&[20000]);
    let components = [fixture
        .fake("backend", &["web"])
        .set("options", json!([{ "name": "edition" }]))
        .hook("configure", fixture.read("web", "backend", "web"))];
    fixture.run(&components, &["up"]).unwrap();
    fixture.starts();

    // The backend still listens on its port when up plans the restart.
    fixture.take(20000);
    let output = fixture.run(&components, &["up", "--edition", "ee"]).unwrap();

    assert_eq!(output, "backend: restarted\n");
    assert_eq!(fixture.reads()["web"], Some(20000));
    assert_eq!(fixture.starts(), ["start backend"]);
}

#[test]
fn restart_gives_the_hooks_the_ports_of_the_instance() {
    let fixture = Fixture::new();
    fixture.only_free(&[20000]);
    let components = [fixture
        .fake("backend", &["web"])
        .hook("configure", fixture.read("web", "backend", "web"))];
    fixture.run(&components, &["up"]).unwrap();
    fixture.reads();

    fixture.only_free(&[30000]);
    fixture.run(&components, &["restart", "backend"]).unwrap();

    assert_eq!(fixture.reads()["web"], Some(20000));
}

#[test]
fn during_restart_a_bad_lookup_fails_and_lists_the_labels() {
    let fixture = Fixture::new();
    let backend = || fixture.fake("backend", &["web"]);
    fixture.run(&[backend()], &["up"]).unwrap();
    fixture.starts();
    let components =
        [backend().hook("configure", fixture.read("typo", "backend", "wbe"))];

    let error = fixture.error(&components, &["restart", "backend"]);

    assert_eq!(
        error,
        "port lookup: the component backend declares no port \"wbe\" (its ports are: web)"
    );
    assert_eq!(fixture.starts(), [] as [&str; 0]);
}

#[test]
fn a_stopped_instance_keeps_its_ports_for_the_next_up() {
    let fixture = Fixture::new();
    fixture.only_free(&[20000]);
    let components = [fixture
        .fake("backend", &["web"])
        .hook("configure", fixture.read("web", "backend", "web"))];
    fixture.run(&components, &["up"]).unwrap();
    fixture.run(&components, &["stop"]).unwrap();

    fixture.only_free(&[20000, 30000, 30001]);
    fixture.run(&components, &["up"]).unwrap();

    assert_eq!(fixture.reads()["web"], Some(20000));
}

#[test]
fn up_lists_every_taken_port_in_one_message_before_it_starts_anything() {
    let fixture = Fixture::new();
    let components = [
        fixture.fake("db", &[]),
        fixture.fake("backend", &["web"]).hook("configure", fixture.read("web", "backend", "web")),
        fixture.fake("frontend", &["dev"]).hook("configure", fixture.read("dev", "frontend", "dev")),
    ];
    fixture.run(&components, &["up"]).unwrap();
    fixture.run(&components, &["stop"]).unwrap();
    let reads = fixture.reads();
    let (web, dev) = (reads["web"].unwrap(), reads["dev"].unwrap());
    fixture.starts();

    fixture.take(web);
    fixture.take(dev);
    let error = fixture.error(&components, &["up"]);

    assert_eq!(
        error,
        format!(
            "cannot start: something already listens on a port that the instance needs:\n  \
             port {web} (backend web)\n  port {dev} (frontend dev)\nThe instance keeps its port \
             numbers: stop what listens there, then run up again"
        )
    );
    assert_eq!(fixture.starts(), [] as [&str; 0]);
    // The ports are the same ones on the next up: the instance did not move.
    let reads = fixture.reads();
    assert_eq!((reads["web"], reads["dev"]), (Some(web), Some(dev)));
}

#[test]
fn up_checks_the_ports_of_the_components_that_start_and_of_no_running_one() {
    let fixture = Fixture::new();
    let components = [
        fixture.fake("backend", &["web"]).hook("configure", fixture.read("web", "backend", "web")),
        fixture.fake("frontend", &["dev"]).hook("configure", fixture.read("dev", "frontend", "dev")),
    ];
    fixture.run(&components, &["up"]).unwrap();
    let reads = fixture.reads();
    let (web, dev) = (reads["web"].unwrap(), reads["dev"].unwrap());
    // The backend keeps running and listens on its port. The frontend died,
    // and something else took its port.
    fixture.running.borrow_mut().remove("frontend");
    fixture.take(web);
    fixture.take(dev);

    let error = fixture.error(&components, &["up"]);

    assert!(error.contains(&format!("port {dev} (frontend dev)")), "{error}");
    assert!(!error.contains("backend"), "{error}");
}

#[test]
fn a_lookup_for_a_component_that_is_off_returns_the_saved_port_or_nothing() {
    let fixture = Fixture::new();
    fixture.only_free(&[20000]);
    let components = [
        fixture.fake("db", &["sql"]),
        fixture.fake("cache", &["tcp"]).set("on_by_default", json!(false)),
        Description::named("probe")
            .hook("configure", fixture.read("db", "db", "sql"))
            .hook("start", fixture.read("cache", "cache", "tcp")),
    ];
    fixture.run(&components, &["up"]).unwrap();
    assert_eq!(fixture.reads(), BTreeMap::from([("db".to_string(), Some(20000)), ("cache".to_string(), None)]));
    fixture.run(&components, &["stop"]).unwrap();

    fixture.run(&components, &["up", "--without", "db"]).unwrap();

    assert_eq!(fixture.reads(), BTreeMap::from([("db".to_string(), Some(20000)), ("cache".to_string(), None)]));
}

#[test]
fn during_up_a_lookup_of_an_unknown_component_fails_and_lists_the_components() {
    let fixture = Fixture::new();
    let components = [
        fixture.fake("backend", &["web"]),
        fixture.fake("proxy", &[]).hook("configure", fixture.read("typo", "backnd", "web")),
    ];

    let error = fixture.error(&components, &["up"]);

    assert_eq!(
        error,
        "port lookup: no component has the name \"backnd\" (the components are: backend, proxy)"
    );
    assert_eq!(fixture.starts(), [] as [&str; 0]);
}

#[test]
fn during_up_a_lookup_of_an_undeclared_label_fails_and_lists_the_labels() {
    let fixture = Fixture::new();
    let components = [
        fixture.fake("backend", &["web", "repl"]),
        fixture.fake("proxy", &[]).hook("ready", fixture.read("typo", "backend", "wbe")),
    ];

    let error = fixture.error(&components, &["up", "--wait"]);

    assert_eq!(
        error,
        "port lookup: the component backend declares no port \"wbe\" (its ports are: web, repl)"
    );
}

#[test]
fn outside_up_a_bad_lookup_returns_nothing() {
    let fixture = Fixture::new();
    let components = [
        fixture.fake("backend", &["web"]),
        Description::named("proxy")
            .hook("status", {
                let read = fixture.read("unknown component", "backnd", "web");
                move |helpers, context| read(helpers, context).map(|_| json!({ "state": "stopped" }))
            })
            .hook("stop", fixture.read("undeclared label", "backend", "wbe")),
    ];

    fixture.run(&components, &["status"]).unwrap();
    fixture.run(&components, &["stop"]).unwrap();

    assert_eq!(
        fixture.reads(),
        BTreeMap::from([
            ("unknown component".to_string(), None),
            ("undeclared label".to_string(), None)
        ])
    );
}

/// A configure hook that records which ports `component` uses, as
/// `NAME: LABEL=PORT LABEL=PORT`.
fn in_use(seen: &Rc<RefCell<Vec<String>>>, component: &str) -> HookFn {
    let (seen, component) = (seen.clone(), component.to_string());
    Box::new(move |helpers, settings| {
        let ports = helpers.ports_in_use(&component)?;
        let ports: Vec<String> = ports.iter().map(|(label, port)| format!("{label}={port}")).collect();
        seen.borrow_mut().push(format!("{component}: {}", ports.join(" ")));
        Ok(settings.clone())
    })
}

#[test]
fn a_component_can_ask_which_ports_a_component_uses_in_this_run() {
    let fixture = Fixture::new();
    fixture.only_free(&[20000]);
    let seen = Rc::new(RefCell::new(Vec::new()));
    let components = [
        fixture.fake("backend", &["web"]),
        Description::named("proxy").hook("configure", in_use(&seen, "backend")),
    ];

    fixture.run(&components, &["up"]).unwrap();
    fixture.run(&components, &["stop"]).unwrap();
    fixture.run(&components, &["up", "--without", "backend"]).unwrap();

    assert_eq!(*seen.borrow(), ["backend: web=20000", "backend: "]);
}

/// A configure hook that marks the port `label` of `component` unused.
fn mark(component: &str, label: &str) -> HookFn {
    let (component, label) = (component.to_string(), label.to_string());
    Box::new(move |helpers, settings| Ok(helpers.mark_port_unused(settings, &component, &label)))
}

#[test]
fn the_free_check_skips_a_port_that_its_component_marked_unused() {
    let fixture = Fixture::new();
    fixture.only_free(&[20000, 20001]);
    let seen = Rc::new(RefCell::new(Vec::new()));
    let frontend = || fixture.fake("frontend", &["dev", "hmr"]);
    let probe = || {
        Description::named("probe")
            .set("after", json!(["frontend"]))
            .hook("configure", in_use(&seen, "frontend"))
            .hook("start", fixture.read("dev", "frontend", "dev"))
            .hook("stop", fixture.read("dev at stop", "frontend", "dev"))
    };
    let plain = [frontend(), probe()];
    let marking = [frontend().hook("configure", mark("frontend", "dev")), probe()];
    fixture.run(&plain, &["up"]).unwrap();
    fixture.run(&plain, &["stop"]).unwrap();
    let dev = fixture.reads()["dev"].unwrap();
    fixture.take(dev);
    seen.borrow_mut().clear();

    // Without the mark, the taken port stops the run.
    let error = fixture.error(&plain, &["up"]);
    assert!(error.contains(&format!("port {dev} (frontend dev)")), "{error}");
    seen.borrow_mut().clear();

    fixture.run(&marking, &["up"]).unwrap();

    let hmr = if dev == 20000 { 20001 } else { 20000 };
    assert_eq!(*seen.borrow(), [format!("frontend: hmr={hmr}")]);
    // The port keeps its number while it is unused, in this run and after it.
    assert_eq!(fixture.reads()["dev"], Some(dev));
    fixture.run(&marking, &["stop"]).unwrap();
    assert_eq!(fixture.reads()["dev at stop"], Some(dev));
    assert_eq!(fixture.saved_ports()["frontend"]["dev"]["port"], dev);
}

#[test]
fn a_component_cannot_mark_a_port_of_another_component_unused() {
    let fixture = Fixture::new();
    let components = [
        fixture.fake("frontend", &["dev"]),
        fixture.fake("proxy", &[]).hook("configure", mark("frontend", "dev")),
    ];

    let error = fixture.error(&components, &["up"]);

    assert_eq!(
        error,
        "component proxy: the configure hook marked the port \"dev\" of the component frontend \
         as unused, and a component can mark only its own ports"
    );
    assert_eq!(fixture.starts(), [] as [&str; 0]);
}

#[test]
fn a_configure_hook_that_writes_a_port_number_to_the_settings_changes_no_port() {
    let fixture = Fixture::new();
    fixture.only_free(&[20000]);
    let components = [
        fixture.fake("backend", &["web"]).hook("configure", |_, settings| {
            let mut settings = settings.clone();
            settings["ports"] = json!({ "backend": { "web": 80 } });
            settings["backend"] = json!({ "web": 80 });
            Ok(settings)
        }),
        Description::named("probe")
            .set("after", json!(["backend"]))
            .hook("configure", fixture.read("at configure", "backend", "web"))
            .hook("start", fixture.read("at start", "backend", "web")),
    ];

    fixture.run(&components, &["up"]).unwrap();

    let reads = fixture.reads();
    assert_eq!((reads["at configure"], reads["at start"]), (Some(20000), Some(20000)));
    assert_eq!(fixture.saved_ports()["backend"]["web"]["port"], 20000);
}

#[test]
fn a_component_that_declares_a_label_twice_fails_its_check() {
    let fixture = Fixture::new();
    let components = [Description::named("backend").set("ports", json!(["web", "repl", "web"]))];

    let error = fixture.error(&components, &["up"]);

    assert_eq!(error, "component backend: the field \"ports\" has the label \"web\" twice");
}

#[test]
fn a_lua_component_declares_ports_and_reads_marks_and_asks_through_the_helpers() {
    let fixture = Fixture::new();
    fixture.only_free(&[20000, 20001, 20002]);
    fixture.write_user_file("config.toml", "components = [\"frontend.lua\"]\n");
    fixture.write_user_file(
        "frontend.lua",
        &format!(
            r#"
            local function trace(line)
              local file = assert(io.open({:?}, 'a'))
              file:write(line, '\n')
              file:close()
            end
            return {{
              name = "frontend",
              ports = {{ "dev", "hmr" }},
              configure = function(settings)
                trace("configure dev " .. berth.port("frontend", "dev"))
                trace("configure backend " .. berth.ports_in_use("backend").web)
                trace("configure absent " .. tostring(berth.port("cache", "tcp")))
                settings = berth.mark_port_unused(settings, "frontend", "hmr")
                return settings
              end,
              start = function(context)
                trace("start dev " .. berth.port("frontend", "dev"))
                local labels = {{}}
                for label in pairs(berth.ports_in_use("frontend")) do
                  labels[#labels + 1] = label
                end
                trace("start in use " .. table.concat(labels, ","))
                trace("start cache " .. tostring(next(berth.ports_in_use("cache"))))
              end,
            }}
            "#,
            fixture.trace_path()
        ),
    );
    let components = [
        fixture
            .fake("backend", &["web"])
            .set("before", json!(["frontend"]))
            .hook("configure", fixture.read("web", "backend", "web")),
        fixture.fake("cache", &["tcp"]).set("on_by_default", json!(false)),
        Description::named("probe").hook("configure", fixture.read("dev", "frontend", "dev")),
    ];

    fixture.run(&components, &["up"]).unwrap();

    let reads = fixture.reads();
    let (web, dev) = (reads["web"].unwrap(), reads["dev"].unwrap());
    assert_eq!(
        fixture.trace(),
        [
            format!("configure dev {dev}"),
            format!("configure backend {web}"),
            "configure absent nil".to_string(),
            format!("start dev {dev}"),
            "start in use dev".to_string(),
            "start cache nil".to_string(),
        ]
    );
}

#[test]
fn a_bad_lookup_from_lua_during_up_fails_with_the_valid_labels() {
    let fixture = Fixture::new();
    fixture.write_user_file("config.toml", "components = [\"proxy.lua\"]\n");
    fixture.write_user_file(
        "proxy.lua",
        r#"return {
          name = "proxy",
          configure = function(settings)
            berth.port("backend", "wbe")
            return settings
          end,
        }"#,
    );
    let components = [fixture.fake("backend", &["web"])];

    let error = fixture.error(&components, &["up"]);

    assert_eq!(error, "port lookup: the component backend declares no port \"wbe\" (its ports are: web)");
}
