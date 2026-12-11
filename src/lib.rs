//! berth runs one background dev instance per worktree.

pub mod containment;
mod engine;
mod error;
mod identity;
mod worktree;

pub use engine::{Component, Invocation, USAGE, run};
pub use error::Error;
pub use identity::identity_for_root;
pub use worktree::find_worktree_root;
