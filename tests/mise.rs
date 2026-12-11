//! The built-in mise component, through the engine's entry point. Every
//! worktree is a temporary directory, no test reads a user directory, and no
//! test starts a process.

use std::collections::BTreeMap;
use std::path::PathBuf;

use berth::containment::BestEffort;
use berth::{Data, Description, Invocation};
use serde_json::json;

/// A value that no other text of a test contains.
const SECRET: &str = "s3cr3t-9f1c7e-token";

const BEGIN: &str = "# >>> berth: the environment of this worktree's instance. berth rewrites and removes this block. >>>\n";
const END: &str = "# <<< berth <<<\n";

/// A temporary worktree whose instance has the mise component and one
/// component, `app`, whose configure hook sets the environment.
struct Fixture {
    worktree: tempfile::TempDir,
    components: Vec<Description>,
}

impl Fixture {
    /// The instance's environment is `env`, and its secret environment is
    /// `secret_env`.
    fn new(env: Data, secret_env: Data) -> Fixture {
        let app = Description::named("app").hook("configure", move |_, settings| {
            let mut settings = settings.clone();
            settings["env"] = env.clone();
            settings["secret_env"] = secret_env.clone();
            Ok(settings)
        });
        Fixture {
            worktree: tempfile::tempdir().unwrap(),
            components: vec![berth::mise::component(), app],
        }
    }

    fn file(&self) -> PathBuf {
        self.worktree.path().join("mise.local.toml")
    }

    /// The content of the worktree's local mise file, or `None` when the
    /// file does not exist.
    fn content(&self) -> Option<String> {
        std::fs::read_to_string(self.file()).ok()
    }

    fn write(&self, content: &str) {
        std::fs::write(self.file(), content).unwrap();
    }

    /// Runs berth with `args`, and returns what it printed, or the message
    /// of its error.
    fn run(&self, args: &[&str]) -> Result<String, String> {
        let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        let mut out = Vec::new();
        let result = berth::run(Invocation {
            args: &args,
            root: Some(self.worktree.path()),
            components: &self.components,
            env: &BTreeMap::new(),
            containment: &BestEffort,
            out: &mut out,
        });
        match result {
            Ok(()) => Ok(String::from_utf8(out).unwrap()),
            Err(error) => Err(error.to_string()),
        }
    }
}

#[test]
fn up_with_mise_writes_the_environment_as_one_marked_block() {
    let fixture = Fixture::new(json!({ "MB_JETTY_PORT": "3010", "MB_DB_TYPE": "h2" }), json!({}));

    let out = fixture.run(&["up", "--with", "mise"]).unwrap();

    assert_eq!(out, "mise: started\n");
    assert_eq!(
        fixture.content().unwrap(),
        format!("{BEGIN}[env]\nMB_DB_TYPE = \"h2\"\nMB_JETTY_PORT = \"3010\"\n{END}")
    );
}

#[test]
fn up_without_the_option_leaves_the_component_off() {
    let fixture = Fixture::new(json!({ "MB_JETTY_PORT": "3010" }), json!({}));

    let out = fixture.run(&["up"]).unwrap();

    assert_eq!(out, "");
    assert_eq!(fixture.content(), None);
}

#[test]
fn the_block_holds_secrets_in_clear_and_over_the_environment() {
    let fixture = Fixture::new(
        json!({ "MB_EDITION": "ee", "TOKEN": "not secret" }),
        json!({ "TOKEN": SECRET }),
    );

    fixture.run(&["up", "--with", "mise"]).unwrap();

    assert_eq!(
        fixture.content().unwrap(),
        format!("{BEGIN}[env]\nMB_EDITION = \"ee\"\nTOKEN = \"{SECRET}\"\n{END}")
    );
}

#[test]
fn the_block_leaves_out_the_variables_that_mark_a_process_of_the_instance() {
    let fixture = Fixture::new(
        json!({ "BERTH_IDENTITY": "x", "KEPT": "1" }),
        json!({ "BERTH_COMPONENT": "y" }),
    );

    fixture.run(&["up", "--with", "mise"]).unwrap();

    assert_eq!(fixture.content().unwrap(), format!("{BEGIN}[env]\nKEPT = \"1\"\n{END}"));
}

#[test]
fn a_value_is_written_so_that_toml_reads_it_back() {
    let value = "a \"quoted\" back\\slash\nnew line\ttab 'single' é";
    let fixture = Fixture::new(json!({ "ODD": value, "PLAIN": "" }), json!({}));

    fixture.run(&["up", "--with", "mise"]).unwrap();

    let content = fixture.content().unwrap();
    assert_eq!(
        content,
        format!(
            "{BEGIN}[env]\nODD = \"a \\\"quoted\\\" back\\\\slash\\nnew line\\ttab 'single' é\"\nPLAIN = \"\"\n{END}"
        )
    );
    let parsed: toml::Table = toml::from_str(&content).unwrap();
    assert_eq!(parsed["env"]["ODD"].as_str(), Some(value));
}
