"""ctypes bindings for the Win32 calls used by szdeob.runtime. Read-only process access."""
import ctypes as C
from ctypes import wintypes as W

k32 = C.WinDLL("kernel32", use_last_error=True)
ntdll = C.WinDLL("ntdll")
advapi32 = C.WinDLL("advapi32", use_last_error=True)

PROCESS_VM_READ = 0x0010
PROCESS_QUERY_INFORMATION = 0x0400
PROCESS_QUERY_LIMITED_INFORMATION = 0x1000
THREAD_QUERY_INFORMATION = 0x0040

TH32CS_SNAPPROCESS = 0x02
TH32CS_SNAPTHREAD = 0x04
TH32CS_SNAPMODULE = 0x08
TH32CS_SNAPMODULE32 = 0x10
INVALID_HANDLE_VALUE = C.c_void_p(-1).value

MEM_COMMIT = 0x1000
MEM_FREE = 0x10000
MEM_RESERVE = 0x2000
MEM_IMAGE = 0x1000000
MEM_MAPPED = 0x40000
MEM_PRIVATE = 0x20000

PAGE_NOACCESS = 0x01
PAGE_GUARD = 0x100
_PROT = {0x01: "---", 0x02: "r--", 0x04: "rw-", 0x08: "rwc",
         0x10: "--x", 0x20: "r-x", 0x40: "rwx", 0x80: "rwxc"}


def prot_str(p):
    s = _PROT.get(p & 0xFF, "???")
    return s + ("G" if p & PAGE_GUARD else "")


class PROCESSENTRY32W(C.Structure):
    _fields_ = [("dwSize", W.DWORD), ("cntUsage", W.DWORD),
                ("th32ProcessID", W.DWORD), ("th32DefaultHeapID", C.c_size_t),
                ("th32ModuleID", W.DWORD), ("cntThreads", W.DWORD),
                ("th32ParentProcessID", W.DWORD), ("pcPriClassBase", W.LONG),
                ("dwFlags", W.DWORD), ("szExeFile", W.WCHAR * 260)]


class MODULEENTRY32W(C.Structure):
    _fields_ = [("dwSize", W.DWORD), ("th32ModuleID", W.DWORD),
                ("th32ProcessID", W.DWORD), ("GlblcntUsage", W.DWORD),
                ("ProccntUsage", W.DWORD), ("modBaseAddr", C.c_void_p),
                ("modBaseSize", W.DWORD), ("hModule", C.c_void_p),
                ("szModule", W.WCHAR * 256), ("szExePath", W.WCHAR * 260)]


class THREADENTRY32(C.Structure):
    _fields_ = [("dwSize", W.DWORD), ("cntUsage", W.DWORD),
                ("th32ThreadID", W.DWORD), ("th32OwnerProcessID", W.DWORD),
                ("tpBasePri", W.LONG), ("tpDeltaPri", W.LONG),
                ("dwFlags", W.DWORD)]


class MEMORY_BASIC_INFORMATION(C.Structure):
    _fields_ = [("BaseAddress", C.c_void_p), ("AllocationBase", C.c_void_p),
                ("AllocationProtect", W.DWORD), ("PartitionId", W.WORD),
                ("RegionSize", C.c_size_t), ("State", W.DWORD),
                ("Protect", W.DWORD), ("Type", W.DWORD)]


class LUID(C.Structure):
    _fields_ = [("LowPart", W.DWORD), ("HighPart", W.LONG)]


class TOKEN_PRIVILEGES(C.Structure):
    _fields_ = [("PrivilegeCount", W.DWORD), ("Luid", LUID),
                ("Attributes", W.DWORD)]


def _sig(fn, res, *args):
    fn.restype = res
    fn.argtypes = args


H = C.c_void_p
_sig(k32.OpenProcess, H, W.DWORD, W.BOOL, W.DWORD)
_sig(k32.OpenThread, H, W.DWORD, W.BOOL, W.DWORD)
_sig(k32.CloseHandle, W.BOOL, H)
_sig(k32.GetCurrentProcess, H)
_sig(k32.ReadProcessMemory, W.BOOL, H, C.c_void_p, C.c_void_p, C.c_size_t,
     C.POINTER(C.c_size_t))
