//! berth runs one background dev instance per worktree.

pub mod containment;
mod error;
mod identity;

pub use error::Error;
pub use identity::identity_for_root;
