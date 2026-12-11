//! The options of `up` that an instance saves, and the layers that they
//! resolve from.

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::json;

use crate::Error;
use crate::component::Data;

/// The saved options of `up` from one source: the command line, the
/// instance's saved options, the user's default options, or the defaults that
/// the option specifications declare. A one-run option is never part of a layer, so
/// it cannot be saved.
///
/// A name is on at most one of the two lists.
#[derive(Clone, Default, PartialEq, Eq)]
pub(crate) struct Layer {
    /// Each `--with` name with its version, when the option gave one.
    pub with: Vec<(String, Option<String>)>,
    /// The `--without` names.
    pub without: Vec<String>,
    /// The value of each option that a component adds, by the option's name.
    pub values: BTreeMap<String, String>,
}

impl Layer {
    /// Takes one value of `--with`: `NAME` or `NAME:VERSION`. The entry takes
    /// the place of an earlier entry for the name on either list.
    pub fn add_with(&mut self, value: &str) -> Result<(), Error> {
        let (name, version) = match value.split_once(':') {
            Some((name, version)) => (name, Some(version)),
            None => (value, None),
        };
        if name.is_empty() || version == Some("") {
            return Err(Error::new(format!(
                "--with {value}: the value must be NAME or NAME:VERSION"
            )));
        }
        self.put_with(name, version);
        Ok(())
    }

    fn put_with(&mut self, name: &str, version: Option<&str>) {
        self.forget(name);
        self.with.push((name.to_string(), version.map(str::to_string)));
    }

    /// Takes one value of `--without`: a name. The name comes off the
    /// `--with` list.
    pub fn add_without(&mut self, name: &str) {
        self.forget(name);
        self.without.push(name.to_string());
    }

    fn forget(&mut self, name: &str) {
        self.with.retain(|(earlier, _)| earlier != name);
        self.without.retain(|earlier| earlier != name);
    }

    /// This layer with `higher` laid over it: for each name, and for each
    /// option, what `higher` says holds, and this layer holds where `higher`
    /// says nothing.
    pub fn under(&self, higher: &Layer) -> Layer {
        let mut merged = self.clone();
        for (name, version) in &higher.with {
            merged.put_with(name, version.as_deref());
        }
        for name in &higher.without {
            merged.add_without(name);
        }
        merged.values.extend(higher.values.clone());
        merged
    }

    /// The part of this layer that still holds under `higher`: what this
    /// layer says about each name, and each option, that `higher` says
    /// nothing about.
    pub fn kept_under(&self, higher: &Layer) -> Layer {
        let named = |name: &String| {
            higher.with.iter().any(|(other, _)| other == name) || higher.without.contains(name)
        };
        Layer {
            with: self.with.iter().filter(|(name, _)| !named(name)).cloned().collect(),
            without: self.without.iter().filter(|name| !named(name)).cloned().collect(),
            values: self
                .values
                .iter()
                .filter(|(name, _)| !higher.values.contains_key(*name))
                .map(|(name, value)| (name.clone(), value.clone()))
                .collect(),
        }
    }

    /// The layer as the command-line options that give it, one text for
    /// each option with its value.
    pub fn arguments(&self) -> Vec<String> {
        let with = self.with.iter().map(|(name, version)| match version {
            Some(version) => format!("--with {name}:{version}"),
            None => format!("--with {name}"),
        });
        let without = self.without.iter().map(|name| format!("--without {name}"));
        let values = self.values.iter().map(|(name, value)| format!("--{name} {value}"));
        with.chain(without).chain(values).collect()
    }

    /// The layer as plain data, the form that hooks receive and that the
    /// saved options file holds: a record with `with`, `without`, and one
    /// field for each option that a component adds, named as the option is.
    pub fn to_data(&self) -> Data {
        let with: Vec<Data> = self
            .with
            .iter()
            .map(|(name, version)| match version {
                Some(version) => json!({ "name": name, "version": version }),
                None => json!({ "name": name }),
            })
            .collect();
        let mut data = json!({ "with": with, "without": self.without });
        for (name, value) in &self.values {
            data[name] = json!(value);
        }
        data
    }

