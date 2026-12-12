//! `down`, and what `stop` and `down` share.

use std::io::Write;

use serde_json::json;

use super::{Instance, STOP_GRACE, all_in_order, print};
use crate::{Error, record};
use crate::component::{Component, Data};
use crate::state::State;

impl Instance<'_> {
    /// The settings for the hooks of a command that runs no configure hook:
    /// the settings that the last `up` or `restart` saved. Without saved
    /// settings, they hold only the root, the instance directory, the
    /// identity, and empty options.
    pub(super) fn saved_or_bare_settings(&self) -> Result<Data, Error> {
        Ok(self.saved_settings()?.unwrap_or_else(|| self.bare_settings(json!({}))))
    }

    /// Stops the instance: calls the stop hook of each of `components`, in
    /// reverse order, and then stops every process of the instance. `down`
    /// is what each context says about whether `down` is removing the
    /// instance. A hook gets the saved settings and the saved state of its
    /// component; a saved file that cannot be read counts as absent, so that
    /// it keeps nothing from stopping. A hook that fails does not keep the
    /// rest from stopping: the first failure is returned at the end.
    pub(super) fn stop_all(&self, components: &[Component], down: bool) -> Result<(), Error> {
        self.read_saved_ports();
        let settings = self.saved_or_bare_settings().unwrap_or_else(|_| self.bare_settings(json!({})));
        let state = State::load(&self.state_file()).unwrap_or_default();
        let mut failure = None;
        for component in all_in_order(components)?.into_iter().rev() {
            let context = state.stop_context(&component.name, &settings, down);
            if let Some(stop) = &component.stop
                && let Err(error) = self.call(stop, &context)
            {
                failure.get_or_insert(error);
            }
        }
        self.containment.stop(&self.identity, None, STOP_GRACE)?;
        failure.map_or(Ok(()), Err)
    }

    /// Removes the instance: stops it as [`Instance::stop_all`] does, with
    /// each stop hook told that `down` is removing the instance, then removes
    /// the memory limit, deletes the instance directory, and removes the
    /// instance from the record of instances. When a stop hook fails, the
    /// directory and the record are kept, so that the next `down` gives the
    /// hooks the saved settings and state again.
    pub(super) fn down(&self, components: &[Component], out: &mut dyn Write) -> Result<(), Error> {
        self.stop_all(components, true)?;
        self.containment.limit_memory(&self.identity, None)?;
        match std::fs::remove_dir_all(&self.dir) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                return Err(Error::new(format!("cannot delete {}: {e}", self.dir.display())));
            }
            _ => {}
        }
        record::remove(&self.identity, self.env)?;
        print(out, &format!("removed {}: deleted {}\n", self.identity, self.dir.display()))
    }
}
