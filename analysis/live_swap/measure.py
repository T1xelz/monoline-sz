"""Measure the HotSpot fields a separate-Method swap needs (read only).

    uv run python live_swap/measure.py

Prints, with the evidence for each:
- ConstMethod u16 offsets that hold the method idnum (a permutation 0..n-1 per class);
- Method int offset of _vtable_index (-2 for static and private methods);
- InstanceKlass offset where the vtable starts (Method* at start + 8 * vtable_index);
- the word of a ConstantPoolCache entry that holds resolved Method*.
"""
import collections
import struct

from sz import jvm as szjvm

ACC_STATIC = 0x0008
ACC_PRIVATE = 0x0002
NONVIRTUAL = -2

vm = szjvm.Jvm.open(data="../data")
pointer = lambda address: struct.unpack("<Q", vm.read(address, 8))[0]
u16 = lambda address: struct.unpack("<H", vm.read(address, 2))[0]
i32 = lambda address: struct.unpack("<i", vm.read(address, 4))[0]
CONST_METHOD = 0x28


def classes_with_methods(limit: int):
    found = []

    for name, klass in vm.classes():
        try:
            methods = vm.methods(klass)
        except Exception:
            continue

        if len(methods) >= 6:
            found.append((name, klass, methods))

        if len(found) >= limit:
            break

    return found


def idnum_offsets(sample) -> list[int]:
    votes = collections.Counter()

    for name, klass, methods in sample:
        for offset in range(0, 0x48, 2):
            values = sorted(u16(pointer(m.address + CONST_METHOD) + offset) for m in methods)

            if values == list(range(len(methods))):
                votes[offset] += 1

    return [offset for offset, count in votes.items() if count == len(sample)]


def vtable_index_offset(sample) -> list[int]:
    good = []

    for offset in range(0, 0x60, 4):
        ok = True

        for name, klass, methods in sample:
            for m in methods:
                value = i32(m.address + offset)
                fixed = m.flags & (ACC_STATIC | ACC_PRIVATE) or m.name == "<init>"

                if fixed and value != NONVIRTUAL or not fixed and not (0 <= value < 4096 or value == NONVIRTUAL):
                    ok = False
                    break

            if not ok:
                break

        if ok:
            good.append(offset)

    return good


def vtable_start(sample, index_offset: int) -> collections.Counter:
    starts = collections.Counter()

    for name, klass, methods in sample:
        image = vm.read(klass, 0x400)

        for m in methods:
            index = i32(m.address + index_offset)

            if index < 0:
                continue

            for at in range(0, len(image) - 7, 8):
                if struct.unpack_from("<Q", image, at)[0] == m.address:
                    starts[at - 8 * index] += 1

    return starts


def cache_method_word(sample) -> collections.Counter:
    words = collections.Counter()
    cache_offset = 0x40  # ConstantPool::_cache, measured cp_cache

    for name, klass, methods in sample:
        known = {m.address for m in methods}
        pool = pointer(pointer(methods[0].address + CONST_METHOD) + 0x40)
        cache = pointer(pool + cache_offset)

        if not cache:
            continue

        data = vm.read(cache, 0x20 + 0x20 * 64)

        for at in range(0x20, len(data) - 7, 8):
            if struct.unpack_from("<Q", data, at)[0] in known:
                words[(at - 0x20) % 0x20] += 1

    return words


sample = classes_with_methods(40)
print(f"{len(sample)} classes sampled")
print("ConstMethod idnum offsets:", [hex(offset) for offset in idnum_offsets(sample)])
candidates = vtable_index_offset(sample)
print("Method _vtable_index candidates:", [hex(offset) for offset in candidates])

for offset in candidates:
    print(f"  vtable starts with index at {offset:#x}:", vtable_start(sample, offset).most_common(3))

print("cache entry words holding own Method*:", cache_method_word(sample).most_common(4))
