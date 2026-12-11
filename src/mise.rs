//! The mise component, which is built into berth.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::json;

use crate::component::{Data, Description};
use crate::containment::{COMPONENT_VAR, IDENTITY_VAR};
use crate::environment::{ENV, SECRET_ENV};
use crate::Error;

/// The file that the component writes to, in the root of the worktree.
const FILE: &str = "mise.local.toml";

const BEGIN: &str = "# >>> berth: the environment of this worktree's instance. berth rewrites and removes this block. >>>\n";
const END: &str = "# <<< berth <<<\n";

/// The description of the component `mise`, which is off unless `--with
/// mise` turns it on. While it is on, the worktree's local mise file,
/// `mise.local.toml`, holds one block between two marker lines with the
/// environment and the secret environment of the instance, secrets in clear,
/// so that mise gives them to every shell in the worktree. The component
/// changes no byte of the file outside the block.
///
/// The start hook writes the block, and so runs after every configure hook
/// of the run. It fails when the file sets one of the block's variables
/// outside the block. The stop hook removes the block.
pub fn component() -> Description {
    Description::named("mise")
        .set("on_by_default", json!(false))
        .hook("start", |_, context| {
            let settings = &context["settings"];
            write_block(&file_of(settings), &variables(settings))?;
            Ok(Data::Null)
        })
}

fn file_of(settings: &Data) -> PathBuf {
    Path::new(settings["root"].as_str().unwrap_or_default()).join(FILE)
}

/// The variables of the block: the environment of `settings`, then their
/// secret environment over it, without the variables that berth gives to a
/// process to mark it as a member of the instance.
fn variables(settings: &Data) -> BTreeMap<String, String> {
    let mut variables = BTreeMap::new();
    for field in [ENV, SECRET_ENV] {
        for (name, value) in settings[field].as_object().into_iter().flatten() {
            variables.insert(name.clone(), value.as_str().unwrap_or_default().to_string());
        }
    }
    variables.remove(IDENTITY_VAR);
    variables.remove(COMPONENT_VAR);
    variables
}

/// `text` as a TOML basic string.
fn quoted(text: &str) -> String {
    let mut quoted = String::from("\"");
    for character in text.chars() {
        match character {
            '"' => quoted.push_str("\\\""),
            '\\' => quoted.push_str("\\\\"),
            '\n' => quoted.push_str("\\n"),
            '\r' => quoted.push_str("\\r"),
            '\t' => quoted.push_str("\\t"),
            c if c.is_control() => quoted.push_str(&format!("\\u{:04X}", c as u32)),
            c => quoted.push(c),
        }
    }
    quoted.push('"');
    quoted
}

fn write_block(file: &Path, variables: &BTreeMap<String, String>) -> Result<(), Error> {
    let mut block = format!("{BEGIN}[env]\n");
    for (name, value) in variables {
        block.push_str(&format!("{name} = {}\n", quoted(value)));
    }
    block.push_str(END);
    std::fs::write(file, block).map_err(|e| Error::new(format!("cannot write {}: {e}", file.display())))
}
