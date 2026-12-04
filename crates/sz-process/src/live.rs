//! A running process, read with `ReadProcessMemory`.
//!
//! Only reading: the process is opened with `PROCESS_VM_READ` and
//! `PROCESS_QUERY_INFORMATION`, threads with `THREAD_QUERY_INFORMATION`;
//! nothing in the process is changed. Writing is [`Writer`](crate::Writer).
//!
//! This file and `write.rs` are the ones of the project that may use `unsafe`:
//! every `WinAPI` call is unsafe in Rust. Each block is a single call whose
//! arguments are checked right before it.

#![allow(unsafe_code)]

use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use std::sync::Arc;

use windows_sys::Wdk::System::Threading::{NtQueryInformationThread, ThreadBasicInformation};
use windows_sys::Win32::Foundation::{
    CloseHandle, FILETIME, GetLastError, HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, MODULEENTRY32W, Module32FirstW, Module32NextW, PROCESSENTRY32W,
    Process32FirstW, Process32NextW, TH32CS_SNAPMODULE, TH32CS_SNAPMODULE32, TH32CS_SNAPPROCESS,
    TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
};
use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_FREE, MEM_PRIVATE, MEM_RESERVE, MEMORY_BASIC_INFORMATION, PAGE_EXECUTE,
    PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE, PAGE_EXECUTE_WRITECOPY, PAGE_GUARD, PAGE_NOACCESS,
    VirtualQueryEx,
};
use windows_sys::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, OpenThread, PROCESS_QUERY_INFORMATION, PROCESS_VM_READ,
    THREAD_QUERY_INFORMATION,
};

use crate::dump::sections;
use crate::{Error, Memory, Result, Section};

/// Highest user-mode address of a 64-bit process.
const USER_END: u64 = 0x7fff_ffff_0000;

/// A running process, opened for reading.
pub struct Process {
    pid: u32,
    handle: Arc<Handle>,
}

/// A module of a process: where it is loaded and the file it was loaded from.
pub struct LiveModule {
    handle: Arc<Handle>,
    base: u64,
    size: u32,
    pub path: PathBuf,
}

/// A range of the address space with one state and protection (`VirtualQueryEx`).
#[derive(Clone, Copy, Debug)]
pub struct Region {
    pub base: u64,
    pub size: u64,
    /// Start of the allocation this region belongs to.
    pub allocation_base: u64,
    state: u32,
    protect: u32,
    kind: u32,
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
        let handle = unsafe { OpenProcess(PROCESS_VM_READ | PROCESS_QUERY_INFORMATION, 0, pid) };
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

    /// When the process was started (`FILETIME`): with the pid, it names one run
    /// of the game, since Windows reuses pids.
    ///
    /// # Errors
    ///
    /// The process times cannot be queried.
    pub fn created(&self) -> Result<u64> {
        created(&self.handle)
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
                    base: entry.modBaseAddr as u64,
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

    /// Read `length` bytes at `address`.
    ///
    /// # Errors
    ///
    /// Some of the bytes are not mapped or not readable.
    pub fn read(&self, address: u64, length: usize) -> Result<Vec<u8>> {
        read_memory(&self.handle, address, length)
    }

    /// The region that contains `address`, or `None` past the user address space.
    #[must_use]
    pub fn region_at(&self, address: u64) -> Option<Region> {
        let mut info: MEMORY_BASIC_INFORMATION =
            // SAFETY: a plain C struct for which all zero bytes are valid.
            unsafe { std::mem::zeroed() };

        // SAFETY: valid process handle and a buffer of the size passed.
        let written = unsafe {
            VirtualQueryEx(
                self.handle.0,
                address as *const _,
                &raw mut info,
                size_of::<MEMORY_BASIC_INFORMATION>(),
            )
        };
        if written == 0 {
            return None;
        }

        Some(Region {
            base: info.BaseAddress as u64,
            size: info.RegionSize as u64,
            allocation_base: info.AllocationBase as u64,
            state: info.State,
            protect: info.Protect,
            kind: info.Type,
        })
    }

    /// Reserved and committed regions between `start` and `end`, in address order.
    #[must_use]
    pub fn regions(&self, start: u64, end: u64) -> Vec<Region> {
        let end = end.min(USER_END);
        let mut regions = Vec::new();

        let mut address = start;
        while address < end {
            let Some(region) = self.region_at(address) else {
                break;
            };
            if region.state != MEM_FREE {
                regions.push(region);
            }
            address = region.end();
        }
        regions
    }

    /// Thread environment block (TEB) addresses of the process's threads.
    ///
    /// Threads that end or cannot be opened while the list is read are skipped.
    ///
    /// # Errors
    ///
    /// The thread list cannot be read.
    pub fn thread_environments(&self) -> Result<Vec<u64>> {
        let snapshot = Snapshot::new(TH32CS_SNAPTHREAD, 0)?;
        let mut entry = THREADENTRY32 {
            dwSize: struct_size::<THREADENTRY32>(),
            // SAFETY: a plain C struct for which all zero bytes are valid.
            ..unsafe { std::mem::zeroed() }
        };

        let mut tebs = Vec::new();

        // SAFETY: valid snapshot handle and an entry with dwSize set.
        let mut more = unsafe { Thread32First(snapshot.0, &raw mut entry) } != 0;
        while more {
            if entry.th32OwnerProcessID == self.pid
                && let Some(teb) = thread_environment(entry.th32ThreadID)
            {
                tebs.push(teb);
            }
            // SAFETY: as above.
            more = unsafe { Thread32Next(snapshot.0, &raw mut entry) } != 0;
        }
        Ok(tebs)
    }
}

impl LiveModule {
    /// Address the module is loaded at.
    #[must_use]
    pub fn base(&self) -> u64 {
        self.base
    }

