//! Writing to a running process with `WriteProcessMemory`.
//!
//! A [`Writer`] is opened apart from [`Process`](crate::Process), with
//! `PROCESS_VM_WRITE`, `PROCESS_VM_OPERATION` and the start time only, so
//! code that reads cannot write by mistake. What to write and the checks around it are the
//! caller's (`sz-patch`).

#![allow(unsafe_code)]

use windows_sys::Win32::System::Diagnostics::Debug::WriteProcessMemory;
use windows_sys::Win32::System::Memory::{PAGE_PROTECTION_FLAGS, PAGE_READWRITE, VirtualProtectEx};
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_VM_OPERATION, PROCESS_VM_WRITE,
};

use crate::live::{Handle, created, last_error};
use crate::{Error, Result};

/// A running process, opened for writing.
pub struct Writer {
    pid: u32,
    handle: Handle,
}

impl Writer {
    /// Open the process `pid` for writing.
    ///
    /// # Errors
    ///
    /// The process does not exist or access is denied.
    pub fn open(pid: u32) -> Result<Self> {
        // SAFETY: OpenProcess takes plain values and returns null on failure.
        let handle = unsafe {
            OpenProcess(
                PROCESS_VM_WRITE | PROCESS_VM_OPERATION | PROCESS_QUERY_LIMITED_INFORMATION,
                0,
                pid,
            )
        };
        if handle.is_null() {
            return Err(last_error(&format!(
                "cannot open process {pid} for writing"
            )));
        }
        Ok(Self {
            pid,
            handle: Handle(handle),
        })
    }

    #[must_use]
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// When the process was started: compared with [`Process::created`](crate::Process::created),
    /// it tells that the writer and the reader opened the same run of the game.
    ///
    /// # Errors
    ///
    /// The process times cannot be queried.
    pub fn created(&self) -> Result<u64> {
        created(&self.handle)
    }

    /// Write `bytes` at `address`. The pages are made writable for the write
    /// and get their protection back after it.
    ///
    /// # Errors
    ///
    /// The protection cannot be changed or restored, or not every byte is written.
    pub fn write(&self, address: u64, bytes: &[u8]) -> Result<()> {
        let start = usize::try_from(address)
            .map_err(|_| Error::Windows(format!("address {address:#x} is too large")))?
            as *const core::ffi::c_void;
        let mut old: PAGE_PROTECTION_FLAGS = 0;
        // SAFETY: a valid process handle; Windows checks the range itself.
        let ok = unsafe {
            VirtualProtectEx(
                self.handle.0,
                start,
                bytes.len(),
                PAGE_READWRITE,
                &raw mut old,
            )
        } != 0;
        if !ok {
            return Err(last_error(&format!(
                "cannot make {} bytes at {address:#x} writable",
                bytes.len()
            )));
        }

        let mut written = 0usize;
        // SAFETY: the buffer has `bytes.len()` bytes; Windows checks the target range.
        let ok = unsafe {
            WriteProcessMemory(
                self.handle.0,
                start,
                bytes.as_ptr().cast(),
                bytes.len(),
                &raw mut written,
            )
        } != 0;
        let failed = (!ok).then(|| last_error(&format!("cannot write at {address:#x}")));

        let mut ignored: PAGE_PROTECTION_FLAGS = 0;
        // SAFETY: as above; the protection the range had before.
        let restored =
            unsafe { VirtualProtectEx(self.handle.0, start, bytes.len(), old, &raw mut ignored) }
                != 0;

        if let Some(error) = failed {
            return Err(error);
        }
        if written != bytes.len() {
            return Err(Error::Windows(format!(
                "{written} of {} bytes written at {address:#x}",
                bytes.len()
            )));
        }
        if !restored {
            return Err(last_error(&format!(
                "cannot restore the protection at {address:#x}"
            )));
        }
        Ok(())
    }
}
