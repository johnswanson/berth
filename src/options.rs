//! The options of `up` that an instance saves, and the layers that they
//! resolve from.

use std::path::Path;

use serde_json::json;

use crate::Error;
use crate::component::Data;

/// The saved options of `up` from one source: the command line, or the
/// instance's saved options. A one-run option is never part of a layer, so
/// it cannot be saved.
///
/// A name is on at most one of the two lists.
#[derive(Clone, Default, PartialEq, Eq)]
pub(crate) struct Layer {
    /// Each `--with` name with its version, when the option gave one.
    pub with: Vec<(String, Option<String>)>,
    /// The `--without` names.
    pub without: Vec<String>,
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
        with.chain(without).collect()
    }

    /// The layer as plain data: the form that hooks receive and that the
    /// saved options file holds.
    pub fn to_data(&self) -> Data {
        let with: Vec<Data> = self
            .with
            .iter()
            .map(|(name, version)| match version {
                Some(version) => json!({ "name": name, "version": version }),
                None => json!({ "name": name }),
            })
            .collect();
        json!({ "with": with, "without": self.without })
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
                _ => return None,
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
