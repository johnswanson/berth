//! The instance's environment: the variables that configure hooks set, the
//! secret ones among them, and the inherited variables that hooks declare
//! for removal.

use std::collections::BTreeMap;

use crate::Error;
use crate::component::Data;

/// The field of the settings that holds the environment: names to values.
pub(crate) const ENV: &str = "env";

/// The field of the settings that holds the secret environment.
pub(crate) const SECRET_ENV: &str = "secret_env";

/// What the settings say about the environment of the instance's processes.
#[derive(Default)]
pub(crate) struct Environment {
    env: BTreeMap<String, String>,
    secret_env: BTreeMap<String, String>,
}

impl Environment {
    /// Reads the environment from `settings`. An absent field is empty. An
    /// error says which field is wrong, and never holds a value.
    pub(crate) fn of(settings: &Data) -> Result<Environment, Error> {
        Ok(Environment {
            env: variables(settings, ENV)?,
            secret_env: variables(settings, SECRET_ENV)?,
        })
    }

    /// The whole environment of a process of the instance, started by a
    /// caller whose environment is `inherited`: the inherited variables, then
    /// the environment over them, then the secret environment over both.
    pub(crate) fn for_process(&self, inherited: &BTreeMap<String, String>) -> BTreeMap<String, String> {
        let mut env = inherited.clone();
        env.extend(self.env.clone());
        env.extend(self.secret_env.clone());
        env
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
        variables.insert(name.clone(), value.clone());
    }
    Ok(variables)
}
