"""Capstone disassembly of live memory with symbol/string annotations."""
from dataclasses import dataclass

import capstone as cs
from capstone import x86 as X


@dataclass
class Insn:
    addr: int
    raw: bytes
    mnemonic: str
    ops: str
    note: str

    def __str__(self):
        text = f"{self.mnemonic} {self.ops}".rstrip()
        line = f"{self.addr:016x}  {self.raw.hex():<22} {text}"
        return f"{line:<78} ; {self.note}" if self.note else line


def _describe(p, ea, deref):
    """Annotation for an address referenced by an instruction."""
    parts = []
    s = p.sym(ea)
    if s:
        parts.append(s)
    if deref:
        try:
            tgt = p.ptr(ea)
        except OSError:
            tgt = None
        ts = p.sym(tgt) if tgt else None
        if ts:
            parts.append(f"-> {ts}")
            return " ".join(parts)
    txt = p.peek_string(ea)
    if txt:
        parts.append(repr(txt[:48]))
    return " ".join(parts)


def _note(p, i):
    is_branch = i.group(cs.CS_GRP_JUMP) or i.group(cs.CS_GRP_CALL)
    for op in i.operands:
        if op.type == X.X86_OP_IMM:
            imm = op.imm & (2 ** (8 * p.psize) - 1)
            if is_branch or (imm > 0x10000 and p.module_at(imm)):
                return _describe(p, imm, False)
        elif op.type == X.X86_OP_MEM:
            m = op.mem
            if m.base == X.X86_REG_RIP:
                ea = i.address + i.size + m.disp
            elif not m.base and not m.index and m.disp:
                ea = m.disp & 0xFFFFFFFF
            else:
                continue
            # lea computes the address itself; everything else reads through it
            return _describe(p, ea, i.id != X.X86_INS_LEA)
    return ""


def disasm(p, addr, count=24, size=None, func=False):
    """Disassemble at addr (int or address expression).

    count: max instructions. size: byte length instead of count.
    func=True: cover the whole function found via .pdata (x64 modules).
    """
    addr = p.resolve(addr)
    if func:
        m = p.module_at(addr)
        b = p.pe(m).func_bounds(addr) if m else None
        if not b:
            raise LookupError(f"no .pdata function covers {addr:#x}")
        addr, size, count = b[0], b[1] - b[0], 1 << 30
    data = p.read_safe(addr, size if size is not None else count * 15)
    md = cs.Cs(cs.CS_ARCH_X86, cs.CS_MODE_64 if p.is64 else cs.CS_MODE_32)
    md.detail = True
    out = []
    for i in md.disasm(data, addr):
        out.append(Insn(i.address, bytes(i.bytes), i.mnemonic, i.op_str,
                        _note(p, i)))
        if len(out) >= count:
            break
    return out