    /// Reads a layer from the form that `to_data` gives. `None` when `data`
    /// does not have that form.
    fn from_data(data: &Data) -> Option<Layer> {
        let mut layer = Layer::default();
        for (key, value) in data.as_object()? {
            match key.as_str() {
                "with" => {
                    for entry in value.as_array()? {
                        let name = entry.get("name")?.as_str()?;
                        let version = match entry.get("version") {
                            Some(version) => Some(version.as_str()?),
                            None => None,
                        };
                        layer.put_with(name, version);
                    }
                }
                "without" => {
                    for name in value.as_array()? {
                        layer.add_without(name.as_str()?);
                    }
                }
                _ => {
                    layer.values.insert(key.clone(), value.as_str()?.to_string());
                }
            }
        }
        Some(layer)
    }

    /// Reads the saved options in `file`. An absent file holds no options.
    pub fn load(file: &Path) -> Result<Layer, Error> {
        let text = match std::fs::read_to_string(file) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Layer::default()),
            Err(e) => return Err(Error::new(format!("cannot read {}: {e}", file.display()))),
        };
        serde_json::from_str(&text).ok().as_ref().and_then(Layer::from_data).ok_or_else(|| {
            Error::new(format!(
                "{} does not hold saved options: correct the file or delete it",
                file.display()
            ))
        })
    }

    /// Writes the layer to `file` as the saved options.
    pub fn save(&self, file: &Path) -> Result<(), Error> {
        std::fs::write(file, format!("{:#}\n", self.to_data()))
            .map_err(|e| Error::new(format!("cannot write {}: {e}", file.display())))
    }
}

/// The names of the options that berth itself has, or will have. A component
/// cannot add an option with one of these names.
const CORE: &[&str] = &[
    "root", "help", "with", "without", "wait", "timeout", "memory-limit", "json", "tail", "follow",
];

/// An option that a component adds to the command line of `up`, given as
/// `--NAME VALUE` and saved with the instance's other options.
///
/// In a description, an option specification is a record:
///
/// - `name`, text, required: the option without its dashes. Lowercase
///   letters, digits, and hyphens, starting with a letter.
/// - `value`, text: what `--help` calls the value. `VALUE` when absent.
/// - `default`, text: the value when no layer gives the option. When absent,
///   the options have no field for an option that no layer gives.
/// - `help`, text: one line for `--help`.
#[derive(Clone)]
pub(crate) struct Spec {
    pub name: String,
    pub value: String,
    pub default: Option<String>,
    pub help: Option<String>,
}

impl Spec {
    /// Reads the `options` field of the component `component`. An error
    /// names the component and the field.
    pub fn list(component: &str, field: &Data) -> Result<Vec<Spec>, Error> {
        let fail = |problem: String| {
            Err(Error::new(format!("component {component}: the field \"options\": {problem}")))
        };
        let mut specs: Vec<Spec> = Vec::new();
        for record in field.as_array().into_iter().flatten() {
            let Some(Data::String(name)) = record.get("name") else {
                return fail(format!("the option specification {record} has no \"name\" that is text"));
            };
            let mut spec =
                Spec { name: name.clone(), value: "VALUE".to_string(), default: None, help: None };
            for (key, value) in record.as_object().into_iter().flatten() {
                let Data::String(text) = value else {
                    return fail(format!("\"{key}\" of the option \"{name}\" must be text, and it is {value}"));
                };
                match key.as_str() {
                    "name" => {}
                    "value" => spec.value = text.clone(),
                    "default" => spec.default = Some(text.clone()),
                    "help" => spec.help = Some(text.clone()),
                    _ => {
                        return fail(format!(
                            "the option \"{name}\" has the unknown field \"{key}\" (the fields are: \
                             name, value, default, help)"
                        ));
                    }
                }
            }
            let mut letters = name.chars();
            let well_formed = letters.next().is_some_and(|first| first.is_ascii_lowercase())
                && letters.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
            if !well_formed {
                return fail(format!(
                    "the option name \"{name}\" must be lowercase letters, digits, and hyphens, \
                     and start with a letter"
                ));
            }
            if CORE.contains(&name.as_str()) {
                return fail(format!("berth has an option --{name} of its own"));
            }
            if specs.iter().any(|earlier| &earlier.name == name) {
                return fail(format!("two options have the name \"{name}\""));
            }
            specs.push(spec);
        }
        Ok(specs)
    }
}

/// The layer of the defaults that `specs` declare.
pub(crate) fn declared(specs: &[&Spec]) -> Layer {
    let mut layer = Layer::default();
    for spec in specs {
        if let Some(default) = &spec.default {
            layer.values.insert(spec.name.clone(), default.clone());
        }
    }
    layer
}