    /// Size of the loaded image in bytes.
    #[must_use]
    pub fn size(&self) -> u32 {
        self.size
    }

    /// Section table, read from the headers in memory.
    ///
    /// # Errors
    ///
    /// The headers cannot be read or are not a PE header.
    pub fn sections(&self) -> Result<Vec<Section>> {
        let headers = read_memory(&self.handle, self.base, 0x1000)?;
        sections(&headers).ok_or_else(|| Error::NotPe(self.path.display().to_string()))
    }
}

impl Memory for LiveModule {
    fn read(&self, rva: u32, length: usize) -> Result<Vec<u8>> {
        let inside =
            u64::from(rva) + u64::try_from(length).unwrap_or(u64::MAX) <= u64::from(self.size);
        if !inside {
            return Err(Error::OutsideModule { rva, length });
        }
        read_memory(&self.handle, self.base + u64::from(rva), length)
    }
}

impl Region {
    #[must_use]
    pub fn end(&self) -> u64 {
        self.base + self.size
    }

    /// Committed and readable: neither `PAGE_NOACCESS` nor a guard page.
    #[must_use]
    pub fn is_readable(&self) -> bool {
        self.state == MEM_COMMIT
            && self.protect != 0
            && self.protect & (PAGE_NOACCESS | PAGE_GUARD) == 0
    }

    /// Committed code: some execute right, no guard page.
    #[must_use]
    pub fn is_executable(&self) -> bool {
        let execute =
            PAGE_EXECUTE | PAGE_EXECUTE_READ | PAGE_EXECUTE_READWRITE | PAGE_EXECUTE_WRITECOPY;
        self.is_readable() && self.protect & execute != 0
    }

    /// Address space set aside but not backed by memory yet.
    #[must_use]
    pub fn is_reserved(&self) -> bool {
        self.state == MEM_RESERVE
    }

    /// Memory of the process itself, neither an image nor a mapped file.
    #[must_use]
    pub fn is_private(&self) -> bool {
        self.kind == MEM_PRIVATE
    }
}

fn read_memory(handle: &Handle, address: u64, length: usize) -> Result<Vec<u8>> {
    let unreadable = Error::Unreadable { address, length };
    let Ok(start) = usize::try_from(address) else {
        return Err(unreadable);
    };

    let mut buffer = vec![0u8; length];
    let mut read = 0usize;

    // SAFETY: the buffer has `length` bytes; Windows checks the address range itself.
    let ok = unsafe {
        ReadProcessMemory(
            handle.0,
            start as *const _,
            buffer.as_mut_ptr().cast(),
            length,
            &raw mut read,
        )
    } != 0;

    if !ok || read != length {
        return Err(unreadable);
    }
    Ok(buffer)
}

/// TEB address of one thread, or `None` when it cannot be queried.
fn thread_environment(thread: u32) -> Option<u64> {
    // SAFETY: OpenThread takes plain values and returns null on failure.
    let handle = unsafe { OpenThread(THREAD_QUERY_INFORMATION, 0, thread) };
    if handle.is_null() {
        return None;
    }
    let handle = Handle(handle);

    // THREAD_BASIC_INFORMATION: exit status, TEB address, client id (2 words),
    // affinity mask, priorities. windows-sys does not declare it.
    let mut info = [0usize; 6];

    // SAFETY: valid thread handle and a buffer of the size passed.
    let status = unsafe {
        NtQueryInformationThread(
            handle.0,
            ThreadBasicInformation,
            info.as_mut_ptr().cast(),
            struct_size::<[usize; 6]>(),
            std::ptr::null_mut(),
        )
    };

    (status == 0 && info[1] != 0).then_some(info[1] as u64)
}

// ---------------------------------------------------------------- handles

pub(crate) struct Handle(pub(crate) HANDLE);

// SAFETY: a process handle may be used from any thread.
unsafe impl Send for Handle {}
// SAFETY: ReadProcessMemory on one handle from several threads is allowed.
unsafe impl Sync for Handle {}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: the handle came from OpenProcess or OpenThread and is closed once.
        unsafe { CloseHandle(self.0) };
    }
}

struct Snapshot(HANDLE);

impl Snapshot {
    fn new(flags: u32, pid: u32) -> Result<Self> {
        // SAFETY: plain values; returns INVALID_HANDLE_VALUE on failure.
        let handle = unsafe { CreateToolhelp32Snapshot(flags, pid) };
        if handle == INVALID_HANDLE_VALUE {
            return Err(last_error("cannot list processes, modules or threads"));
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

/// Start time of the process behind `handle`, see [`Process::created`].
pub(crate) fn created(handle: &Handle) -> Result<u64> {
    let empty = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let [mut created, mut exited, mut kernel, mut user] = [empty; 4];
    // SAFETY: a valid process handle and four FILETIME out parameters.
    let ok = unsafe {
        GetProcessTimes(
            handle.0,
            &raw mut created,
            &raw mut exited,
            &raw mut kernel,
            &raw mut user,
        )
    } != 0;
    if !ok {
        return Err(last_error("cannot query the process times"));
    }
    Ok(u64::from(created.dwHighDateTime) << 32 | u64::from(created.dwLowDateTime))
}

pub(crate) fn last_error(what: &str) -> Error {
    // SAFETY: GetLastError has no arguments.
    let code = unsafe { GetLastError() };
    Error::Windows(format!("{what}: Windows error {code}"))
}
