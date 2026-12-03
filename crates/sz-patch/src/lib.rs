//! Patch method bodies of a class loaded in the game, from an edited class
//! file. See `docs/live.md`, "Правка (3e)".
//!
//! - `plan.rs`: what to write, checked against the class in memory.
//! - `compare.rs`: method bodies compared as the JVM runs them.

mod compare;
mod plan;

pub use plan::{MethodPlan, Plan, Request, Status, Write, plan};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The patch cannot be made; the message says why.
    #[error("{0}")]
    Refused(String),

    #[error(transparent)]
    Jvm(#[from] sz_jvm::Error),

    #[error(transparent)]
    Archive(#[from] sz_archive::Error),
}

pub type Result<T> = std::result::Result<T, Error>;
