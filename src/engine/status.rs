//! `status`: what the instance is, as text for a person or as JSON.

use std::io::Write;

use serde_json::json;

use super::{Instance, all_in_order, print, ready_said_by};
use crate::Error;
use crate::component::{Component, Data, RunState};
use crate::layer::Kind;
use crate::layers;
use crate::options::Layer;
use crate::state::State;

impl Instance<'_> {
    /// Prints the status of the instance: as text, or, when `as_json`, as the
    /// one JSON object that [`Instance::report`] builds.
    pub(super) fn status(
        &self,
        components: &[Component],
        as_json: bool,
        out: &mut dyn Write,
    ) -> Result<(), Error> {
        let report = self.report(components)?;
        let text = if as_json {
            format!("{report:#}\n")
        } else {
            let ordered: Vec<&str> =
                all_in_order(components)?.iter().map(|component| component.name.as_str()).collect();
            let layer_lines = self.layers.iter().map(|layer| {
                let file = layers::shown(&layer.config_file, self.env);
                match &layer.kind {
                    Kind::Project(name) => format!("layer project {name}: {file}\n"),
                    kind => format!("layer {}: {file}\n", kind.name()),
                }
            });
            let layer_lines = match self.layers {
                [] => "layers: none\n".to_string(),
                _ => layer_lines.collect(),
            };
            text_of(&report, &layer_lines, &ordered)
        };
        // A status hook supplies some of the text.
        print(out, &self.environment.borrow().redact(&text))
    }

    /// The status of the instance, which `status --json` prints as it is:
    ///
    /// ```json
    /// {
    ///   "identity": "app-1a2b3c4d",
    ///   "root": "/work/app",
    ///   "instance_dir": "/work/app/.berth",
    ///   "layers": [
    ///     {"kind": "repository", "name": null, "config_file": "/work/app/berth.toml"},
    ///     {"kind": "project", "name": "app", "config_file": "/home/ada/.config/berth/projects/app/config.toml"}
    ///   ],
    ///   "components": {
    ///     "web": {
    ///       "on": true,
    ///       "state": "running",
    ///       "ready": true,
    ///       "ports": {"http": {"port": 20000, "source": "assigned", "in_use": true}},
    ///       "log": "/work/app/.berth/logs/web.log",
    ///       "extra": {"url": "http://localhost:20000/"}
    ///     }
    ///   },
    ///   "ports": {"web": {"http": {"port": 20000, "source": "assigned", "in_use": true}}},
    ///   "processes": [{"pid": 4242, "component": "web"}]
    /// }
    /// ```
    ///
    /// - `layers` has the configuration layers that apply to the worktree,
    ///   from the least to the most personal. `kind` is `repository`, `user`,
    ///   or `project`, and `name` is the name of a project, or null.
    /// - `components` has every component that does more than configure, by
    ///   name. `on` is whether the component is on for the saved options:
    ///   whether an `up` without options runs it. A component that is off
    ///   and has never run has `on` false and the state `stopped`. `state`
    ///   is `running` or `stopped`. `ready` is whether a running
    ///   component is ready; when the component's ready hook failed, `ready`
    ///   is false and `ready_error` holds the hook's message. `ports` are the
    ///   component's entries of the top-level `ports`. `log` is the
    ///   component's log file, or null for a component with a logs hook.
    ///   `extra` holds the fields that the component's status hook returned
    ///   beside `state`.
    /// - `ports` has every port that the instance has given out, by component
    ///   and then by label, also for a component that is off. `source` is
    ///   `assigned` or the name of what chose the number. `in_use` is whether
    ///   the last `up` used the port.
    /// - `processes` has every process that belongs to the instance: what
    ///   `stop` kills. `component` is null when the component is not known.
    fn report(&self, components: &[Component]) -> Result<Data, Error> {
        self.read_saved_ports();
        let members = self.containment.members(&self.identity)?;
        let with_processes: Vec<String> =
            members.iter().filter_map(|member| member.component.clone()).collect();
        let settings = self.saved_or_bare_settings()?;
        let state = State::load(&self.state_file())?;
        let ports = self.ports.borrow().ports().to_data();
        let on = self.select(components, &Layer::load(&self.options_file())?)?.on;

        let mut records = serde_json::Map::new();
        for component in all_in_order(components)? {
            if component.only_configures() {
                continue;
            }
            let name = &component.name;
            let context = state.context(name, &settings);
            let said = match &component.status {
                Some(hook) => self.call(hook, &context)?,
                None => Data::Null,
            };
            let running = self.is_running_as(component, &said, &with_processes)?;
            let mut record = json!({
                "on": on.iter().any(|on| on.name == *name),
                "state": RunState::of(running).name(),
                "ready": running,
                "ports": ports.get(name).cloned().unwrap_or_else(|| json!({})),
                "log": match component.logs {
                    Some(_) => Data::Null,
                    None => json!(self.log_file(name)),
                },
                "extra": extra_fields(&said),
            });
            if running && let Some(ready) = &component.ready {
                match self.call(ready, &context) {
                    Ok(said) => record["ready"] = json!(ready_said_by(name, &said)?),
                    Err(error) => {
                        record["ready"] = json!(false);
                        record["ready_error"] = json!(error.to_string());
                    }
                }
            }
            records.insert(name.clone(), record);
        }
        let processes: Vec<Data> = members
            .iter()
            .map(|member| json!({ "pid": member.pid, "component": member.component }))
            .collect();
        let layers: Vec<Data> = self
            .layers
            .iter()
            .map(|layer| {
                let name = match &layer.kind {
                    Kind::Project(name) => Some(name),
                    _ => None,
                };
                json!({ "kind": layer.kind.name(), "name": name, "config_file": layer.config_file })
            })
            .collect();
        Ok(json!({
            "identity": self.identity,
            "root": self.root,
            "instance_dir": self.dir,
            "layers": layers,
            "components": records,
            "ports": ports,
            "processes": processes,
        }))
    }
}

