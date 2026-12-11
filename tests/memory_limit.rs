//! `--memory-limit`, through the engine's entry point, with a fake
//! containment that records the limits it is given. No test here starts a
//! process.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use berth::containment::{Containment, Kind, Member, MemoryCoverage, Start};
use berth::{Data, Description, Error, Invocation};
use serde_json::json;

/// A containment with no processes, of the kind `kind`, which records each
/// limit that it is given.
struct Limits {
    kind: Kind,
    given: RefCell<Vec<Option<u64>>>,
    /// What the containment warns of.
    warning: RefCell<Option<String>>,
}

impl Containment for Limits {
    fn start(&self, start: &Start) -> Result<u32, Error> {
        panic!("a fake component started the process {:?}", start.command)
    }
    fn members(&self, _identity: &str) -> Result<Vec<Member>, Error> {
        Ok(Vec::new())
    }
    fn stop(&self, _identity: &str, _component: Option<&str>, _grace: Duration) -> Result<(), Error> {
        Ok(())
    }
    fn limit_memory(&self, _identity: &str, bytes: Option<u64>) -> Result<MemoryCoverage, Error> {
        self.given.borrow_mut().push(bytes);
        Ok(match self.kind {
            Kind::KernelEnforced => MemoryCoverage::WholeInstance,
            Kind::BestEffort => MemoryCoverage::NotEnforced,
        })
    }
    fn kind(&self) -> Kind {
        self.kind
    }
    fn warning(&self) -> Option<String> {
        self.warning.borrow().clone()
    }
}

/// A temporary worktree with a containment of one kind.
struct Fixture {
    dir: tempfile::TempDir,
    containment: Limits,
    calls: Rc<RefCell<Vec<String>>>,
    /// The settings that the latest start hook received.
    settings: Rc<RefCell<Data>>,
}

impl Fixture {
    fn new(kind: Kind) -> Fixture {
        Fixture {
            dir: tempfile::tempdir().unwrap(),
            containment: Limits { kind, given: Default::default(), warning: Default::default() },
            calls: Default::default(),
            settings: Default::default(),
        }
    }

    fn kernel_enforced() -> Fixture {
        Fixture::new(Kind::KernelEnforced)
    }

    fn best_effort() -> Fixture {
        Fixture::new(Kind::BestEffort)
    }

    fn root(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap()
    }

    /// A component whose start hook records `start NAME` and the settings.
    fn fake(&self, name: &str) -> Description {
        let (calls, call) = (self.calls.clone(), format!("start {name}"));
        let seen = self.settings.clone();
        Description::named(name).hook("start", move |_, context| {
            calls.borrow_mut().push(call.clone());
            *seen.borrow_mut() = context["settings"].clone();
            Ok(Data::Null)
        })
    }

    /// Runs berth in the worktree, with `env` as the caller's environment,
    /// and returns what it printed.
    fn run_in(
        &self,
        env: &BTreeMap<String, String>,
        components: &[Description],
        args: &[&str],
    ) -> Result<String, Error> {
        let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        let mut out = Vec::new();
        berth::run(Invocation {
            args: &args,
            root: Some(self.dir.path()),
            components,
            env,
            containment: &self.containment,
            out: &mut out,
            machine: berth::Machine::default(),
        })?;
        Ok(String::from_utf8(out).unwrap())
    }

    /// Runs berth in the worktree with an empty environment, and so with no
    /// user directory.
    fn run(&self, components: &[Description], args: &[&str]) -> Result<String, Error> {
        self.run_in(&BTreeMap::new(), components, args)
    }

    /// The limits that the containment was given since the last call of this
    /// function.
    fn limits(&self) -> Vec<Option<u64>> {
        self.containment.given.take()
    }

    fn calls(&self) -> Vec<String> {
        self.calls.take()
    }

    /// The containment settings that the latest start hook received.
    fn containment_settings(&self) -> Data {
        self.settings.borrow()["containment"].clone()
    }

    /// The saved options of the instance, as the file holds them.
    fn saved(&self) -> Data {
        let text = std::fs::read_to_string(self.root().join(".berth/options.json")).unwrap();
        serde_json::from_str(&text).unwrap()
    }
}

