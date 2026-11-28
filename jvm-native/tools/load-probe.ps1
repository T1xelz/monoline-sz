param(
    [Parameter(Mandatory = $true)]
    [uint32]$ProcessId,

    [Parameter(Mandatory = $true)]
    [string]$DllPath
)

$ErrorActionPreference = 'Stop'

if (-not [Environment]::Is64BitProcess) {
    throw 'Run this helper from 64-bit PowerShell.'
}

$targetProcess = Get-Process -Id $ProcessId
if ($targetProcess.ProcessName -ine 'stalzonew') {
    throw "PID $ProcessId is '$($targetProcess.ProcessName)', expected stalzonew."
}

$resolvedDll = (Resolve-Path -LiteralPath $DllPath).Path
if ([IO.Path]::GetExtension($resolvedDll) -ine '.dll') {
    throw "Not a DLL: $resolvedDll"
}

if (-not ('SzProbeLoadLibrary' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.ComponentModel;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;

public static class SzProbeLoadLibrary
{
    private const uint ProcessAccess = 0x043A;
    private const uint SnapshotModules = 0x00000008;
    private const uint SnapshotModules32 = 0x00000010;
    private const uint MemCommit = 0x1000;
    private const uint MemReserve = 0x2000;
    private const uint MemRelease = 0x8000;
    private const uint PageReadWrite = 0x04;
    private const uint WaitObject0 = 0;
    private const uint WaitTimeout = 258;

    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    private struct ModuleEntry
    {
        public uint Size;
        public uint ModuleId;
        public uint ProcessId;
        public uint GlobalUsage;
        public uint ProcessUsage;
        public IntPtr BaseAddress;
        public uint BaseSize;
        public IntPtr Module;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 256)] public string ModuleName;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 260)] public string ExecutablePath;
    }

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern IntPtr OpenProcess(uint access, bool inherit, uint processId);
    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern IntPtr CreateToolhelp32Snapshot(uint flags, uint processId);
    [DllImport("kernel32.dll", EntryPoint = "Module32FirstW", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern bool Module32First(IntPtr snapshot, ref ModuleEntry entry);
    [DllImport("kernel32.dll", EntryPoint = "Module32NextW", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern bool Module32Next(IntPtr snapshot, ref ModuleEntry entry);
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern IntPtr GetModuleHandleW(string moduleName);
    [DllImport("kernel32.dll", CharSet = CharSet.Ansi, SetLastError = true)]
    private static extern IntPtr GetProcAddress(IntPtr module, string procName);
    [DllImport("kernel32.dll", EntryPoint = "GetModuleHandleExW", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern bool GetModuleHandleEx(uint flags, IntPtr address, out IntPtr module);
    [DllImport("kernel32.dll", EntryPoint = "GetModuleFileNameW", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern uint GetModuleFileName(IntPtr module, StringBuilder path, uint size);
    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern IntPtr VirtualAllocEx(IntPtr process, IntPtr address, UIntPtr size, uint allocationType, uint protect);
    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool VirtualFreeEx(IntPtr process, IntPtr address, UIntPtr size, uint freeType);
    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool WriteProcessMemory(IntPtr process, IntPtr address, byte[] buffer, UIntPtr size, out UIntPtr written);
    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern IntPtr CreateRemoteThread(IntPtr process, IntPtr attributes, UIntPtr stackSize, IntPtr startAddress, IntPtr parameter, uint flags, out uint threadId);
    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern uint WaitForSingleObject(IntPtr handle, uint milliseconds);
    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool GetExitCodeThread(IntPtr thread, out uint exitCode);
    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool CloseHandle(IntPtr handle);

    private static Exception LastError(string operation)
    {
        return new Win32Exception(Marshal.GetLastWin32Error(), operation);
    }

    private static ModuleEntry FindModule(uint processId, string moduleName)
    {
        IntPtr snapshot = CreateToolhelp32Snapshot(SnapshotModules | SnapshotModules32, processId);
        if (snapshot == new IntPtr(-1)) throw LastError("CreateToolhelp32Snapshot");
        try
        {
            var entry = new ModuleEntry { Size = (uint)Marshal.SizeOf(typeof(ModuleEntry)) };
            if (!Module32First(snapshot, ref entry)) throw LastError("Module32FirstW");
            do
            {
                if (String.Equals(entry.ModuleName, moduleName, StringComparison.OrdinalIgnoreCase))
                    return entry;
            } while (Module32Next(snapshot, ref entry));
            throw new InvalidOperationException("Target module not found: " + moduleName);
        }
        finally { CloseHandle(snapshot); }
    }

    public static void Load(uint processId, string dllPath)
    {
        IntPtr process = OpenProcess(ProcessAccess, false, processId);
        if (process == IntPtr.Zero) throw LastError("OpenProcess");
        IntPtr remotePath = IntPtr.Zero;
        IntPtr thread = IntPtr.Zero;
        try
        {
            string fileName = Path.GetFileName(dllPath);
            try
            {
                var alreadyLoaded = FindModule(processId, fileName);
                throw new InvalidOperationException("Module already loaded: " + alreadyLoaded.ExecutablePath);
            }
            catch (InvalidOperationException e)
            {
                if (!e.Message.StartsWith("Target module not found:", StringComparison.Ordinal)) throw;
            }

            IntPtr localKernel = GetModuleHandleW("kernel32.dll");
            if (localKernel == IntPtr.Zero) throw LastError("GetModuleHandleW(kernel32.dll)");
            IntPtr localLoadLibrary = GetProcAddress(localKernel, "LoadLibraryW");
            if (localLoadLibrary == IntPtr.Zero) throw LastError("GetProcAddress(LoadLibraryW)");
            IntPtr functionModule;
            if (!GetModuleHandleEx(0x00000004 | 0x00000002, localLoadLibrary, out functionModule))
                throw LastError("GetModuleHandleExW(LoadLibraryW)");
            var modulePath = new StringBuilder(32768);
            if (GetModuleFileName(functionModule, modulePath, (uint)modulePath.Capacity) == 0)
                throw LastError("GetModuleFileNameW");
            string functionModuleName = Path.GetFileName(modulePath.ToString());
            var targetModule = FindModule(processId, functionModuleName);
            long offset = localLoadLibrary.ToInt64() - functionModule.ToInt64();
            IntPtr remoteLoadLibrary = new IntPtr(targetModule.BaseAddress.ToInt64() + offset);

            byte[] pathBytes = Encoding.Unicode.GetBytes(dllPath + "\0");
            remotePath = VirtualAllocEx(process, IntPtr.Zero, (UIntPtr)pathBytes.Length,
                MemCommit | MemReserve, PageReadWrite);
            if (remotePath == IntPtr.Zero) throw LastError("VirtualAllocEx");
            UIntPtr written;
            if (!WriteProcessMemory(process, remotePath, pathBytes, (UIntPtr)pathBytes.Length, out written)
                || written.ToUInt64() != (ulong)pathBytes.Length)
                throw LastError("WriteProcessMemory");

            uint remoteThreadId;
            thread = CreateRemoteThread(process, IntPtr.Zero, UIntPtr.Zero, remoteLoadLibrary,
                remotePath, 0, out remoteThreadId);
            if (thread == IntPtr.Zero) throw LastError("CreateRemoteThread(LoadLibraryW)");
            uint wait = WaitForSingleObject(thread, 30000);
            if (wait == WaitTimeout) throw new TimeoutException("Remote LoadLibraryW timed out.");
            if (wait != WaitObject0) throw LastError("WaitForSingleObject");
            uint moduleHandle;
            if (!GetExitCodeThread(thread, out moduleHandle)) throw LastError("GetExitCodeThread");
            if (moduleHandle == 0) throw new InvalidOperationException("LoadLibraryW returned NULL in the target process.");

            var loaded = FindModule(processId, fileName);
            if (!String.Equals(Path.GetFullPath(loaded.ExecutablePath), Path.GetFullPath(dllPath), StringComparison.OrdinalIgnoreCase))
                throw new InvalidOperationException("A same-named module was loaded from a different path: " + loaded.ExecutablePath);
            Console.WriteLine("Loaded {0} into PID {1}; LoadLibraryW returned 0x{2:X8}.", loaded.ExecutablePath, processId, moduleHandle);
        }
        finally
        {
            if (thread != IntPtr.Zero) CloseHandle(thread);
            if (remotePath != IntPtr.Zero) VirtualFreeEx(process, remotePath, UIntPtr.Zero, MemRelease);
            CloseHandle(process);
        }
    }
}
'@
}

[SzProbeLoadLibrary]::Load($ProcessId, $resolvedDll)
