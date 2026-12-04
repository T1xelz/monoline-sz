"""Live method swap experiment (docs/live-method-swap.md).

    uv run python live_swap/live_swap.py whitebox            turn on -XX:+WhiteBoxAPI in the running game
    uv run python live_swap/live_swap.py swap <package>      <package>/Target.read gets the body of <package>/Carrier.read

Writes go through WriteProcessMemory; nothing is restored.
"""
import ctypes
import struct
import sys

from sz import jvm as szjvm
from sz import process as szprocess

METHOD_CONST = 0x28      # Method::_constMethod
CONST_CONSTANTS = 0x40   # ConstMethod::_constants
CONST_PARAMETERS = 0x20  # ConstMethod::_size_of_parameters
POOL_HOLDER = 0x28       # ConstantPool::_pool_holder

kernel = ctypes.WinDLL("kernel32", use_last_error=True)
kernel.OpenProcess.restype = ctypes.c_void_p
kernel.WriteProcessMemory.argtypes = [ctypes.c_void_p, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_size_t, ctypes.c_void_p]


def write(pid: int, address: int, data: bytes) -> None:
    handle = kernel.OpenProcess(0x0008 | 0x0020 | 0x0400, False, pid)

    if not handle or not kernel.WriteProcessMemory(handle, address, data, len(data), None):
        raise OSError(ctypes.get_last_error(), f"cannot write {address:#x}")


def find_all(module, needle: bytes) -> list[int]:
    found = []

    for name, rva, size in module.sections():
        try:
            data = module.read(rva, size)
        except Exception:
            continue

        at = data.find(needle)

        while at != -1:
            found.append(rva + at)
            at = data.find(needle, at + 1)

    return found


def whitebox() -> None:
    """Flag table entry {type, name, address, flags}: the address of the bool behind "WhiteBoxAPI"."""
    game = szprocess.Process.find()
    module = game.module("jvm.dll")
    entries = []

    for name in find_all(module, b"\0WhiteBoxAPI\0"):
        for reference in find_all(module, struct.pack("<Q", module.base + name + 1)):
            kind = struct.unpack("<Q", module.read(reference - 8, 8))[0]

            if game.read(kind, 5) == b"bool\0":
                entries.append(struct.unpack("<Q", module.read(reference + 8, 8))[0])

    if len(entries) != 1:
        raise SystemExit(f"expected one WhiteBoxAPI flag entry, found {len(entries)}")

    write(game.pid, entries[0], b"\x01")
    print(f"WhiteBoxAPI at {entries[0]:#x} = {game.read(entries[0], 1)[0]}")


def swap(package: str) -> None:
    vm = szjvm.Jvm.open(data="../data")
    pointer = lambda address: struct.unpack("<Q", vm.read(address, 8))[0]
    target = vm.find_class(f"{package}/Target")
    carrier = vm.find_class(f"{package}/Carrier")
    old = next(method for method in vm.methods(target) if method.name == "read")
    new = next(method for method in vm.methods(carrier) if method.name == "read")
    old_const = pointer(old.address + METHOD_CONST)
    new_const = pointer(new.address + METHOD_CONST)
    pool = pointer(new_const + CONST_CONSTANTS)

    if vm.read(old_const + CONST_PARAMETERS, 2) != vm.read(new_const + CONST_PARAMETERS, 2):
        raise SystemExit("parameter sizes differ")

    # The pool first: from then on the carrier's code resolves members as Target, private ones included.
    write(vm.pid, pool + POOL_HOLDER, struct.pack("<Q", target))
    write(vm.pid, old.address + METHOD_CONST, struct.pack("<Q", new_const))
    print(f"read: ConstMethod {old_const:#x} -> {new_const:#x}, carrier pool {pool:#x} holder -> {target:#x}")


if __name__ == "__main__":
    if sys.argv[1:2] == ["whitebox"]:
        whitebox()
    elif sys.argv[1:2] == ["swap"] and len(sys.argv) == 3:
        swap(sys.argv[2])
    else:
        raise SystemExit(__doc__)