const NOTICE: &str = "covers only the components that apply it themselves";

#[test]
fn under_kernel_enforced_containment_up_limits_the_memory_of_the_instance() {
    let fixture = Fixture::kernel_enforced();

    let out = fixture.run(&[fixture.fake("web")], &["up", "--memory-limit", "2G"]).unwrap();

    assert_eq!(fixture.limits(), vec![Some(2 << 30)]);
    assert!(!out.contains(NOTICE), "{out}");
}

#[test]
fn the_size_is_a_number_of_bytes_or_a_number_with_a_unit_of_1024() {
    let fixture = Fixture::kernel_enforced();
    for (size, bytes) in [("512M", 512 << 20), ("1048576", 1 << 20), ("3k", 3 << 10), ("1T", 1 << 40)] {
        fixture.run(&[fixture.fake("web")], &["up", "--memory-limit", size]).unwrap();
        assert_eq!(fixture.limits(), vec![Some(bytes)], "{size}");
    }
}

#[test]
fn under_best_effort_containment_up_says_that_only_components_apply_the_limit() {
    let fixture = Fixture::best_effort();

    let out = fixture.run(&[fixture.fake("web")], &["up", "--memory-limit", "2G"]).unwrap();

    assert_eq!(
        out,
        "memory limit 2G: berth cannot limit the memory of the whole instance on this machine, \
         so the limit covers only the components that apply it themselves\n\
         web: started\n"
    );
}

#[test]
fn up_without_a_limit_says_nothing_about_memory_and_removes_the_limit_of_the_instance() {
    let fixture = Fixture::best_effort();

    let out = fixture.run(&[fixture.fake("web")], &["up"]).unwrap();

    assert_eq!(out, "web: started\n");
    assert_eq!(fixture.limits(), vec![None]);
}

#[test]
fn the_settings_hold_the_limit_in_bytes_and_the_containment_implementation() {
    let fixture = Fixture::best_effort();
    fixture.run(&[fixture.fake("web")], &["up", "--memory-limit", "2G"]).unwrap();
    assert_eq!(
        fixture.containment_settings(),
        json!({ "implementation": "best-effort", "memory_limit": 2147483648u64 })
    );
    // The containment settings are the one place that holds the limit.
    assert_eq!(fixture.settings.borrow()["options"].get("memory-limit"), None);

    let fixture = Fixture::kernel_enforced();
    fixture.run(&[fixture.fake("web")], &["up"]).unwrap();
    assert_eq!(fixture.containment_settings(), json!({ "implementation": "kernel-enforced" }));
}

/// A component whose configure hook sets the memory limit of the containment
/// settings to `limit`.
fn limiter(limit: Data) -> Description {
    Description::named("limiter").set("before", json!(["web"])).hook("configure", move |_, settings| {
        let mut settings = settings.clone();
        settings["containment"]["memory_limit"] = limit.clone();
        Ok(settings)
    })
}

#[test]
fn a_limit_that_a_configure_hook_sets_wins_over_the_option() {
    let fixture = Fixture::kernel_enforced();
    let components = [limiter(json!(1 << 30)), fixture.fake("web")];

    fixture.run(&components, &["up", "--memory-limit", "2G"]).unwrap();

    assert_eq!(fixture.limits(), vec![Some(1 << 30)]);
    assert_eq!(fixture.containment_settings()["memory_limit"], json!(1 << 30));
}

#[test]
fn a_configure_hook_can_remove_the_limit_of_the_option() {
    let fixture = Fixture::kernel_enforced();
    let components = [limiter(Data::Null), fixture.fake("web")];

    fixture.run(&components, &["up", "--memory-limit", "2G"]).unwrap();

    assert_eq!(fixture.limits(), vec![None]);
}

