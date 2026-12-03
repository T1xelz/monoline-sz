//! Writing new code over old in the game's memory, so that a failure leaves
//! no method half patched.
//!
//! Every change is checked before the first write and again right before its
//! own: the method is not compiled, its code is where it was, the bytes are
//! the expected ones. Each write is read back. When one fails, the changes
//! already written are put back, a byte at a time only where the bytes are
//! still this patch's or the old ones. This is not one atomic operation of the
//! VM: a thread can run a method while it is written, so patch methods that
//! are not running.

use crate::{Error, Result};

/// The memory of the game, as the writing needs it.
pub trait Target {
    /// # Errors
    ///
    /// The bytes cannot be read.
    fn read(&self, address: u64, length: usize) -> Result<Vec<u8>>;

    /// # Errors
    ///
    /// Not every byte is written.
    fn write(&self, address: u64, bytes: &[u8]) -> Result<()>;

    /// Why the code of `method` at `address` must not be written now, for
    /// example the method is compiled or its code moved; `None` when it may.
    ///
    /// # Errors
    ///
    /// The method cannot be read.
    fn hold(&self, method: u64, address: u64) -> Result<Option<String>>;
}

/// The code of one method: `from` at `address` becomes `to`.
pub struct Change<'c> {
    /// Name and descriptor, for messages.
    pub what: String,
    pub method: u64,
    pub address: u64,
    pub from: &'c [u8],
    pub to: &'c [u8],
}

/// Write every change, or none: what was written is put back on a failure.
///
/// # Errors
///
/// A change is not ready, or a write fails; the message says whether the
/// rollback worked.
pub fn write_changes(target: &impl Target, changes: &[Change]) -> Result<()> {
    for change in changes {
        ready(target, change)?;
    }
    for (at, change) in changes.iter().enumerate() {
        if let Err(error) = ready(target, change) {
            return Err(rollback(target, &changes[..at], &error));
        }
        let written = target
            .write(change.address, change.to)
            .and_then(|()| read_back(target, change.address, change.to, &change.what));
        if let Err(error) = written {
            return Err(rollback(target, &changes[..=at], &error));
        }
    }
    Ok(())
}

fn ready(target: &impl Target, change: &Change) -> Result<()> {
    if let Some(reason) = target.hold(change.method, change.address)? {
        return Err(Error::Refused(format!("{}: {reason}", change.what)));
    }
    if target.read(change.address, change.from.len())? != change.from {
        return Err(Error::Refused(format!(
            "{}: the code in memory is not the expected one",
            change.what
        )));
    }
    Ok(())
}

fn read_back(target: &impl Target, address: u64, bytes: &[u8], what: &str) -> Result<()> {
    if target.read(address, bytes.len())? == bytes {
        Ok(())
    } else {
        Err(Error::Refused(format!(
            "{what}: the code read back is not what was written"
        )))
    }
}

/// Put back `touched`, last first, and say how it went.
fn rollback(target: &impl Target, touched: &[Change], cause: &Error) -> Error {
    for change in touched.iter().rev() {
        if let Err(error) = undo(target, change) {
            return Error::Refused(format!(
                "{cause}; rollback failed: {error}; the game may hold part of the change"
            ));
        }
    }
    if touched.is_empty() {
        Error::Refused(format!("{cause}; nothing was written"))
    } else {
        Error::Refused(format!("{cause}; what was written is put back"))
    }
}

fn undo(target: &impl Target, change: &Change) -> Result<()> {
    let now = target.read(change.address, change.from.len())?;
    if now == change.from {
        return Ok(());
    }
    let ours = now
        .iter()
        .zip(change.from.iter().zip(change.to))
        .all(|(byte, (from, to))| byte == from || byte == to);
    if !ours {
        return Err(Error::Refused(format!(
            "{}: the code was changed by someone else",
            change.what
        )));
    }
    target.write(change.address, change.from)?;
    read_back(target, change.address, change.from, &change.what)
}

#[cfg(test)]
mod tests;
