//! The instance's environment: the variables that configure hooks set, the
//! secret ones among them, and the inherited variables that hooks declare
//! for removal.

use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use crate::Error;
use crate::component::Data;

/// The field of the settings that holds the environment: names to values.
pub(crate) const ENV: &str = "env";

/// The field of the settings that holds the secret environment.
pub(crate) const SECRET_ENV: &str = "secret_env";

/// The field of the settings that declares the inherited variables to
/// remove: a record with `names`, a list of exact names, and `prefixes`, a
/// list of prefixes of names.
pub(crate) const ENV_REMOVE: &str = "env_remove";

/// What the settings say about the environment of the instance's processes.
#[derive(Default)]
pub(crate) struct Environment {
    env: BTreeMap<String, String>,
    secret_env: BTreeMap<String, String>,
    remove_names: Vec<String>,
    remove_prefixes: Vec<String>,
}

impl Environment {
    /// Reads the environment from `settings`. An absent field is empty. An
    /// error says which field is wrong, and never holds a value.
    pub(crate) fn of(settings: &Data) -> Result<Environment, Error> {
        let (remove_names, remove_prefixes) = removals(settings)?;
        Ok(Environment {
            env: variables(settings, ENV)?,
            secret_env: variables(settings, SECRET_ENV)?,
            remove_names,
            remove_prefixes,
        })
    }

    /// The whole environment of a process of the instance, started by a
    /// caller whose environment is `inherited`: the inherited variables
    /// without those declared for removal, then the environment over them,
    /// then the secret environment over both. Every other inherited variable
    /// passes, `PATH` and `HOME` among them: nothing but a declaration
    /// removes a variable, and no variable is kept against a declaration.
    pub(crate) fn for_process(&self, inherited: &BTreeMap<String, String>) -> BTreeMap<String, String> {
        let mut env = inherited.clone();
        env.retain(|name, _| {
            !self.remove_names.contains(name)
                && !self.remove_prefixes.iter().any(|prefix| name.starts_with(prefix.as_str()))
        });
        env.extend(self.env.clone());
        env.extend(self.secret_env.clone());
        env
    }

    /// Writes the environment and the secret environment to `file`, in place
    /// of any earlier file, as lines that a POSIX shell sources to export
    /// each variable. Only the owner can read or write the file, from the
    /// moment that it holds anything.
    pub(crate) fn write_file(&self, file: &Path) -> Result<(), Error> {
        let mut text = String::new();
        for (name, value) in self.env.iter().chain(&self.secret_env) {
            text.push_str(&format!("export {name}='{}'\n", value.replace('\'', "'\\''")));
        }
        // The new file replaces the old one whole, so a shell never sources
        // half of a file.
        let partial = file.with_extension("partial");
        let write = || -> std::io::Result<()> {
            match std::fs::remove_file(&partial) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
                _ => {}
            }
            let mut created =
                OpenOptions::new().write(true).create_new(true).mode(0o600).open(&partial)?;
            created.write_all(text.as_bytes())?;
            std::fs::rename(&partial, file)
        };
        write().map_err(|e| Error::new(format!("cannot write {}: {e}", file.display())))
    }
}

/// The variables in the field `field` of `settings`.
fn variables(settings: &Data, field: &str) -> Result<BTreeMap<String, String>, Error> {
    let mut variables = BTreeMap::new();
    let record = match settings.get(field) {
        None | Some(Data::Null) => return Ok(variables),
        Some(Data::Object(record)) => record,
        Some(_) => {
            return Err(Error::new(format!(
                "the setting \"{field}\" must be a record of variable names to values"
            )));
        }
    };
    for (name, value) in record {
        let Data::String(value) = value else {
            return Err(Error::new(format!(
                "the setting \"{field}\": the value of {name} must be text"
            )));
        };
        let mut characters = name.chars();
        let first = characters.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_');
        if !first || !characters.all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return Err(Error::new(format!(
                "the setting \"{field}\": \"{name}\" cannot name a variable: a name has letters, \
                 digits, and underscores, and does not start with a digit"
            )));
        }
        variables.insert(name.clone(), value.clone());
    }
    Ok(variables)
}

/// The exact names and the prefixes in the field [`ENV_REMOVE`] of
/// `settings`.
fn removals(settings: &Data) -> Result<(Vec<String>, Vec<String>), Error> {
    let wrong = || {
        Error::new(format!(
            "the setting \"{ENV_REMOVE}\" must be a record with the fields \"names\" and \
             \"prefixes\", each a list of texts"
        ))
    };
    let record = match settings.get(ENV_REMOVE) {
        None | Some(Data::Null) => return Ok((Vec::new(), Vec::new())),
        Some(Data::Object(record)) => record,
        Some(_) => return Err(wrong()),
    };
    let (mut names, mut prefixes) = (Vec::new(), Vec::new());
    for (field, value) in record {
        let list = match field.as_str() {
            "names" => &mut names,
            "prefixes" => &mut prefixes,
            _ => return Err(wrong()),
        };
        for item in value.as_array().ok_or_else(wrong)? {
            list.push(item.as_str().ok_or_else(wrong)?.to_string());
        }
    }
    if prefixes.iter().any(String::is_empty) {
        return Err(Error::new(format!(
            "the setting \"{ENV_REMOVE}\": an empty prefix would remove every inherited variable"
        )));
    }
    Ok((names, prefixes))
}
