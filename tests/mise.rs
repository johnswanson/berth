//! The built-in mise component, through the engine's entry point. Every
//! worktree is a temporary directory, no test reads a user directory, and no
//! test starts a process.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::rc::Rc;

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
    /// The environment that `app` sets in the next run.
    env: Rc<RefCell<Data>>,
}

impl Fixture {
    /// The instance's environment is `env`, and its secret environment is
    /// `secret_env`.
    fn new(env: Data, secret_env: Data) -> Fixture {
        let env = Rc::new(RefCell::new(env));
        let set = env.clone();
        let app = Description::named("app").hook("configure", move |_, settings| {
            let mut settings = settings.clone();
            settings["env"] = set.borrow().clone();
            settings["secret_env"] = secret_env.clone();
            Ok(settings)
        });
        Fixture {
            worktree: tempfile::tempdir().unwrap(),
            components: vec![berth::mise::component(), app],
            env,
        }
    }

    fn file(&self) -> PathBuf {
        self.worktree.path().join("mise.local.toml")
    }

    /// The file as berth names it: under the worktree's root with every
    /// link resolved.
    fn canonical_file(&self) -> PathBuf {
        self.worktree.path().canonicalize().unwrap().join("mise.local.toml")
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
            machine: berth::Machine::default(),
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

/// What the user wrote in the file, in tests that need no `env` table.
const THEIRS: &str = "# my tools\n[tools]\nnode = \"22\"\n\n[settings]\nexperimental = true\n";

#[test]
fn the_block_goes_after_what_the_file_holds_and_every_other_byte_stays() {
    let fixture = Fixture::new(json!({ "A": "1" }), json!({}));
    fixture.write(THEIRS);

    fixture.run(&["up", "--with", "mise"]).unwrap();

    assert_eq!(fixture.content().unwrap(), format!("{THEIRS}{BEGIN}[env]\nA = \"1\"\n{END}"));
}

#[test]
fn a_file_that_does_not_end_its_last_line_gets_the_block_on_a_line_of_its_own() {
    let fixture = Fixture::new(json!({ "A": "1" }), json!({}));
    fixture.write("[tools]\nnode = \"22\"");

    fixture.run(&["up", "--with", "mise"]).unwrap();

    let content = fixture.content().unwrap();
    assert!(content.starts_with(&format!("[tools]\nnode = \"22\"\n{BEGIN}[env]\nA = \"1\"\n")), "{content}");
    let parsed: toml::Table = toml::from_str(&content).unwrap();
    assert_eq!(parsed["env"]["A"].as_str(), Some("1"));
    assert_eq!(parsed["tools"]["node"].as_str(), Some("22"));
}

#[test]
fn a_file_with_an_env_table_gets_the_block_under_its_header() {
    let fixture = Fixture::new(json!({ "A": "1" }), json!({}));
    fixture.write("[env] # mine\nMINE = \"x\"\n\n[tools]\nnode = \"22\"\n");

    fixture.run(&["up", "--with", "mise"]).unwrap();

    let content = fixture.content().unwrap();
    assert_eq!(
        content,
        format!("[env] # mine\n{BEGIN}A = \"1\"\n{END}MINE = \"x\"\n\n[tools]\nnode = \"22\"\n")
    );
    let parsed: toml::Table = toml::from_str(&content).unwrap();
    assert_eq!(parsed["env"]["A"].as_str(), Some("1"));
    assert_eq!(parsed["env"]["MINE"].as_str(), Some("x"));
}

#[test]
fn a_file_with_a_list_of_env_tables_gets_the_block_as_one_more_table() {
    let fixture = Fixture::new(json!({ "A": "1" }), json!({}));
    let theirs = "[[env]]\nMINE = \"x\"\n\n[[env]]\nOTHER = \"y\"\n";
    fixture.write(theirs);

    fixture.run(&["up", "--with", "mise"]).unwrap();

    let content = fixture.content().unwrap();
    assert_eq!(content, format!("{theirs}{BEGIN}[[env]]\nA = \"1\"\n{END}"));
    let parsed: toml::Table = toml::from_str(&content).unwrap();
    assert_eq!(parsed["env"][2]["A"].as_str(), Some("1"));
}

#[test]
fn up_fails_and_leaves_the_file_when_its_env_has_a_form_that_takes_no_block() {
    let fixture = Fixture::new(json!({ "A": "1" }), json!({}));
    let theirs = "env = { MINE = \"x\" }\n";
    fixture.write(theirs);

    let error = fixture.run(&["up", "--with", "mise"]).unwrap_err();

    assert_eq!(
        error,
        format!(
            "mise: berth cannot add its block to {}: the file sets \"env\" in a form that berth \
             cannot add to. Write it as a table under a line [env], or turn the component off \
             with berth up --without mise",
            fixture.canonical_file().display()
        )
    );
    assert_eq!(fixture.content().unwrap(), theirs);
}

#[test]
fn up_fails_and_leaves_the_file_when_the_file_is_not_toml() {
    let fixture = Fixture::new(json!({ "A": "1" }), json!({}));
    fixture.write("[tools\n");

    let error = fixture.run(&["up", "--with", "mise"]).unwrap_err();

    let start = format!(
        "mise: {} is not valid TOML, so berth does not write to it: ",
        fixture.canonical_file().display()
    );
    assert!(error.starts_with(&start), "{error}");
    assert_eq!(fixture.content().unwrap(), "[tools\n");
}

#[test]
fn up_fails_and_names_the_variable_that_the_file_already_sets() {
    let fixture = Fixture::new(json!({ "A": "1", "MB_JETTY_PORT": "3010" }), json!({}));
    let theirs = "[env]\nMB_JETTY_PORT = \"3000\"\nMINE = \"x\"\n";
    fixture.write(theirs);

    let error = fixture.run(&["up", "--with", "mise"]).unwrap_err();

    assert_eq!(
        error,
        format!(
            "mise: {} already sets MB_JETTY_PORT, which the instance also sets, so berth does \
             not write its block: remove the variable from the file, or turn the component off \
             with berth up --without mise",
            fixture.canonical_file().display()
        )
    );
    assert_eq!(fixture.content().unwrap(), theirs);
}

#[test]
fn up_fails_for_a_secret_that_a_list_of_env_tables_already_sets() {
    let fixture = Fixture::new(json!({ "A": "1" }), json!({ "TOKEN": SECRET }));
    let theirs = "[[env]]\nMINE = \"x\"\n[[env]]\nTOKEN = \"mine\"\nA = \"0\"\n";
    fixture.write(theirs);

    let error = fixture.run(&["up", "--with", "mise"]).unwrap_err();

    assert!(error.contains(" already sets A and TOKEN, which"), "{error}");
    assert!(error.contains(" remove the variables from the file,"), "{error}");
    assert_eq!(fixture.content().unwrap(), theirs);
}

#[test]
fn stop_removes_the_block_and_gives_back_the_file_byte_for_byte() {
    for theirs in [
        THEIRS,
        "[tools]\nnode = \"22\"",
        "[env]\nMINE = \"x\"\n\n[tools]\nnode = \"22\"\n",
        "[env]",
        "[[env]]\nMINE = \"x\"\n",
        "\n",
    ] {
        let fixture = Fixture::new(json!({ "A": "1" }), json!({ "TOKEN": SECRET }));
        fixture.write(theirs);
        fixture.run(&["up", "--with", "mise"]).unwrap();
        assert!(fixture.content().unwrap().contains(SECRET), "no block was written to {theirs:?}");

        fixture.run(&["stop"]).unwrap();

        assert_eq!(fixture.content().unwrap(), theirs);
    }
}

#[test]
fn stop_removes_a_file_that_holds_nothing_but_the_block() {
    let fixture = Fixture::new(json!({ "A": "1" }), json!({}));
    fixture.run(&["up", "--with", "mise"]).unwrap();

    fixture.run(&["stop"]).unwrap();

    assert_eq!(fixture.content(), None);
}

#[test]
fn stop_leaves_a_file_without_a_block_as_it_is() {
    let fixture = Fixture::new(json!({ "A": "1" }), json!({}));
    fixture.write(THEIRS);

    fixture.run(&["stop"]).unwrap();

    assert_eq!(fixture.content().unwrap(), THEIRS);
    std::fs::remove_file(fixture.file()).unwrap();
    fixture.run(&["stop"]).unwrap();
    assert_eq!(fixture.content(), None);
}

#[test]
fn up_without_mise_removes_the_block_from_an_instance_that_has_it() {
    let fixture = Fixture::new(json!({ "A": "1" }), json!({}));
    fixture.write(THEIRS);
    fixture.run(&["up", "--with", "mise"]).unwrap();

    let out = fixture.run(&["up", "--without", "mise"]).unwrap();

    assert_eq!(out, "mise: stopped\n");
    assert_eq!(fixture.content().unwrap(), THEIRS);
    assert_eq!(fixture.run(&["up"]).unwrap(), "from the last up: --without mise\n");
    assert_eq!(fixture.content().unwrap(), THEIRS);
}

#[test]
fn a_rerun_with_the_same_environment_leaves_the_file_untouched() {
    let fixture = Fixture::new(json!({ "A": "1" }), json!({}));
    fixture.run(&["up", "--with", "mise"]).unwrap();
    let written = std::fs::metadata(fixture.file()).unwrap().modified().unwrap();
    let block = fixture.content().unwrap();

    let out = fixture.run(&["up"]).unwrap();

    assert_eq!(out, "from the last up: --with mise\nmise: unchanged\n");
    assert_eq!(fixture.content().unwrap(), block);
    assert_eq!(std::fs::metadata(fixture.file()).unwrap().modified().unwrap(), written);
}

#[test]
fn a_rerun_with_another_environment_replaces_the_block() {
    let fixture = Fixture::new(json!({ "A": "1", "GONE": "x" }), json!({}));
    fixture.write(THEIRS);
    fixture.run(&["up", "--with", "mise"]).unwrap();
    *fixture.env.borrow_mut() = json!({ "A": "2", "NEW": "y" });

    let out = fixture.run(&["up"]).unwrap();

    assert_eq!(out, "from the last up: --with mise\nmise: restarted\n");
    assert_eq!(
        fixture.content().unwrap(),
        format!("{THEIRS}{BEGIN}[env]\nA = \"2\"\nNEW = \"y\"\n{END}")
    );
}

#[test]
fn a_rerun_writes_the_block_again_when_the_user_took_it_out() {
    let fixture = Fixture::new(json!({ "A": "1" }), json!({}));
    fixture.run(&["up", "--with", "mise"]).unwrap();
    let block = fixture.content().unwrap();
    fixture.write(THEIRS);

    let out = fixture.run(&["up"]).unwrap();

    assert_eq!(out, "from the last up: --with mise\nmise: started\n");
    assert_eq!(fixture.content().unwrap(), format!("{THEIRS}{block}"));
}

#[test]
fn status_says_whether_the_file_has_the_block() {
    let fixture = Fixture::new(json!({ "A": "1" }), json!({}));
    assert!(fixture.run(&["status"]).unwrap().contains("\nevery component is off\n"));

    fixture.run(&["up", "--with", "mise"]).unwrap();

    assert!(fixture.run(&["status"]).unwrap().contains("\nmise: running, ready\n"));
}

#[test]
fn a_block_whose_closing_line_is_gone_is_an_error_and_the_file_stays() {
    let fixture = Fixture::new(json!({ "A": "1" }), json!({}));
    let broken = format!("{THEIRS}{BEGIN}[env]\nA = \"1\"\n");
    fixture.write(&broken);

    let error = fixture.run(&["stop"]).unwrap_err();

    assert_eq!(
        error,
        format!(
            "mise: {} has the line that opens berth's block and not the line that closes it \
             (\"# <<< berth <<<\"), so berth does not change the file: remove the block by hand",
            fixture.canonical_file().display()
        )
    );
    assert_eq!(fixture.content().unwrap(), broken);
}

#[test]
fn a_new_file_is_readable_only_by_its_owner_and_an_existing_file_keeps_its_mode() {
    use std::os::unix::fs::PermissionsExt;
    let mode = |fixture: &Fixture| {
        std::fs::metadata(fixture.file()).unwrap().permissions().mode() & 0o777
    };
    let new = Fixture::new(json!({ "A": "1" }), json!({}));
    let existing = Fixture::new(json!({ "A": "1" }), json!({}));
    existing.write(THEIRS);
    std::fs::set_permissions(existing.file(), std::fs::Permissions::from_mode(0o640)).unwrap();

    new.run(&["up", "--with", "mise"]).unwrap();
    existing.run(&["up", "--with", "mise"]).unwrap();

    assert_eq!(mode(&new), 0o600);
    assert_eq!(mode(&existing), 0o640);
    existing.run(&["stop"]).unwrap();
    assert_eq!(mode(&existing), 0o640);
}

#[test]
fn nothing_but_the_file_and_the_instance_directory_is_left_in_the_worktree() {
    let fixture = Fixture::new(json!({ "A": "1" }), json!({}));
    fixture.write(THEIRS);

    fixture.run(&["up", "--with", "mise"]).unwrap();

    let mut names: Vec<String> = std::fs::read_dir(fixture.worktree.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    assert_eq!(names, [".berth", "mise.local.toml"]);
}

#[test]
fn a_file_that_is_a_link_stays_a_link_and_the_file_that_it_names_gets_the_block() {
    let fixture = Fixture::new(json!({ "A": "1" }), json!({}));
    let elsewhere = tempfile::tempdir().unwrap();
    let target = elsewhere.path().join("shared.toml");
    std::fs::write(&target, THEIRS).unwrap();
    std::os::unix::fs::symlink(&target, fixture.file()).unwrap();

    fixture.run(&["up", "--with", "mise"]).unwrap();

    assert!(fixture.file().symlink_metadata().unwrap().is_symlink());
    assert_eq!(
        std::fs::read_to_string(&target).unwrap(),
        format!("{THEIRS}{BEGIN}[env]\nA = \"1\"\n{END}")
    );
    fixture.run(&["stop"]).unwrap();
    assert_eq!(std::fs::read_to_string(&target).unwrap(), THEIRS);
}

#[test]
fn stop_empties_the_file_that_a_link_names_and_keeps_the_link() {
    let fixture = Fixture::new(json!({ "A": "1" }), json!({ "TOKEN": SECRET }));
    let elsewhere = tempfile::tempdir().unwrap();
    let target = elsewhere.path().join("shared.toml");
    std::fs::write(&target, "").unwrap();
    std::os::unix::fs::symlink(&target, fixture.file()).unwrap();
    fixture.run(&["up", "--with", "mise"]).unwrap();
    assert!(std::fs::read_to_string(&target).unwrap().contains(SECRET));

    fixture.run(&["stop"]).unwrap();

    assert!(fixture.file().symlink_metadata().unwrap().is_symlink());
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "");
}