_sig(k32.VirtualQueryEx, C.c_size_t, H, C.c_void_p,
     C.POINTER(MEMORY_BASIC_INFORMATION), C.c_size_t)
_sig(k32.CreateToolhelp32Snapshot, H, W.DWORD, W.DWORD)
_sig(k32.Process32FirstW, W.BOOL, H, C.POINTER(PROCESSENTRY32W))
_sig(k32.Process32NextW, W.BOOL, H, C.POINTER(PROCESSENTRY32W))
_sig(k32.Module32FirstW, W.BOOL, H, C.POINTER(MODULEENTRY32W))
_sig(k32.Module32NextW, W.BOOL, H, C.POINTER(MODULEENTRY32W))
_sig(k32.Thread32First, W.BOOL, H, C.POINTER(THREADENTRY32))
_sig(k32.Thread32Next, W.BOOL, H, C.POINTER(THREADENTRY32))
_sig(k32.IsWow64Process, W.BOOL, H, C.POINTER(W.BOOL))
_sig(k32.QueryFullProcessImageNameW, W.BOOL, H, W.DWORD, W.LPWSTR,
     C.POINTER(W.DWORD))
_sig(k32.K32GetMappedFileNameW, W.DWORD, H, C.c_void_p, W.LPWSTR, W.DWORD)
_sig(ntdll.NtQueryInformationThread, C.c_long, H, C.c_int, C.c_void_p,
     C.c_ulong, C.c_void_p)
_sig(advapi32.OpenProcessToken, W.BOOL, H, W.DWORD, C.POINTER(H))
_sig(advapi32.LookupPrivilegeValueW, W.BOOL, W.LPCWSTR, W.LPCWSTR,
     C.POINTER(LUID))
_sig(advapi32.AdjustTokenPrivileges, W.BOOL, H, W.BOOL,
     C.POINTER(TOKEN_PRIVILEGES), W.DWORD, C.c_void_p, C.c_void_p)


def enable_debug_privilege():
    """Try to enable SeDebugPrivilege for this process. True on success."""
    tok = H()
    if not advapi32.OpenProcessToken(k32.GetCurrentProcess(), 0x28, C.byref(tok)):
        return False
    try:
        tp = TOKEN_PRIVILEGES(1, LUID(), 2)
        if not advapi32.LookupPrivilegeValueW(None, "SeDebugPrivilege",
                                              C.byref(tp.Luid)):
            return False
        C.set_last_error(0)
        advapi32.AdjustTokenPrivileges(tok, False, C.byref(tp), 0, None, None)
        return C.get_last_error() == 0
    finally:
        k32.CloseHandle(tok)


def _snapshot(flags, pid=0):
    for _ in range(10):
        h = k32.CreateToolhelp32Snapshot(flags, pid)
        if h and h != INVALID_HANDLE_VALUE:
            return h
        if C.get_last_error() != 24:  # ERROR_BAD_LENGTH: retry
            break
    raise C.WinError(C.get_last_error())


def _walk(flags, pid, entry_type, first, nxt):
    h = _snapshot(flags, pid)
    try:
        e = entry_type()
        e.dwSize = C.sizeof(e)
        ok = first(h, C.byref(e))
        while ok:
            yield e
            ok = nxt(h, C.byref(e))
    finally:
        k32.CloseHandle(h)


def iter_processes():
    for e in _walk(TH32CS_SNAPPROCESS, 0, PROCESSENTRY32W,
                   k32.Process32FirstW, k32.Process32NextW):
        yield e.th32ProcessID, e.th32ParentProcessID, e.cntThreads, e.szExeFile


def iter_modules(pid):
    for e in _walk(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, pid, MODULEENTRY32W,
                   k32.Module32FirstW, k32.Module32NextW):
        yield e.szModule, e.modBaseAddr or 0, e.modBaseSize, e.szExePath


def iter_threads(pid):
    for e in _walk(TH32CS_SNAPTHREAD, 0, THREADENTRY32,
                   k32.Thread32First, k32.Thread32Next):
        if e.th32OwnerProcessID == pid:
            yield e.th32ThreadID, e.tpBasePri
