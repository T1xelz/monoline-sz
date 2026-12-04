//! Read the memory of the game: the running process or a saved dump of `jvm.dll`.
//!
//! - [`Memory`]: "N bytes at this offset from the start of `jvm.dll`". Both a
//!   saved dump ([`dump`]) and the module in a running process ([`live`]) answer
//!   it, so code that takes tables from `jvm.dll` does not know where the bytes
//!   come from.
//! - [`Process`]: the whole address space of a running process, read only:
//!   bytes at any address, memory regions, thread environment blocks.
//! - [`Writer`]: writing to a running process, opened apart from reading.
//! - [`load_library`]: loading our own DLL into a running process.
//! - [`Client`]: which version of the game a folder or a process is.

pub mod client;
pub mod dump;
mod exports;
pub mod live;
mod load;
mod write;

pub use client::Client;
pub use dump::{Dump, Section};
pub use exports::exports;
pub use live::{LiveModule, Process, Region};
pub use load::load_library;
pub use write::Writer;

/// Bytes of `jvm.dll` by offset from its start (relative virtual address).
pub trait Memory {
    /// Read `length` bytes at `rva`.
    ///
    /// # Errors
    ///
    /// Some of the bytes are not in the module or cannot be read.
    fn read(&self, rva: u32, length: usize) -> Result<Vec<u8>>;
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("cannot read {path}: {source}")]
    Io {
        path: std::path::PathBuf,
        source: std::io::Error,
    },

    #[error("{0} is not a PE file")]
    NotPe(String),

    #[error("{length} bytes at {rva:#x} are outside the module")]
    OutsideModule { rva: u32, length: usize },

    #[error("{length} bytes at {address:#x} cannot be read")]
    Unreadable { address: u64, length: usize },

    #[error("no process named {0}")]
    NoProcess(String),

    #[error("{0}")]
    Windows(String),
}

pub type Result<T> = std::result::Result<T, Error>;
