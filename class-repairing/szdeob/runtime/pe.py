"""PE header parsing straight from a live process image."""
import bisect
import struct
from dataclasses import dataclass


@dataclass
class Section:
    name: str
    rva: int
    vsize: int
    raw_ptr: int
    raw_size: int
    chars: int

    @property
    def prot(self):
        c = self.chars
        return (("r" if c & 0x40000000 else "-") + ("w" if c & 0x80000000 else "-")
                + ("x" if c & 0x20000000 else "-"))


@dataclass
class Export:
    name: str
    ordinal: int
    rva: int
    addr: int
    forwarder: str = ""


@dataclass
class Import:
    dll: str
    name: str
    slot: int      # address of the IAT entry
    value: int     # current pointer stored in the IAT entry


def _cstr(blob, off, limit=512):
    end = blob.find(b"\0", off, off + limit)
    return blob[off:end if end >= 0 else off + limit].decode("latin-1")


class PE:
    def __init__(self, proc, base):
        self.p, self.base = proc, base
        hdr = proc.read_safe(base, 0x1000)
        if hdr[:2] != b"MZ":
            raise ValueError(f"no MZ header at {base:#x}")
        lfa = struct.unpack_from("<I", hdr, 0x3C)[0]
        if lfa + 0x200 > len(hdr):
            hdr = proc.read_safe(base, lfa + 0x1000)
        if hdr[lfa:lfa + 4] != b"PE\0\0":
            raise ValueError(f"no PE signature at {base + lfa:#x}")
        self.lfanew = lfa
        self.machine, nsec = struct.unpack_from("<HH", hdr, lfa + 4)
        opt_size = struct.unpack_from("<H", hdr, lfa + 20)[0]
        opt = lfa + 24
        self.opt_off = opt
        self.is64 = struct.unpack_from("<H", hdr, opt)[0] == 0x20B
        self.entry_rva = struct.unpack_from("<I", hdr, opt + 16)[0]
        self.size_of_image = struct.unpack_from("<I", hdr, opt + 56)[0]
        dd = opt + (112 if self.is64 else 96)
        ndirs = min(struct.unpack_from("<I", hdr, dd - 4)[0], 16)
        self.dirs = [struct.unpack_from("<II", hdr, dd + 8 * i) for i in range(ndirs)]
        self.dirs += [(0, 0)] * (16 - ndirs)
        self.sec_off = opt + opt_size
        need = self.sec_off + 40 * nsec
        if need > len(hdr):
            hdr = proc.read_safe(base, need)
        self.header = hdr
        self.sections = []
        for i in range(nsec):
            o = self.sec_off + 40 * i
            name = hdr[o:o + 8].rstrip(b"\0").decode("latin-1")
            vsize, rva, rsize, rptr = struct.unpack_from("<IIII", hdr, o + 8)
            chars = struct.unpack_from("<I", hdr, o + 36)[0]
            self.sections.append(Section(name, rva, vsize, rptr, rsize, chars))
        self._funcs = None

    def section_at(self, rva):
        for s in self.sections:
            if s.rva <= rva < s.rva + max(s.vsize, 1):
                return s
        return None

    def exports(self):
        rva, size = self.dirs[0]
        if not rva:
            return []
        blob = self.p.read_safe(self.base + rva, max(size, 40))
        (_, _, _, _, _, ordbase, nfunc, nnames,
         afunc, anames, aords) = struct.unpack_from("<IIHHIIIIIII", blob, 0)
        nfunc, nnames = min(nfunc, 0x40000), min(nnames, 0x40000)

        def view(r, n):
            if rva <= r and r + n <= rva + len(blob):
                return blob[r - rva:r - rva + n]
            return self.p.read_safe(self.base + r, n)

        funcs = struct.unpack(f"<{nfunc}I", view(afunc, 4 * nfunc))
        names = struct.unpack(f"<{nnames}I", view(anames, 4 * nnames))
        ords = struct.unpack(f"<{nnames}H", view(aords, 2 * nnames))
        by_index = {}
        for nrva, idx in zip(names, ords):
            by_index.setdefault(idx, _cstr(view(nrva, 512), 0))
        out = []
        for i, frva in enumerate(funcs):
            if not frva:
                continue
            fwd = _cstr(view(frva, 512), 0) if rva <= frva < rva + size else ""
            out.append(Export(by_index.get(i, f"#{ordbase + i}"), ordbase + i,
                              frva, self.base + frva, fwd))
        return out

    def imports(self):
        rva, _ = self.dirs[1]
        if not rva:
            return []
        psz = 8 if self.is64 else 4
        fmt = "<Q" if self.is64 else "<I"
        hi = 1 << (psz * 8 - 1)
        out = []
        for i in range(4096):
            d = self.p.read_safe(self.base + rva + 20 * i, 20)
            oft, _, _, name_rva, ft = struct.unpack("<IIIII", d)
            if not name_rva and not ft:
                break
            dll = _cstr(self.p.read_safe(self.base + name_rva, 256), 0)
            lookup = oft or ft
            for j in range(0x4000):
                thunk = struct.unpack(fmt, self.p.read_safe(
                    self.base + lookup + psz * j, psz))[0]
                if not thunk:
                    break
                slot = self.base + ft + psz * j
                value = struct.unpack(fmt, self.p.read_safe(slot, psz))[0]
                if thunk & hi:
                    name = f"#{thunk & 0xFFFF}"
                elif thunk < self.size_of_image:
                    name = _cstr(self.p.read_safe(self.base + thunk + 2, 256), 0)
                else:   # unbound lookup table missing; thunk already resolved
                    name = "?"
                out.append(Import(dll, name, slot, value))
        return out

    def _load_funcs(self):
        rva, size = self.dirs[3]
        if not rva or not self.is64:
            self._funcs = ([], [])
            return
        blob = self.p.read_safe(self.base + rva, size - size % 12)
        ents = sorted((b, e) for b, e, _ in struct.iter_unpack("<III", blob) if b)
        self._funcs = ([b for b, _ in ents], ents)

    def func_bounds(self, addr):
        """(start, end) of the function containing addr via .pdata (x64 only)."""
        if self._funcs is None:
            self._load_funcs()
        starts, ents = self._funcs
        rva = addr - self.base
        i = bisect.bisect_right(starts, rva) - 1
        if i >= 0 and ents[i][0] <= rva < ents[i][1]:
            return self.base + ents[i][0], self.base + ents[i][1]
        return None