#[test]
fn a_limit_from_a_configure_hook_that_is_not_a_number_of_bytes_is_an_error_before_anything_starts() {
    for limit in [json!("2G"), json!(0), json!(-5), json!(1.5)] {
        let fixture = Fixture::kernel_enforced();
        let components = [limiter(limit.clone()), fixture.fake("web")];

        let error = fixture.run(&components, &["up"]).unwrap_err().to_string();

        assert_eq!(
            error,
            format!(
                "component limiter: the settings field \"containment.memory_limit\" must be a \
                 whole number of bytes that is at least 1, and it is {limit}"
            )
        );
        assert_eq!(fixture.calls(), Vec::<String>::new());
        assert_eq!(fixture.limits(), vec![]);
        assert!(!fixture.root().join(".berth").exists());
    }
}

#[test]
fn the_limit_is_saved_for_the_next_up() {
    let fixture = Fixture::kernel_enforced();
    fixture.run(&[fixture.fake("web")], &["up", "--memory-limit", "2G"]).unwrap();
    assert_eq!(fixture.saved()["memory-limit"], json!("2G"));
    fixture.limits();

    let out = fixture.run(&[fixture.fake("web")], &["up"]).unwrap();

    assert_eq!(fixture.limits(), vec![Some(2 << 30)]);
    assert!(out.contains("from the last up: --memory-limit 2G\n"), "{out}");
}

#[test]
fn memory_limit_none_removes_the_saved_limit() {
    let fixture = Fixture::kernel_enforced();
    fixture.run(&[fixture.fake("web")], &["up", "--memory-limit", "2G"]).unwrap();
    fixture.limits();

    fixture.run(&[fixture.fake("web")], &["up", "--memory-limit", "none"]).unwrap();

    assert_eq!(fixture.limits(), vec![None]);
    assert_eq!(fixture.saved().get("memory-limit"), None);
    assert_eq!(fixture.containment_settings(), json!({ "implementation": "kernel-enforced" }));

    fixture.run(&[fixture.fake("web")], &["up"]).unwrap();
    assert_eq!(fixture.limits(), vec![None]);
}

#[test]
fn restart_applies_the_saved_limit() {
    let fixture = Fixture::kernel_enforced();
    fixture.run(&[fixture.fake("web")], &["up", "--memory-limit", "2G"]).unwrap();
    fixture.limits();

    fixture.run(&[fixture.fake("web")], &["restart", "web"]).unwrap();

    assert_eq!(fixture.limits(), vec![Some(2 << 30)]);
    assert_eq!(fixture.containment_settings()["memory_limit"], json!(2147483648u64));
}

#[test]
fn an_invalid_size_is_an_error_before_anything_starts() {
    for size in ["12Q", "0", "0G", "-1", "1.5G", "G", "", "2GB", "99999999999T"] {
        let fixture = Fixture::kernel_enforced();

        let error = fixture
            .run(&[fixture.fake("web")], &["up", "--memory-limit", size])
            .unwrap_err()
            .to_string();

        assert_eq!(
            error,
            format!(
                "--memory-limit {size}: the value must be a size, such as 512M or 4G (a whole \
                 number of bytes, or a whole number with K, M, G, or T), or none"
            )
        );
        assert_eq!(fixture.calls(), Vec::<String>::new());
        assert_eq!(fixture.limits(), vec![]);
        assert!(!fixture.root().join(".berth").exists());
    }
}

/// An environment whose user directory holds `config`, the text of the
/// config file, and the file `web.lua` with the text `lua`.
fn user_directory(fixture: &Fixture, config: &str, lua: &str) -> BTreeMap<String, String> {
    let home = fixture.root().join("config-home");
    std::fs::create_dir_all(home.join("berth")).unwrap();
    std::fs::write(home.join("berth/config.toml"), config).unwrap();
    std::fs::write(home.join("berth/web.lua"), lua).unwrap();
    BTreeMap::from([("XDG_CONFIG_HOME".to_string(), home.to_string_lossy().into_owned())])
}

#[test]
fn memory_limit_none_holds_over_a_default_limit_of_the_config_file() {
    let fixture = Fixture::kernel_enforced();
    let env = user_directory(&fixture, "default_options = [\"--memory-limit\", \"1G\"]\n", "");
    fixture.run_in(&env, &[fixture.fake("web")], &["up"]).unwrap();
    assert_eq!(fixture.limits(), vec![Some(1 << 30)]);

    fixture.run_in(&env, &[fixture.fake("web")], &["up", "--memory-limit", "none"]).unwrap();
    assert_eq!(fixture.limits(), vec![None]);

    fixture.run_in(&env, &[fixture.fake("web")], &["up"]).unwrap();
    assert_eq!(fixture.limits(), vec![None]);
}

