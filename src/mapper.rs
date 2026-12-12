//! The user's port mapper: a description with one function that chooses the
//! number of a port, or has no opinion.

use std::path::{Path, PathBuf};

use crate::component::{Component, Data, Description, Field, Hook, Kind};
use crate::options::Spec;
use crate::{Error, lua};

/// Every field that the description of a port mapper may have.
///
/// - `port`, a function, required. It is asked about each declared port of
///   each component that is on, before the configure hooks. From Lua it takes
///   the settings, the component's name, and the port's label. It returns
///   the port's number, a whole number from 1 to 65535, or nothing for "no
///   opinion".
/// - `options`, a list of option specifications, as a component has.
const FIELDS: &[(&str, Kind)] = &[("port", Kind::Function), ("options", Kind::Options)];

/// What an error message calls the description of a port mapper.
const OWNER: &str = "the port mapper";

/// A port mapper that passed its check.
pub(crate) struct UserMapper {
    /// The file that defines the mapper.
    pub file: PathBuf,
    /// Takes a record with `settings`, `component`, and `label`.
    pub port: Hook,
    pub options: Vec<Spec>,
}

impl UserMapper {
    /// Loads the mapper file `file` for the worktree at `root`, which is
    /// `None` when the command runs in no worktree, and checks the file's
    /// description. In the file, `require` loads the modules of the
    /// directory `modules`. An error does not name the file: the caller adds
    /// the name.
    pub fn load(file: &Path, root: Option<&Path>, modules: &Path) -> Result<UserMapper, Error> {
        UserMapper::check(file, &lua::load_mapper(file, root, modules)?)
    }

    fn check(file: &Path, description: &Description) -> Result<UserMapper, Error> {
        description.check_fields(OWNER, FIELDS)?;
        let Some(port) = description.hook_field("port") else {
            return Err(Error::new(format!("{OWNER} has no \"port\" field")));
        };
        let options = match description.get("options") {
            Some(Field::Data(field)) => Spec::list(OWNER, field)?,
            _ => Vec::new(),
        };
        Ok(UserMapper { file: file.to_path_buf(), port, options })
    }

    /// Fails when the mapper adds an option that one of `components` adds.
    pub fn check_options<'a>(
        &self,
        components: impl Iterator<Item = &'a Component>,
    ) -> Result<(), Error> {
        for component in components {
            let same = |spec: &&Spec| component.options.iter().any(|other| other.name == spec.name);
            if let Some(spec) = self.options.iter().find(same) {
                return Err(Error::new(format!(
                    "{OWNER}: the field \"options\": the component {} already adds the option --{}",
                    component.name, spec.name
                )));
            }
        }
        Ok(())
    }

    /// What the saved ports record as the source of a port that this mapper
    /// chose.
    pub fn source(&self) -> String {
        format!("mapper {}", self.file.display())
    }

    /// What an error message calls this mapper.
    pub fn name(&self) -> String {
        format!("{OWNER} {}", self.file.display())
    }

    /// Reads `answer`, what the function of the mapper returned for the port
    /// `label` of the component `component`: the number, or `None` for "no
    /// opinion", which is nothing. Fails for any other value that is not a
    /// whole number from 1 to 65535.
    pub fn answer(&self, answer: &Data, component: &str, label: &str) -> Result<Option<u16>, Error> {
        if answer.is_null() {
            return Ok(None);
        }
        // Lua holds the result of a division as a float, also when the
        // result is a whole number.
        let whole = match answer.as_f64() {
            Some(number) if number.fract() == 0.0 && (1.0..=65535.0).contains(&number) => {
                Some(number as u16)
            }
            _ => None,
        };
        match whole {
            Some(port) => Ok(Some(port)),
            None => Err(Error::new(format!(
                "{} gave {answer} for the port \"{label}\" of the component {component}, and a \
                 port must be a whole number from 1 to 65535",
                self.name()
            ))),
        }
    }
}
