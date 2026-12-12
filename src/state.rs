//! What an instance saves about the components that it started, and the
//! settings that it saves.

use std::path::Path;

use serde_json::json;

use crate::Error;
use crate::component::Data;

/// The saved state of an instance: for each component that `up` or `restart`
/// started and that nothing has stopped since, what the component's start
/// hook returned and the restart value that the component had at that start.
///
/// The file holds `{"components": {NAME: {"state": ..., "restart_value":
/// ...}}}`.
#[derive(Default)]
pub(crate) struct State {
    components: serde_json::Map<String, Data>,
}

impl State {
    /// Reads the state in `file`. An absent file holds no component.
    pub fn load(file: &Path) -> Result<State, Error> {
        let Some(data) = load(file)? else { return Ok(State::default()) };
        let records = data.get("components").and_then(Data::as_object);
        match records {
            Some(records) if records.values().all(Data::is_object) => {
                Ok(State { components: records.clone() })
            }
            _ => Err(Error::new(format!(
                "{} does not hold the state of an instance: correct the file or delete it",
                file.display()
            ))),
        }
    }

    /// The state as the data that the state file holds.
    pub fn to_data(&self) -> Data {
        json!({ "components": self.components })
    }

    /// What the start hook of the component `name` last returned, or null
    /// for a component that the state does not hold.
    pub fn of(&self, name: &str) -> Data {
        self.components.get(name).and_then(|record| record.get("state")).cloned().unwrap_or(Data::Null)
    }

    /// The context of a hook of the component `name` in a command whose
    /// settings are `settings`: the settings, and the component's state.
    pub fn context(&self, name: &str, settings: &Data) -> Data {
        json!({ "settings": settings, "state": self.of(name) })
    }

    /// The context of the stop hook of the component `name`: its context,
    /// and `down`, whether `berth down` is removing the instance.
    pub fn stop_context(&self, name: &str, settings: &Data, down: bool) -> Data {
        let mut context = self.context(name, settings);
        context["down"] = json!(down);
        context
    }

    /// The restart value that the component `name` had when it last started.
    pub fn restart_value(&self, name: &str) -> Option<&Data> {
        self.components.get(name).and_then(|record| record.get("restart_value"))
    }

    /// The names of the components that the state holds.
    pub fn names(&self) -> impl Iterator<Item = &String> {
        self.components.keys()
    }

    /// Records a start of the component `name`.
    pub fn started(&mut self, name: &str, state: Data, restart_value: Data) {
        self.components
            .insert(name.to_string(), json!({ "state": state, "restart_value": restart_value }));
    }

    /// Records that the component `name` is stopped.
    pub fn stopped(&mut self, name: &str) {
        self.components.remove(name);
    }
}

/// The file that holds the state of the instance whose directory is
/// `instance_dir`.
pub(crate) fn file_in(instance_dir: &Path) -> std::path::PathBuf {
    instance_dir.join("state.json")
}

/// Reads the JSON value in `file`, or `None` when there is no such file.
pub(crate) fn load(file: &Path) -> Result<Option<Data>, Error> {
    let Some(text) = crate::files::read_if_present(file)? else { return Ok(None) };
    serde_json::from_str(&text)
        .map(Some)
        .map_err(|e| {
            Error::new(format!("{} is not JSON ({e}): correct the file or delete it", file.display()))
        })
}