#[test]
fn a_lua_component_reads_the_limit_and_the_implementation_from_the_settings() {
    let fixture = Fixture::best_effort();
    let lua = r#"
        return {
          name = "backend",
          configure = function(settings)
            local containment = settings.containment
            if containment.implementation == "best-effort" and containment.memory_limit then
              settings.env.HEAP = "-Xmx" .. (containment.memory_limit // (1024 * 1024)) .. "m"
            end
            return settings
          end,
        }
    "#;
    let env = user_directory(&fixture, "components = [\"web.lua\"]\n", lua);

    fixture.run_in(&env, &[fixture.fake("web")], &["up", "--memory-limit", "2G"]).unwrap();

    assert_eq!(fixture.settings.borrow()["env"]["HEAP"], json!("-Xmx2048m"));
    assert_eq!(fixture.limits(), vec![Some(2 << 30)]);
}

#[test]
fn a_lua_component_sets_the_limit_with_a_number_that_lua_computed_as_a_float() {
    let fixture = Fixture::kernel_enforced();
    let lua = r#"
        return {
          name = "backend",
          configure = function(settings)
            settings.containment.memory_limit = 3 * 1024 ^ 3
            return settings
          end,
        }
    "#;
    let env = user_directory(&fixture, "components = [\"web.lua\"]\n", lua);

    fixture.run_in(&env, &[fixture.fake("web")], &["up"]).unwrap();

    assert_eq!(fixture.limits(), vec![Some(3 << 30)]);
}

#[test]
fn an_invalid_default_limit_of_the_config_file_is_an_error_before_anything_starts() {
    let fixture = Fixture::kernel_enforced();
    let env = user_directory(&fixture, "default_options = [\"--memory-limit\", \"12Q\"]\n", "");

    let error = fixture.run_in(&env, &[fixture.fake("web")], &["up"]).unwrap_err().to_string();

    assert!(error.contains("config.toml"), "{error}");
    assert!(error.contains("the field \"default_options\": --memory-limit 12Q: "), "{error}");
    assert_eq!(fixture.calls(), Vec::<String>::new());
    assert_eq!(fixture.limits(), vec![]);
}

#[test]
fn an_invalid_size_in_the_saved_options_is_an_error_before_anything_starts() {
    let fixture = Fixture::kernel_enforced();
    std::fs::create_dir(fixture.root().join(".berth")).unwrap();
    let saved = json!({ "with": [], "without": [], "memory-limit": "12Q" });
    std::fs::write(fixture.root().join(".berth/options.json"), saved.to_string()).unwrap();

    let error = fixture.run(&[fixture.fake("web")], &["up"]).unwrap_err().to_string();

    assert!(error.starts_with("--memory-limit 12Q: the value must be a size"), "{error}");
    assert_eq!(fixture.calls(), Vec::<String>::new());
    assert_eq!(fixture.limits(), vec![]);
}

#[test]
fn each_implementation_says_which_it_is() {
    assert_eq!(berth::containment::BestEffort.kind(), Kind::BestEffort);
    assert_eq!(berth::containment::Systemd.kind(), Kind::KernelEnforced);
}

#[test]
fn up_prints_the_warning_of_the_containment_once_and_no_other_command_prints_it() {
    let fixture = Fixture::kernel_enforced();
    let components = [fixture.fake("web"), fixture.fake("worker")];
    *fixture.containment.warning.borrow_mut() = Some("the instance ends at logout".to_string());

    let out = fixture.run(&components, &["up"]).unwrap();

    assert_eq!(out, "warning: the instance ends at logout\nweb: started\nworker: started\n");
    for command in [&["status"][..], &["restart", "web"], &["stop"], &["down"]] {
        let out = fixture.run(&components, command).unwrap();
        assert!(!out.contains("warning"), "{command:?}: {out}");
    }
}
