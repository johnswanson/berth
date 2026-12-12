//! Reading and replacing the files that berth keeps.

use std::ffi::OsString;
use std::fs::{OpenOptions, Permissions};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;

use crate::Error;

/// Reads the text of `file`, or `None` when there is no such file.
pub(crate) fn read_if_present(file: &Path) -> Result<Option<String>, Error> {
    match std::fs::read_to_string(file) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(Error::new(format!("cannot read {}: {e}", file.display()))),
    }
}

/// Puts `content` in place of the content of `file` in one step, so that no
/// reader sees half of a file. The content is first written to `partial`, a
/// file beside `file`. Only the owner can read `partial`; the file gets the
/// permissions `mode` before it takes its place.
pub(crate) fn replace(file: &Path, partial: &Path, content: &str, mode: u32) -> std::io::Result<()> {
    let write = || {
        // One that an earlier run left would keep the new one from being
        // created.
        let _ = std::fs::remove_file(partial);
        let mut created = OpenOptions::new().write(true).create_new(true).mode(0o600).open(partial)?;
        created.write_all(content.as_bytes())?;
        created.set_permissions(Permissions::from_mode(mode))?;
        std::fs::rename(partial, file)
    };
    write().inspect_err(|_| {
        let _ = std::fs::remove_file(partial);
    })
}

/// Puts `content` in place of the content of `file` in one step, through a
/// temporary file in the same directory, so that no reader sees half of a
/// file. No temporary file remains, whether the write succeeds or fails. An
/// existing file keeps its permissions, and a new one gets the mode 644. A
/// link stays a link: the file that it names is the one replaced.
pub(crate) fn write(file: &Path, content: &str) -> Result<(), Error> {
    let target = file.canonicalize().unwrap_or_else(|_| file.to_path_buf());
    let write = || {
        let name = target.file_name().ok_or_else(|| std::io::Error::other("the path names no file"))?;
        // The process id keeps two berth commands that write the file at
        // one time from sharing a temporary file.
        let mut partial = OsString::from(".");
        partial.push(name);
        partial.push(format!(".berth-partial-{}", std::process::id()));
        let mode = std::fs::metadata(&target).map_or(0o644, |data| data.permissions().mode() & 0o7777);
        replace(&target, &target.with_file_name(partial), content, mode)
    };
    write().map_err(|e| Error::new(format!("cannot write {}: {e}", file.display())))
}

/// Whether `file` may exist: false only when it is known not to. A file
/// that cannot be looked at may exist, so that reading it reports why.
pub(crate) fn may_exist(file: &Path) -> bool {
    !matches!(file.try_exists(), Ok(false))
}