/// The fields of `said`, what a status hook returned, beside `state`.
fn extra_fields(said: &Data) -> Data {
    let mut fields = said.as_object().cloned().unwrap_or_default();
    fields.remove("state");
    Data::Object(fields)
}

/// `value` as a person reads it: a text bare, and other data as JSON.
fn shown(value: &Data) -> String {
    match value {
        Data::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// The report of [`Instance::report`] as text, with `layer_lines`, the lines
/// of the layers that apply, and with the components in the order of
/// `ordered`, their names. A component that is off is left out
/// unless it runs; one line stands for the components when all are left out.
fn text_of(report: &Data, layer_lines: &str, ordered: &[&str]) -> String {
    let mut text = format!(
        "instance {}\ndirectory {}\n{layer_lines}",
        shown(&report["identity"]),
        shown(&report["instance_dir"])
    );
    let mut listed = 0;
    for name in ordered {
        let Some(record) = report["components"].get(name) else { continue };
        let on = record["on"] == true;
        let running = RunState::said_by(record) == Some(RunState::Running);
        if !on && !running {
            continue;
        }
        let state = match (running, record["ready"] == true) {
            (false, _) => RunState::Stopped.name().to_string(),
            (true, true) => "running, ready".to_string(),
            (true, false) => match record.get("ready_error") {
                Some(error) => format!("running, not ready: {}", shown(error)),
                None => "running, not ready".to_string(),
            },
        };
        let off = if on { "" } else { " (off: the next up stops it)" };
        listed += 1;
        text += &format!("{name}: {state}{off}\n");
        for (label, given) in record["ports"].as_object().into_iter().flatten() {
            let unused = if given["in_use"] == true { "" } else { ", not in use" };
            text += &format!(
                "  port {label}: {} ({}{unused})\n",
                given["port"],
                shown(&given["source"])
            );
        }
        match &record["log"] {
            Data::Null => text += &format!("  log: berth logs {name}\n"),
            log => text += &format!("  log: {}\n", shown(log)),
        }
        for (field, value) in record["extra"].as_object().into_iter().flatten() {
            text += &format!("  {field}: {}\n", shown(value));
        }
    }
    if listed == 0 && report["components"].as_object().is_some_and(|records| !records.is_empty()) {
        text += "every component is off\n";
    }
    let processes = report["processes"].as_array().map(Vec::as_slice).unwrap_or_default();
    if processes.is_empty() {
        return text + "processes: none\n";
    }
    text += "processes:\n";
    for process in processes {
        let component = match &process["component"] {
            Data::Null => "(no component)".to_string(),
            component => shown(component),
        };
        text += &format!("  {} {component}\n", process["pid"]);
    }
    text
}
