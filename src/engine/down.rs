//! `down`, and what `stop` and `down` share.

use serde_json::json;

use super::Instance;
use crate::Error;
use crate::component::Data;

impl Instance<'_> {
    /// The settings for the hooks of a command that runs no configure hook:
    /// the settings that the last `up` or `restart` saved. Without saved
    /// settings, they hold only the root, the instance directory, the
    /// identity, and empty options.
    pub(super) fn saved_settings(&self) -> Result<Data, Error> {
        Ok(self.prior_settings()?.unwrap_or_else(|| self.settings(json!({}))))
    }
}
