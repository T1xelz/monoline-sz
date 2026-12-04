//! Loading a DLL into a running process: `LoadLibraryW` on a thread created in it.
//!
//! Used for our own code inside the game (native/jvm-bridge, the probe DLL).
//! kernel32.dll sits at the same address in every process of a session, so
//! the address of `LoadLibraryW` here is its address in the game too.

#![allow(unsafe_code)]

use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::time::Duration;

use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
use windows_sys::Win32::System::Diagnostics::Debug::WriteProcessMemory;
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAllocEx, VirtualFreeEx,
};
use windows_sys::Win32::System::Threading::{
    CreateRemoteThread, OpenProcess, PROCESS_CREATE_THREAD, PROCESS_QUERY_INFORMATION,
    PROCESS_VM_OPERATION, PROCESS_VM_READ, PROCESS_VM_WRITE, WaitForSingleObject,
};

use crate::live::{Handle, last_error};
use crate::{Error, Result};

/// Run `LoadLibraryW(path)` in the process `pid` and wait until it returns,
/// `DllMain` included. `path` must be absolute: the game resolves it, not we.
///
/// Whether the DLL loaded is not told here: the thread's exit code holds only
/// the low half of the module address. Look for the module with
/// [`Process::module`](crate::Process::module).
///
/// # Errors
///
/// The process cannot be opened, the path cannot be written into it, or the
/// loader thread does not finish within `timeout`.
pub fn load_library(pid: u32, path: &Path, timeout: Duration) -> Result<()> {
    if !path.is_absolute() {
        return Err(Error::Windows(format!(
            "{} is not an absolute path",
            path.display()
        )));
    }
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let bytes = wide.len() * 2;

    // SAFETY: OpenProcess takes plain values and returns null on failure.
    let process = unsafe {
        OpenProcess(
            PROCESS_CREATE_THREAD
                | PROCESS_QUERY_INFORMATION
                | PROCESS_VM_OPERATION
                | PROCESS_VM_WRITE
                | PROCESS_VM_READ,
            0,
            pid,
        )
    };
    if process.is_null() {
        return Err(last_error(&format!(
            "cannot open process {pid} to load a DLL"
        )));
    }
    let process = Handle(process);

    // SAFETY: a valid process handle; null address lets Windows choose.
    let remote = unsafe {
        VirtualAllocEx(
            process.0,
            std::ptr::null(),
            bytes,
            MEM_COMMIT | MEM_RESERVE,
            PAGE_READWRITE,
        )
    };
    if remote.is_null() {
        return Err(last_error("cannot allocate the DLL path in the game"));
    }

    let result = write_and_run(&process, remote, &wide, timeout);

    // The path is freed only after the thread has finished with it; on a
    // timeout the few bytes stay in the game rather than be freed under it.
    if !matches!(result, Err(Error::Windows(ref text)) if text.starts_with(TIMEOUT)) {
        // SAFETY: `remote` came from VirtualAllocEx in this process.
        unsafe { VirtualFreeEx(process.0, remote, 0, MEM_RELEASE) };
    }
    result
}

const TIMEOUT: &str = "the loader thread did not finish";

fn write_and_run(
    process: &Handle,
    remote: *mut core::ffi::c_void,
    wide: &[u16],
    timeout: Duration,
) -> Result<()> {
    let mut written = 0usize;
    // SAFETY: the buffer has `wide.len() * 2` bytes, `remote` that many allocated.
    let ok = unsafe {
        WriteProcessMemory(
            process.0,
            remote,
            wide.as_ptr().cast(),
            wide.len() * 2,
            &raw mut written,
        )
    } != 0;
    if !ok || written != wide.len() * 2 {
        return Err(last_error("cannot write the DLL path into the game"));
    }

    let kernel32: Vec<u16> = "kernel32.dll\0".encode_utf16().collect();
    // SAFETY: a null-terminated name; kernel32 is loaded in every process.
    let module = unsafe { GetModuleHandleW(kernel32.as_ptr()) };
    // SAFETY: a valid module handle and a null-terminated name.
    let load = unsafe { GetProcAddress(module, c"LoadLibraryW".as_ptr().cast()) }
        .ok_or_else(|| last_error("LoadLibraryW not found in kernel32.dll"))?;

    // SAFETY: LoadLibraryW has the thread start signature on x64 (one pointer
    // argument, a pointer-sized result), and `remote` holds its argument.
    let thread = unsafe {
        CreateRemoteThread(
            process.0,
            std::ptr::null(),
            0,
            Some(std::mem::transmute::<
                unsafe extern "system" fn() -> isize,
                unsafe extern "system" fn(*mut core::ffi::c_void) -> u32,
            >(load)),
            remote,
            0,
            std::ptr::null_mut(),
        )
    };
    if thread.is_null() {
        return Err(last_error("cannot start the loader thread in the game"));
    }
    let thread = Handle(thread);

    let millis = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX);
    // SAFETY: a valid thread handle.
    if unsafe { WaitForSingleObject(thread.0, millis) } != WAIT_OBJECT_0 {
        return Err(Error::Windows(format!(
            "{TIMEOUT} in {} s",
            timeout.as_secs()
        )));
    }

    Ok(())
}
