//! A module loaded in a running process, read with `ReadProcessMemory`.
//!
//! Only reading: the process is opened with `PROCESS_VM_READ` and
//! `PROCESS_QUERY_LIMITED_INFORMATION`, nothing in it is changed.
//!
//! This is the one file of the project that may use `unsafe`: every `WinAPI` call
//! is unsafe in Rust. Each block is a single call whose arguments are checked
//! right before it.

#![allow(unsafe_code)]

use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use std::sync::Arc;

use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, MODULEENTRY32W, Module32FirstW, Module32NextW, PROCESSENTRY32W,
    Process32FirstW, Process32NextW, TH32CS_SNAPMODULE, TH32CS_SNAPMODULE32, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_VM_READ,
};

use crate::{Error, Memory, Result};

/// A running process, opened for reading.
pub struct Process {
    pid: u32,
    handle: Arc<Handle>,
}

/// A module of a process: where it is loaded and the file it was loaded from.
pub struct LiveModule {
    handle: Arc<Handle>,
    base: usize,
    size: u32,
    pub path: PathBuf,
}

impl Process {
    /// Open the one process whose executable is `name`, for example `stalzonew.exe`.
    ///
    /// # Errors
    ///
    /// No process or several processes have that name, or it cannot be opened.
    pub fn find(name: &str) -> Result<Self> {
        let mut found = Vec::new();

        let snapshot = Snapshot::new(TH32CS_SNAPPROCESS, 0)?;
        let mut entry = PROCESSENTRY32W {
            dwSize: struct_size::<PROCESSENTRY32W>(),
            // SAFETY: a plain C struct for which all zero bytes are valid.
            ..unsafe { std::mem::zeroed() }
        };

        // SAFETY: valid snapshot handle and an entry with dwSize set.
        let mut more = unsafe { Process32FirstW(snapshot.0, &raw mut entry) } != 0;
        while more {
            if text(&entry.szExeFile).eq_ignore_ascii_case(name) {
                found.push(entry.th32ProcessID);
            }
            // SAFETY: as above.
            more = unsafe { Process32NextW(snapshot.0, &raw mut entry) } != 0;
        }

        match found.as_slice() {
            [pid] => Self::open(*pid),
            [] => Err(Error::NoProcess(name.to_owned())),
            pids => Err(Error::Windows(format!(
                "several processes named {name}: {pids:?}, pass a pid"
            ))),
        }
    }

    /// Open a process by id for reading.
    ///
    /// # Errors
    ///
    /// The process does not exist or access is denied.
    pub fn open(pid: u32) -> Result<Self> {
        // SAFETY: OpenProcess takes plain values and returns null on failure.
        let handle =
            unsafe { OpenProcess(PROCESS_VM_READ | PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if handle.is_null() {
            return Err(last_error(&format!("cannot open process {pid}")));
        }

        Ok(Self {
            pid,
            handle: Arc::new(Handle(handle)),
        })
    }

    #[must_use]
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// A loaded module by file name, for example `jvm.dll`.
    ///
    /// # Errors
    ///
    /// The module is not loaded or the module list cannot be read.
    pub fn module(&self, name: &str) -> Result<LiveModule> {
        let snapshot = Snapshot::new(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, self.pid)?;
        let mut entry = MODULEENTRY32W {
            dwSize: struct_size::<MODULEENTRY32W>(),
            // SAFETY: a plain C struct for which all zero bytes are valid.
            ..unsafe { std::mem::zeroed() }
        };

        // SAFETY: valid snapshot handle and an entry with dwSize set.
        let mut more = unsafe { Module32FirstW(snapshot.0, &raw mut entry) } != 0;
        while more {
            if text(&entry.szModule).eq_ignore_ascii_case(name) {
                return Ok(LiveModule {
                    handle: Arc::clone(&self.handle),
                    base: entry.modBaseAddr as usize,
                    size: entry.modBaseSize,
                    path: PathBuf::from(text(&entry.szExePath)),
                });
            }
            // SAFETY: as above.
            more = unsafe { Module32NextW(snapshot.0, &raw mut entry) } != 0;
        }

        Err(Error::Windows(format!(
            "{name} is not loaded in process {}",
            self.pid
        )))
    }
}

impl Memory for LiveModule {
    fn read(&self, rva: u32, length: usize) -> Result<Vec<u8>> {
        let inside =
            u64::from(rva) + u64::try_from(length).unwrap_or(u64::MAX) <= u64::from(self.size);
        if !inside {
            return Err(Error::OutsideModule { rva, length });
        }

        let mut buffer = vec![0u8; length];
        let mut read = 0usize;
        let address = self.base + usize::try_from(rva).expect("u32 fits in usize");

        // SAFETY: the buffer has `length` bytes; the address range was checked against the module.
        let ok = unsafe {
            ReadProcessMemory(
                self.handle.0,
                address as *const _,
                buffer.as_mut_ptr().cast(),
                length,
                &raw mut read,
            )
        } != 0;

        if !ok || read != length {
            return Err(last_error(&format!(
                "cannot read {length} bytes at {rva:#x}"
            )));
        }
        Ok(buffer)
    }
}

// ---------------------------------------------------------------- handles

struct Handle(HANDLE);

// SAFETY: a process handle may be used from any thread.
unsafe impl Send for Handle {}
// SAFETY: ReadProcessMemory on one handle from several threads is allowed.
unsafe impl Sync for Handle {}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: the handle came from OpenProcess and is closed once.
        unsafe { CloseHandle(self.0) };
    }
}

struct Snapshot(HANDLE);

impl Snapshot {
    fn new(flags: u32, pid: u32) -> Result<Self> {
        // SAFETY: plain values; returns INVALID_HANDLE_VALUE on failure.
        let handle = unsafe { CreateToolhelp32Snapshot(flags, pid) };
        if handle == INVALID_HANDLE_VALUE {
            return Err(last_error("cannot list processes or modules"));
        }
        Ok(Self(handle))
    }
}

impl Drop for Snapshot {
    fn drop(&mut self) {
        // SAFETY: the handle came from CreateToolhelp32Snapshot and is closed once.
        unsafe { CloseHandle(self.0) };
    }
}

/// `dwSize` of a Windows struct: a few hundred bytes, so it always fits.
fn struct_size<T>() -> u32 {
    u32::try_from(size_of::<T>()).unwrap_or(u32::MAX)
}

/// A zero-terminated UTF-16 buffer as text.
fn text(buffer: &[u16]) -> String {
    let end = buffer
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(buffer.len());
    OsString::from_wide(&buffer[..end])
        .to_string_lossy()
        .into_owned()
}

fn last_error(what: &str) -> Error {
    // SAFETY: GetLastError has no arguments.
    let code = unsafe { GetLastError() };
    Error::Windows(format!("{what}: Windows error {code}"))
}
