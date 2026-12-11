use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use sha2::{Digest, Sha256};

/// Returns the identity of the instance of the worktree at `root`: the
/// directory's name, with each character outside ASCII letters, digits, `.`,
/// `_`, and `-` replaced by `_`, then `-`, then the first 8 hex digits of the
/// SHA-256 of the path.
///
/// `root` must be absolute. Two paths that name one directory in different
/// ways give different identities, so pass the canonical path.
pub fn identity_for_root(root: &Path) -> String {
    let name: String = root
        .file_name()
        .map(|name| name.to_string_lossy())
        .unwrap_or_default()
        .chars()
        .map(|c| match c {
            'a'..='z' | 'A'..='Z' | '0'..='9' | '.' | '_' | '-' => c,
            _ => '_',
        })
        .collect();
    let digest = Sha256::digest(root.as_os_str().as_bytes());
    let hash: String = digest[..4].iter().map(|b| format!("{b:02x}")).collect();
    format!("{name}-{hash}")
}
