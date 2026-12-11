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

    /// Writes the state to `file`.
    pub fn save(&self, file: &Path) -> Result<(), Error> {
        save(file, &json!({ "components": self.components }))
    }

    /// What the start hook of the component `name` last returned, or null
    /// for a component that the state does not hold.
    pub fn of(&self, name: &str) -> Data {
        self.components.get(name).and_then(|record| record.get("state")).cloned().unwrap_or(Data::Null)
    }

    /// The restart value that the component `name` had when it last started.
    pub fn restart_value(&self, name: &str) -> Option<&Data> {
        self.components.get(name).and_then(|record| record.get("restart_value"))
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

/// Reads the JSON value in `file`, or `None` when there is no such file.
pub(crate) fn load(file: &Path) -> Result<Option<Data>, Error> {
    let text = match std::fs::read_to_string(file) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(Error::new(format!("cannot read {}: {e}", file.display()))),
    };
    serde_json::from_str(&text)
        .map(Some)
        .map_err(|e| {
            Error::new(format!("{} is not JSON ({e}): correct the file or delete it", file.display()))
        })
}

/// Writes `data` to `file` as JSON.
pub(crate) fn save(file: &Path, data: &Data) -> Result<(), Error> {
    std::fs::write(file, format!("{data:#}\n"))
        .map_err(|e| Error::new(format!("cannot write {}: {e}", file.display())))
}
