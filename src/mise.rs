//! The mise component, which is built into berth.

use std::collections::{BTreeMap, BTreeSet};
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
/// outside the block. The stop hook removes the block, and removes the file
/// when nothing else is in it. The component is running while the file has
/// the block.
pub fn component() -> Description {
    Description::named("mise")
        .set("on_by_default", json!(false))
        .hook("start", |_, context| {
            let settings = &context["settings"];
            write_block(&file_of(settings), &variables(settings))?;
            Ok(Data::Null)
        })
        .hook("status", |_, context| {
            let file = file_of(&context["settings"]);
            let (_, has_block) = without_block(&file, &read(&file)?)?;
            Ok(json!({ "state": if has_block { "running" } else { "stopped" } }))
        })
        .hook("stop", |_, context| stop(context))
}

/// The stop hook. It removes the block whether or not `down` is removing
/// the instance.
fn stop(context: &Data) -> Result<Data, Error> {
    remove_block(&file_of(&context["settings"]))?;
    Ok(Data::Null)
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

/// The lines of the block that set `variables`.
fn assignments(variables: &BTreeMap<String, String>) -> String {
    variables.iter().map(|(name, value)| format!("{name} = {}\n", quoted(value))).collect()
}

/// `content` with `lines` between the markers, placed after the first
/// `after` bytes of `content`.
fn inserted(content: &str, after: usize, lines: &str) -> String {
    let (before, rest) = content.split_at(after);
    if before.is_empty() || before.ends_with('\n') {
        format!("{before}{BEGIN}{lines}{END}{rest}")
    } else {
        // Only the end of the file has a line with no end. `without_block`
        // takes the added line end away again.
        format!("{before}\n{BEGIN}{lines}{}", END.trim_end())
    }
}

/// The offset in `content` of the end of the line that opens the table
/// `env`, when a line does.
fn end_of_env_header(content: &str) -> Option<usize> {
    let mut offset = 0;
    for line in content.split_inclusive('\n') {
        offset += line.len();
        if let Some(rest) = line.trim_start().strip_prefix("[env]")
            && (rest.trim().is_empty() || rest.trim_start().starts_with('#'))
        {
            return Some(offset);
        }
    }
    None
}

/// The variables that `table`, a parsed mise file, sets: each a name and a
/// value. A file sets them in the table `env`, or in the tables of the list
/// `env`.
fn set_in(table: &toml::Table) -> Vec<(&String, &toml::Value)> {
    match table.get("env") {
        Some(toml::Value::Table(env)) => env.iter().collect(),
        Some(toml::Value::Array(list)) => {
            list.iter().filter_map(toml::Value::as_table).flatten().collect()
        }
        _ => Vec::new(),
    }
}

/// `theirs`, the content of the file `file` without a block, with a block
/// that sets `variables`.
fn with_block(
    file: &Path,
    theirs: &str,
    variables: &BTreeMap<String, String>,
) -> Result<String, Error> {
    let name = file.display();
    let parsed: toml::Table = toml::from_str(theirs).map_err(|e| {
        Error::new(format!("mise: {name} is not valid TOML, so berth does not write to it: {e}"))
    })?;
    let set: BTreeSet<&str> = set_in(&parsed)
        .into_iter()
        .map(|(name, _)| name.as_str())
        .filter(|name| variables.contains_key(*name))
        .collect();
    let set: Vec<&str> = set.into_iter().collect();
    if !set.is_empty() {
        return Err(Error::new(format!(
            "mise: {name} already sets {}, which the instance also sets, so berth does not \
             write its block: remove {} from the file, or turn the component off with berth up \
             --without mise",
            set.join(" and "),
            if set.len() == 1 { "the variable" } else { "the variables" },
        )));
    }
    let lines = assignments(variables);
    let content = match (parsed.get("env"), end_of_env_header(theirs)) {
        // A second `[env]` line is an error in TOML, so the block goes
        // directly under the user's.
        (Some(toml::Value::Table(_)), Some(end)) => inserted(theirs, end, &lines),
        (Some(toml::Value::Array(_)), _) => {
            inserted(theirs, theirs.len(), &format!("[[env]]\n{lines}"))
        }
        _ => inserted(theirs, theirs.len(), &format!("[env]\n{lines}")),
    };
    // The file with the block must mean what berth intends, whatever form
    // the user's part has.
    let means_it = toml::from_str::<toml::Table>(&content).is_ok_and(|table| {
        let set = set_in(&table);
        variables
            .iter()
            .all(|(name, value)| set.iter().any(|(n, v)| *n == name && v.as_str() == Some(value)))
    });
    if !means_it {
        return Err(Error::new(format!(
            "mise: berth cannot add its block to {name}: the file sets \"env\" in a form that \
             berth cannot add to. Write it as a table under a line [env], or turn the component \
             off with berth up --without mise"
        )));
    }
    Ok(content)
}

/// `content`, the content of the file `file`, without the block, and whether
/// it had one.
fn without_block(file: &Path, content: &str) -> Result<(String, bool), Error> {
    let begin = if content.starts_with(BEGIN) {
        Some(0)
    } else {
        content.find(&format!("\n{BEGIN}")).map(|at| at + 1)
    };
    let Some(begin) = begin else { return Ok((content.to_string(), false)) };
    let end_marker = END.trim_end();
    let Some(end) = content[begin..].find(&format!("\n{end_marker}")) else {
        return Err(Error::new(format!(
            "mise: {} has the line that opens berth's block and not the line that closes it \
             (\"{end_marker}\"), so berth does not change the file: remove the block by hand",
            file.display()
        )));
    };
    let end = begin + end + 1 + end_marker.len();
    let (before, after) = (&content[..begin], &content[end..]);
    Ok(match after.strip_prefix('\n') {
        Some(after) => (format!("{before}{after}"), true),
        // The block ends the file with no line end, so `inserted` added the
        // line end before it.
        None => (format!("{}{after}", before.strip_suffix('\n').unwrap_or(before)), true),
    })
}

/// The content of `file`, or the empty text when the file does not exist.
fn read(file: &Path) -> Result<String, Error> {
    match std::fs::read_to_string(file) {
        Ok(content) => Ok(content),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(Error::new(format!("mise: cannot read {}: {e}", file.display()))),
    }
}

/// Puts `content` in place of the content of `file` in one step, through a
/// temporary file beside it. An existing file keeps its permissions, and a
/// new one is readable only by its owner, because the block holds secrets.
fn replace(file: &Path, content: &str) -> Result<(), Error> {
    use std::io::Write;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

    // A link stays a link: the file that it names is the one replaced.
    let target = file.canonicalize().unwrap_or_else(|_| file.to_path_buf());
    let mode = std::fs::metadata(&target).map_or(0o600, |data| data.permissions().mode());
    let partial = target.with_extension("toml.berth-partial");
    let write = || {
        let _ = std::fs::remove_file(&partial);
        let mut created =
            std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&partial)?;
        created.write_all(content.as_bytes())?;
        created.set_permissions(std::fs::Permissions::from_mode(mode))?;
        std::fs::rename(&partial, &target)
    };
    write().map_err(|e| {
        let _ = std::fs::remove_file(&partial);
        Error::new(format!("mise: cannot write {}: {e}", file.display()))
    })
}

