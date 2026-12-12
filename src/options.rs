//! The options of `up` that an instance saves, and the sets that they
//! resolve from.

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::json;

use crate::Error;
use crate::component::Data;

/// The saved options of `up` from one source: the command line, the
/// instance's saved options, the user's default options, or the defaults that
/// the option specifications declare. A one-run option is never part of a set, so
/// it cannot be saved.
///
/// A name is on at most one of the two lists.
#[derive(Clone, Default, PartialEq, Eq)]
pub(crate) struct OptionSet {
    /// Each `--with` name with its version, when the option gave one.
    pub with: Vec<(String, Option<String>)>,
    /// The `--without` names.
    pub without: Vec<String>,
    /// The value of each option that a component adds, by the option's name.
    pub values: BTreeMap<String, String>,
}

impl OptionSet {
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

    /// This set with `higher` laid over it: for each name, and for each
    /// option, what `higher` says holds, and this set holds where `higher`
    /// says nothing.
    pub fn under(&self, higher: &OptionSet) -> OptionSet {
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

    /// The part of this set that still holds under `higher`: what this
    /// set says about each name, and each option, that `higher` says
    /// nothing about.
    pub fn kept_under(&self, higher: &OptionSet) -> OptionSet {
        let named = |name: &String| {
            higher.with.iter().any(|(other, _)| other == name) || higher.without.contains(name)
        };
        OptionSet {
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

    /// The set as the command-line options that give it, one text for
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

    /// The set as plain data, the form that hooks receive and that the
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

    /// Reads a set from the form that `to_data` gives. `None` when `data`
    /// does not have that form.
    fn from_data(data: &Data) -> Option<OptionSet> {
        let mut set = OptionSet::default();
        for (key, value) in data.as_object()? {
            match key.as_str() {
                "with" => {
                    for entry in value.as_array()? {
                        let name = entry.get("name")?.as_str()?;
                        let version = match entry.get("version") {
                            Some(version) => Some(version.as_str()?),
                            None => None,
                        };
                        set.put_with(name, version);
                    }
                }
                "without" => {
                    for name in value.as_array()? {
                        set.add_without(name.as_str()?);
                    }
                }
                _ => {
                    set.values.insert(key.clone(), value.as_str()?.to_string());
                }
            }
        }
        Some(set)
    }

    /// Reads the saved options in `file`. An absent file holds no options.
    pub fn load(file: &Path) -> Result<OptionSet, Error> {
        let Some(text) = crate::files::read_if_present(file)? else { return Ok(OptionSet::default()) };
        serde_json::from_str(&text).ok().as_ref().and_then(OptionSet::from_data).ok_or_else(|| {
            Error::new(format!(
                "{} does not hold saved options: correct the file or delete it",
                file.display()
            ))
        })
    }
}

/// An option that a component adds to the command line of `up`, given as
/// `--NAME VALUE` and saved with the instance's other options.
///
/// In a description, an option specification is a record:
///
/// - `name`, text, required: the option without its dashes. Lowercase
///   letters, digits, and hyphens, starting with a letter.
/// - `value`, text: what `--help` calls the value. `VALUE` when absent.
/// - `default`, text: the value when no set gives the option. When absent,
///   the options have no field for an option that no set gives.
/// - `help`, text: one line for `--help`.
/// - `choices`, a list of texts with at least one entry: the values that
///   the option accepts. When absent, the option accepts every value.
#[derive(Clone)]
pub(crate) struct Spec {
    pub name: String,
    pub value: String,
    pub default: Option<String>,
    pub help: Option<String>,
    pub choices: Option<Vec<String>>,
}

impl Spec {
    /// Reads the `options` field of a description. `owner` says whose
    /// description it is: an error names the owner and the field.
    pub fn list(owner: &str, field: &Data) -> Result<Vec<Spec>, Error> {
        let fail = |problem: String| {
            Err(Error::new(format!("{owner}: the field \"options\": {problem}")))
        };
        let mut specs: Vec<Spec> = Vec::new();
        for record in field.as_array().into_iter().flatten() {
            let Some(Data::String(name)) = record.get("name") else {
                return fail(format!("the option specification {record} has no \"name\" that is text"));
            };
            let mut spec = Spec {
                name: name.clone(),
                value: "VALUE".to_string(),
                default: None,
                help: None,
                choices: None,
            };
            for (key, value) in record.as_object().into_iter().flatten() {
                if key == "choices" {
                    let texts = value.as_array().filter(|entries| !entries.is_empty()).and_then(|entries| {
                        entries.iter().map(|entry| entry.as_str().map(str::to_string)).collect()
                    });
                    let Some(texts) = texts else {
                        return fail(format!(
                            "\"choices\" of the option \"{name}\" must be a list of texts with at \
                             least one entry, and it is {value}"
                        ));
                    };
                    spec.choices = Some(texts);
                    continue;
                }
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
                             name, value, default, help, choices)"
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
            if crate::cli::is_core_option(name) {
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

/// The set of the defaults that `specs` declare.
pub(crate) fn declared_defaults(specs: &[&Spec]) -> OptionSet {
    let mut set = OptionSet::default();
    for spec in specs {
        if let Some(default) = &spec.default {
            set.values.insert(spec.name.clone(), default.clone());
        }
    }
    set
}

/// Fails when `options` hold, for an option of `specs` that has choices, a
/// value that is not among them. The error names the option, the value, and
/// the choices.
pub(crate) fn check_choices(specs: &[&Spec], options: &OptionSet) -> Result<(), Error> {
    for spec in specs {
        let (Some(choices), Some(value)) = (&spec.choices, options.values.get(&spec.name)) else {
            continue;
        };
        if !choices.contains(value) {
            return Err(Error::new(format!(
                "--{} {value}: the value must be {}",
                spec.name,
                one_of(choices)
            )));
        }
    }
    Ok(())
}

/// `choices` as the words of a sentence: `a`, `a or b`, or `a, b, or c`.
fn one_of(choices: &[String]) -> String {
    match choices {
        [only] => only.clone(),
        [first, second] => format!("{first} or {second}"),
        [rest @ .., last] => format!("{}, or {last}", rest.join(", ")),
        [] => String::new(),
    }
}