/// Writes the block that sets `variables` to `file`, in place of the block
/// that the file has, when it has one.
fn write_block(file: &Path, variables: &BTreeMap<String, String>) -> Result<(), Error> {
    let (theirs, _) = without_block(file, &read(file)?)?;
    replace(file, &with_block(file, &theirs, variables)?)
}

/// Removes the block from `file`, when the file exists and has one. A file
/// that then holds nothing is removed, unless it is a link: to mise, an empty
/// file means what no file means.
fn remove_block(file: &Path) -> Result<(), Error> {
    let (theirs, had_block) = without_block(file, &read(file)?)?;
    if !had_block {
        return Ok(());
    }
    // A link is kept, so that the file that it names loses the block.
    if theirs.is_empty() && !file.is_symlink() {
        return std::fs::remove_file(file)
            .map_err(|e| Error::new(format!("mise: cannot remove {}: {e}", file.display())));
    }
    replace(file, &theirs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stop_hook_removes_the_block_when_down_removes_the_instance() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join(FILE);
        let theirs = "[tools]\nnode = \"22\"\n";
        std::fs::write(&file, theirs).unwrap();
        write_block(&file, &BTreeMap::from([("A".to_string(), "1".to_string())])).unwrap();
        assert_ne!(std::fs::read_to_string(&file).unwrap(), theirs);

        stop(&json!({ "settings": { "root": root.path() }, "state": null, "down": true })).unwrap();

        assert_eq!(std::fs::read_to_string(&file).unwrap(), theirs);
    }
}
