"""Check the archive opcode table against the game's interpreter, by emulation.

For every archive opcode in szdeob.decoder.restore_class.INSTRUCTIONS whose standard
counterpart has no constant-pool operand, this runs the interpreter handler
(vtos entry, jvm.dll + ENTRY_TABLE) in a local Unicorn instance on random
operand stacks, locals, arrays and inline operands, and compares the effect
with a model of the standard JVM instruction: values popped, the result and
its type (the next dispatch table encodes it), stores to locals and arrays,
and the bytecode advance. When the mapped instruction does not match, every
model is tried and the ones that do are reported.

Read only: code pages are copied from the running game; nothing is written
to it and nothing runs in it.

    python -m tools.verify_opcodes [--trials 24] [--opcodes 2a,80] [--json out.json]
"""
import argparse
import json
import math
import random
import struct
import sys

import capstone as cs
from unicorn import UC_ARCH_X86, UC_HOOK_CODE, UC_HOOK_MEM_UNMAPPED, UC_MODE_64, Uc, UcError
import unicorn.x86_const as R

from szdeob.decoder import restore_class as rc
from szdeob.runtime.process import MemError, Process

ENTRY_TABLE = 0x3DBEF80          # vtos dispatch table (8 * opcode), jvm.dll RVA
TOS_ORDER = ("itos", "ltos", "ftos", "dtos", "atos", "vtos")   # tables 0x800 apart, vtos last

# Synthetic process image inside Unicorn. Heap stays below 32 GB so narrow
# oops (shift 3, base 0) can address it.
STACK, STACK_SIZE = 0x200000000000, 0x10000
LOCALS, LOCALS_SIZE = 0x200000100000, 0x2000
CODE = 0x200000200000
FRAME = 0x200000300000
HEAP, HEAP_SIZE = 0x10000000, 0x100000
KLASS = HEAP + 0x80000
SLOTS = 8
MD = cs.Cs(cs.CS_ARCH_X86, cs.CS_MODE_64)

u32 = lambda v: v & 0xFFFFFFFF
u64 = lambda v: v & 0xFFFFFFFFFFFFFFFF


def s32(v):
    v &= 0xFFFFFFFF
    return v - (1 << 32) if v & 0x80000000 else v


def s64(v):
    v &= 0xFFFFFFFFFFFFFFFF
    return v - (1 << 64) if v >> 63 else v


def f32(bits):
    return struct.unpack("<f", struct.pack("<I", u32(bits)))[0]


def f64(bits):
    return struct.unpack("<d", struct.pack("<Q", u64(bits)))[0]


def fbits(value):
    """IEEE single bits of `value`, rounded to nearest; out of range becomes infinity."""
    try:
        return struct.unpack("<I", struct.pack("<f", value))[0]
    except OverflowError:
        return 0x7F800000 if value > 0 else 0xFF800000


def dbits(value):
    return struct.unpack("<Q", struct.pack("<d", value))[0]


# ---------------------------------------------------------------- models

class Result:
    """Expected effect of one instruction on the interpreter state."""

    def __init__(self, pops, tos="vtos", value=None, pushes=(), locals_=None, heap=None, advance=None):
        self.pops = pops            # slots removed from the operand stack (before pushes)
        self.tos = tos              # dispatch state after the instruction
        self.value = value          # tos register value (masked to its width)
        self.pushes = list(pushes)  # vtos: slots pushed, top first
        self.locals = locals_ or {}  # local slot index -> (width bytes, value)
        self.heap = heap or {}       # address -> (width bytes, value)
        self.advance = advance


def _jdiv(a, b, bits):
    if b == 0:
        return None
    lo = -(1 << (bits - 1))
    if a == lo and b == -1:
        return a
    q = abs(a) // abs(b)
    return q if (a >= 0) == (b >= 0) else -q


def _jrem(a, b, bits):
    q = _jdiv(a, b, bits)
    return None if q is None else a - q * b


def _f2i(x, bits):
    if math.isnan(x):
        return 0
    lo, hi = -(1 << (bits - 1)), (1 << (bits - 1)) - 1
    if x <= lo:
        return lo
    if x >= hi:
        return hi
    return int(x)


def _fround(x):
    return f32(fbits(x)) if math.isfinite(x) else x  # fbits saturates to infinity


def _cmp(a, b, nan):
    if math.isnan(a) or math.isnan(b):
        return nan
    return (a > b) - (a < b)


def _jfmod(a, b):
    if math.isnan(a) or math.isnan(b) or math.isinf(a) or b == 0:
        return math.nan
    if math.isinf(b):
        return a
    return math.fmod(a, b)


def models():
    """standard opcode -> function(state) -> Result or None (input not applicable)."""
    m = {}
    S = lambda st, i: st.stack[i]

    def binop(op, kind, fn):
        def run(st):
            if kind == "i":
                b, a = s32(S(st, 0)), s32(S(st, 1))
                r = fn(a, b)
                return None if r is None else Result(2, "itos", u32(r))
            if kind == "l":
                b, a = s64(S(st, 0)), s64(S(st, 2))
                r = fn(a, b)
                return None if r is None else Result(4, "ltos", u64(r))
            if kind == "f":
                b, a = f32(S(st, 0)), f32(S(st, 1))
                return Result(2, "ftos", fbits(_fround(fn(a, b))))
            b, a = f64(S(st, 0)), f64(S(st, 2))
            return Result(4, "dtos", dbits(fn(a, b)))
        m[op] = run

    ops = [(0x60, lambda a, b: a + b), (0x64, lambda a, b: a - b), (0x68, lambda a, b: a * b)]
    for base, kind, bits in ((0x60, "i", 32), (0x61, "l", 64)):
        binop(base, kind, lambda a, b: a + b)
        binop(base + 4, kind, lambda a, b: a - b)
        binop(base + 8, kind, lambda a, b: a * b)
        binop(base + 12, kind, lambda a, b, n=bits: _jdiv(a, b, n))
        binop(base + 16, kind, lambda a, b, n=bits: _jrem(a, b, n))
    for base, kind in ((0x62, "f"), (0x63, "d")):
        binop(base, kind, lambda a, b: a + b)
        binop(base + 4, kind, lambda a, b: a - b)
        binop(base + 8, kind, lambda a, b: a * b)
        binop(base + 12, kind, lambda a, b: a / b if b else (math.copysign(math.inf, a) * math.copysign(1, b) if a else math.nan))
        binop(base + 16, kind, _jfmod)
    for op, kind, fn in ((0x7E, "i", lambda a, b: a & b), (0x7F, "l", lambda a, b: a & b),
                         (0x80, "i", lambda a, b: a | b), (0x81, "l", lambda a, b: a | b),
                         (0x82, "i", lambda a, b: a ^ b), (0x83, "l", lambda a, b: a ^ b)):
        binop(op, kind, fn)

    def neg(op, kind):
        def run(st):
            if kind == "i":
                return Result(1, "itos", u32(-s32(S(st, 0))))
            if kind == "l":
                return Result(2, "ltos", u64(-s64(S(st, 0))))
            if kind == "f":
                return Result(1, "ftos", u32(S(st, 0)) ^ 0x80000000)
            return Result(2, "dtos", u64(S(st, 0)) ^ (1 << 63))
        m[op] = run
    for op, kind in ((0x74, "i"), (0x75, "l"), (0x76, "f"), (0x77, "d")):
        neg(op, kind)

    def shift(op, long_, fn):
        def run(st):
            n = s32(S(st, 0))
            if long_:
                a = s64(S(st, 1))
                return Result(3, "ltos", u64(fn(a, n & 63, 64)))
            a = s32(S(st, 1))
            return Result(2, "itos", u32(fn(a, n & 31, 32)))
        m[op] = run
    shl = lambda a, n, bits: a << n
    shr = lambda a, n, bits: a >> n
    ushr = lambda a, n, bits: (a & ((1 << bits) - 1)) >> n
    for op, long_, fn in ((0x78, 0, shl), (0x79, 1, shl), (0x7A, 0, shr), (0x7B, 1, shr),
                          (0x7C, 0, ushr), (0x7D, 1, ushr)):
        shift(op, long_, fn)

    conv = {
        0x85: (1, "ltos", lambda st: u64(s32(S(st, 0)))),
        0x86: (1, "ftos", lambda st: fbits(_fround(float(s32(S(st, 0)))))),
        0x87: (1, "dtos", lambda st: dbits(float(s32(S(st, 0))))),
        0x88: (2, "itos", lambda st: u32(S(st, 0))),
        0x89: (2, "ftos", lambda st: fbits(_fround(float(s64(S(st, 0)))))),
        0x8A: (2, "dtos", lambda st: dbits(float(s64(S(st, 0))))),
        0x8B: (1, "itos", lambda st: u32(_f2i(f32(S(st, 0)), 32))),
        0x8C: (1, "ltos", lambda st: u64(_f2i(f32(S(st, 0)), 64))),
        0x8D: (1, "dtos", lambda st: dbits(f32(S(st, 0)))),
        0x8E: (2, "itos", lambda st: u32(_f2i(f64(S(st, 0)), 32))),
        0x8F: (2, "ltos", lambda st: u64(_f2i(f64(S(st, 0)), 64))),
        0x90: (2, "ftos", lambda st: fbits(_fround(f64(S(st, 0))))),
        0x91: (1, "itos", lambda st: u32(((S(st, 0) & 0xFF) ^ 0x80) - 0x80)),
        0x92: (1, "itos", lambda st: u32(S(st, 0) & 0xFFFF)),
        0x93: (1, "itos", lambda st: u32(((S(st, 0) & 0xFFFF) ^ 0x8000) - 0x8000)),
    }
    for op, (pops, tos, fn) in conv.items():
        m[op] = lambda st, pops=pops, tos=tos, fn=fn: Result(pops, tos, fn(st))

    m[0x94] = lambda st: Result(4, "itos", u32((s64(S(st, 2)) > s64(S(st, 0))) - (s64(S(st, 2)) < s64(S(st, 0)))))
    m[0x95] = lambda st: Result(2, "itos", u32(_cmp(f32(S(st, 1)), f32(S(st, 0)), -1)))
    m[0x96] = lambda st: Result(2, "itos", u32(_cmp(f32(S(st, 1)), f32(S(st, 0)), 1)))
    m[0x97] = lambda st: Result(4, "itos", u32(_cmp(f64(S(st, 2)), f64(S(st, 0)), -1)))
    m[0x98] = lambda st: Result(4, "itos", u32(_cmp(f64(S(st, 2)), f64(S(st, 0)), 1)))

    # constants
    m[0x00] = lambda st: Result(0)
    m[0x01] = lambda st: Result(0, "atos", 0)
    for i in range(7):
        m[0x02 + i] = lambda st, i=i: Result(0, "itos", u32(i - 1))
    m[0x09] = lambda st: Result(0, "ltos", 0)
    m[0x0A] = lambda st: Result(0, "ltos", 1)
    for i in range(3):
        m[0x0B + i] = lambda st, i=i: Result(0, "ftos", fbits(float(i)))
    m[0x0E] = lambda st: Result(0, "dtos", dbits(0.0))
    m[0x0F] = lambda st: Result(0, "dtos", dbits(1.0))
    m[0x10] = lambda st: Result(0, "itos", u32(((st.code[1]) ^ 0x80) - 0x80))
    m[0x11] = lambda st: Result(0, "itos", u32(s16(st.code[1] << 8 | st.code[2])))

    # locals: slot n of a one-word value at [r14 - 8n]; two-word values at [r14 - 8(n+1)]
    def load(op, kind, index):
        def run(st):
            n = st.code[1] if index is None else index
            if kind in "if":
                return Result(0, "itos" if kind == "i" else "ftos", u32(st.locals[n]))
            if kind in "ld":
                return Result(0, "ltos" if kind == "l" else "dtos", u64(st.locals[n + 1]))
            return Result(0, "atos", u64(st.locals[n]))
        m[op] = run

    def store(op, kind, index):
        def run(st):
            n = st.code[1] if index is None else index
            if kind in "if":
                return Result(1, locals_={n: (4, u32(S(st, 0)))})
            if kind in "ld":
                return Result(2, locals_={n + 1: (8, u64(S(st, 0)))})
            return Result(1, locals_={n: (8, u64(S(st, 0)))})
        m[op] = run

    for k, kind in enumerate("ilfda"):
        load(0x15 + k, kind, None)
        store(0x36 + k, kind, None)
        for i in range(4):
            load(0x1A + 4 * k + i, kind, i)
            store(0x3B + 4 * k + i, kind, i)

    m[0x84] = lambda st: Result(0, locals_={st.code[1]: (4, u32(s32(st.locals[st.code[1]]) + ((st.code[2] ^ 0x80) - 0x80)))})

    # arrays: [arrayref][index] (+value); element base +0x10, length at +0xc
    elements = {0x2E: (4, "itos", 1), 0x2F: (8, "ltos", 1), 0x30: (4, "ftos", 1), 0x31: (8, "dtos", 1),
                0x32: (4, "atos", 1), 0x33: (1, "itos", 1), 0x34: (2, "itos", 0), 0x35: (2, "itos", 1)}
    for op, (width, tos, signed) in elements.items():
        def aload(st, width=width, tos=tos, signed=signed, op=op):
            index, array = s32(S(st, 0)), S(st, 1)
            if array != st.array or not 0 <= index < st.length:
                return None
            raw = st.heap_value(array + 0x10 + index * width, width)
            if op == 0x32:
                raw = raw << 3
            elif width < 4 and signed:
                raw = (raw ^ (1 << (8 * width - 1))) - (1 << (8 * width - 1))
            return Result(2, tos, u64(raw) if tos in ("ltos", "dtos", "atos") else u32(raw))
        m[op] = aload
    stores = {0x4F: (4, 1), 0x50: (8, 2), 0x51: (4, 1), 0x52: (8, 2), 0x54: (1, 1), 0x55: (2, 1), 0x56: (2, 1)}
    for op, (width, slots) in stores.items():
        def astore(st, width=width, slots=slots, op=op):
            value = S(st, 0)
            index, array = s32(S(st, slots)), S(st, slots + 1)
            if array != st.array or not 0 <= index < st.length:
                return None
            if op == 0x54 and st.boolean_array:
                value &= 1
            return Result(slots + 2, heap={array + 0x10 + index * width: (width, value & ((1 << 8 * width) - 1))})
        m[op] = astore
    m[0xBE] = lambda st: Result(1, "itos", u32(st.length)) if S(st, 0) == st.array else None

    # stack shuffles on raw 8-byte slots
    def shuffle(op, pops, pushes_from):
        m[op] = lambda st: Result(pops, pushes=[S(st, i) for i in pushes_from])
    shuffle(0x57, 1, ())
    shuffle(0x58, 2, ())
    shuffle(0x59, 1, (0, 0))
    shuffle(0x5A, 2, (0, 1, 0))
    shuffle(0x5B, 3, (0, 1, 2, 0))
    shuffle(0x5C, 2, (0, 1, 0, 1))
    shuffle(0x5D, 3, (0, 1, 2, 0, 1))
    shuffle(0x5E, 4, (0, 1, 2, 3, 0, 1))
    shuffle(0x5F, 2, (1, 0))
    return m


def s16(v):
    v &= 0xFFFF
    return v - 0x10000 if v & 0x8000 else v


NAMES = {0x00: "nop", 0x01: "aconst_null", 0x10: "bipush", 0x11: "sipush", 0x84: "iinc", 0xBE: "arraylength"}
for _k, _n in enumerate(("iconst_m1", "iconst_0", "iconst_1", "iconst_2", "iconst_3", "iconst_4", "iconst_5",
                         "lconst_0", "lconst_1", "fconst_0", "fconst_1", "fconst_2", "dconst_0", "dconst_1")):
    NAMES[0x02 + _k] = _n
for _k, _t in enumerate("ilfda"):
    NAMES[0x15 + _k] = f"{_t}load"
    NAMES[0x36 + _k] = f"{_t}store"
    for _i in range(4):
        NAMES[0x1A + 4 * _k + _i] = f"{_t}load_{_i}"
        NAMES[0x3B + 4 * _k + _i] = f"{_t}store_{_i}"
for _op, _n in zip(range(0x2E, 0x36), ("iaload", "laload", "faload", "daload", "aaload", "baload", "caload", "saload")):
    NAMES[_op] = _n
for _op, _n in zip(range(0x4F, 0x57), ("iastore", "lastore", "fastore", "dastore", "aastore", "bastore", "castore", "sastore")):
    NAMES[_op] = _n
for _op, _n in zip(range(0x57, 0x60), ("pop", "pop2", "dup", "dup_x1", "dup_x2", "dup2", "dup2_x1", "dup2_x2", "swap")):
    NAMES[_op] = _n
for _op, _n in zip(range(0x60, 0x84), (
        "iadd", "ladd", "fadd", "dadd", "isub", "lsub", "fsub", "dsub", "imul", "lmul", "fmul", "dmul",
        "idiv", "ldiv", "fdiv", "ddiv", "irem", "lrem", "frem", "drem", "ineg", "lneg", "fneg", "dneg",
        "ishl", "lshl", "ishr", "lshr", "iushr", "lushr", "iand", "land", "ior", "lor", "ixor", "lxor")):
    NAMES[_op] = _n
for _op, _n in zip(range(0x85, 0x99), (
        "i2l", "i2f", "i2d", "l2i", "l2f", "l2d", "f2i", "f2l", "f2d", "d2i", "d2l", "d2f",
        "i2b", "i2c", "i2s", "lcmp", "fcmpl", "fcmpg", "dcmpl", "dcmpg")):
    NAMES[_op] = _n


def name(op):
    return NAMES.get(op, f"{op:#04x}")


# ---------------------------------------------------------------- emulation

class State:
    """Random interpreter inputs for one trial."""

    def __init__(self, rng, width, kind):
        self.rng = rng
        self.stack = [self.word(kind) for _ in range(SLOTS)]
        self.locals = [self.word(kind) for _ in range(64)]
        self.code = bytes([0]) + bytes(rng.randrange(256) for _ in range(max(width, 4) + 3))
        self.code = self.code[:1] + bytes([rng.randrange(1, 8)]) + self.code[2:]   # small local index
        self.length = rng.randrange(4, 16)
        self.array = HEAP + 0x1000
        self.boolean_array = False
        self.heap = bytearray(rng.randrange(256) for _ in range(0x400))
        # Put the array and a valid index where loads and stores expect them:
        # depth 0 (loads, arraylength), 1 (int/ref stores) or 2 (long/double stores).
        if rng.random() < 0.9:
            depth = rng.choice((0, 0, 1, 1, 2))
            self.stack[depth] = rng.randrange(self.length)
            self.stack[depth + 1] = self.array
            if depth == 0 and rng.random() < 0.3:
                self.stack[0] = self.array          # arraylength
        self.stack0 = list(self.stack)
        self.locals0 = list(self.locals)

    def word(self, kind):
        r = self.rng
        pick = r.random()
        if kind == "float" and pick < 0.5:
            value = r.choice([0.0, -0.0, 1.5, -2.25, 1e10, -1e-5, 3.0e38, math.nan, math.inf, -math.inf, 7.0])
            return fbits(value) if r.random() < 0.5 else dbits(value)
        if pick < 0.25:
            return r.choice([0, 1, 2, 0xFFFFFFFF, 0x7FFFFFFF, 0x80000000, 0xFFFFFFFFFFFFFFFF,
                             0x8000000000000000, 5, 31, 33, 64, 0xFFFFFFFE])
        return r.getrandbits(64)

    def heap_value(self, address, width):
        """Bytes at `address` inside the array object (heap[k] mirrors array + k for k >= 0x10)."""
        offset = address - self.array
        return int.from_bytes(self.heap[offset:offset + width], "little")


class Emulator:
    def __init__(self, process):
        self.process = process
        self.jvm = process.module("jvm")
        self.pages = {}
        self.table_states(self.jvm.base + ENTRY_TABLE)

    def table_states(self, vtos_table):
        base = vtos_table - 0x800 * 5
        self.dispatch = {base + 0x800 * i: state for i, state in enumerate(TOS_ORDER)}
        return self.dispatch

    def page(self, address):
        page = address & ~0xFFF
        if page not in self.pages:
            self.pages[page] = self.process.read(page, 0x1000)
        return self.pages[page]

    def run(self, handler, st, max_steps=300000):
        uc = Uc(UC_ARCH_X86, UC_MODE_64)
        uc.mem_map(STACK, STACK_SIZE)
        uc.mem_map(LOCALS, LOCALS_SIZE)
        uc.mem_map(CODE, 0x1000)
        uc.mem_map(FRAME, 0x10000)
        uc.mem_map(HEAP, HEAP_SIZE)
        rsp = STACK + STACK_SIZE // 2
        uc.mem_write(rsp, b"".join(struct.pack("<Q", u64(v)) for v in st.stack))
        r14 = LOCALS + LOCALS_SIZE - 0x100
        for i, v in enumerate(st.locals):
            uc.mem_write(r14 - 8 * i, struct.pack("<Q", u64(v)))
        uc.mem_write(CODE, st.code)
        # array object: mark word, narrow klass, length, elements
        uc.mem_write(st.array, struct.pack("<QII", 1, KLASS >> 3, st.length))
        uc.mem_write(st.array + 0x10, bytes(st.heap[0x10:0x10 + 0x200]))
        # fake array klass: layout helper (offset 8) marks a byte array; boolean bit off
        uc.mem_write(KLASS, struct.pack("<QI", 0, 0x80011003))
        regs = {R.UC_X86_REG_RSP: rsp, R.UC_X86_REG_R14: r14, R.UC_X86_REG_R13: CODE,
                R.UC_X86_REG_RBP: FRAME + 0x8000, R.UC_X86_REG_R15: FRAME + 0x100,
                R.UC_X86_REG_RAX: 0x1111, R.UC_X86_REG_RBX: 0, R.UC_X86_REG_R12: 0}
        for register, value in regs.items():
            uc.reg_write(register, value)
        out = {}

        def unmapped(uc, access, address, size, value, user):
            try:
                for page in range(address & ~0xFFF, ((address + size - 1) & ~0xFFF) + 0x1000, 0x1000):
                    uc.mem_map(page, 0x1000)
                    uc.mem_write(page, self.page(page))
                return True
            except (MemError, OSError, UcError):
                return False

        def code(uc, address, size, user):
            insn = next(MD.disasm(bytes(uc.mem_read(address, size)), address), None)
            if insn is None:
                uc.emu_stop()
                return
            if (insn.mnemonic == "jmp" and "r10" in insn.op_str and "rbx" in insn.op_str
                    and uc.reg_read(R.UC_X86_REG_R10) in self.dispatch):
                # Only the six tos tables end an instruction; `wide` first jumps
                # through its own table to the wide form of the next bytecode.
                out["table"] = uc.reg_read(R.UC_X86_REG_R10)
                out["advance"] = uc.reg_read(R.UC_X86_REG_R13) - CODE
                out["rsp"] = uc.reg_read(R.UC_X86_REG_RSP)
                out["rax"] = uc.reg_read(R.UC_X86_REG_RAX)
                out["xmm0"] = uc.reg_read(R.UC_X86_REG_XMM0)
                out["stack"] = bytes(uc.mem_read(STACK, STACK_SIZE))
                out["locals"] = bytes(uc.mem_read(LOCALS, LOCALS_SIZE))
                out["heap"] = bytes(uc.mem_read(st.array, 0x400))
                uc.emu_stop()

        uc.hook_add(UC_HOOK_MEM_UNMAPPED, unmapped)
        uc.hook_add(UC_HOOK_CODE, code)
        try:
            uc.emu_start(handler, 0, count=max_steps)
        except UcError as error:
            out.setdefault("error", str(error))
        out["rsp0"], out["r14"] = rsp, r14
        return out


def compare(expected, observed, st, states):
    """None if `observed` shows exactly the effect `expected` describes, else a reason."""
    if "table" not in observed:
        return "no dispatch: " + observed.get("error", "left the handler")
    tos = states.get(observed["table"], "?")
    if tos != expected.tos:
        return f"result type {tos}, expected {expected.tos}"
    rsp0 = observed["rsp0"]
    stack = observed["stack"]
    top = rsp0 + 8 * expected.pops - 8 * len(expected.pushes)
    if observed["rsp"] != top:
        return f"stack moved {(observed['rsp'] - rsp0) // 8} slots, expected {expected.pops - len(expected.pushes)}"
    for i, value in enumerate(expected.pushes):
        got = int.from_bytes(stack[top - STACK + 8 * i: top - STACK + 8 * i + 8], "little")
        if got != u64(value):
            return f"pushed slot {i} = {got:#x}, expected {u64(value):#x}"
    if expected.tos in ("itos", "ltos", "atos"):
        mask = 0xFFFFFFFF if expected.tos == "itos" else 0xFFFFFFFFFFFFFFFF
        if observed["rax"] & mask != expected.value & mask:
            return f"rax {observed['rax'] & mask:#x}, expected {expected.value & mask:#x}"
    elif expected.tos in ("ftos", "dtos"):
        mask = 0xFFFFFFFF if expected.tos == "ftos" else 0xFFFFFFFFFFFFFFFF
        got = observed["xmm0"] & mask
        want = expected.value & mask
        isnan = (lambda b: math.isnan(f32(b))) if expected.tos == "ftos" else (lambda b: math.isnan(f64(b)))
        if got != want and not (isnan(got) and isnan(want)):
            return f"xmm0 {got:#x}, expected {want:#x}"
    # Everything below the popped values, every local and every array byte not
    # written by the instruction must be unchanged.
    for slot in range(expected.pops, SLOTS):
        address = rsp0 + 8 * slot - STACK
        if int.from_bytes(stack[address:address + 8], "little") != u64(st.stack0[slot]):
            return f"stack slot {slot} below the operands changed"
    r14 = observed["r14"]
    for index in range(len(st.locals0)):
        offset = r14 - 8 * index - LOCALS
        got = int.from_bytes(observed["locals"][offset:offset + 8], "little")
        want = u64(st.locals0[index])
        if index in expected.locals:
            width, value = expected.locals[index]
            mask = (1 << 8 * width) - 1
            want = (want & ~mask) | (value & mask)
        if got != want:
            return f"local {index} = {got:#x}, expected {want:#x}"
    heap = bytearray(st.heap[:0x210])
    for address, (width, value) in expected.heap.items():
        offset = address - st.array
        heap[offset:offset + width] = value.to_bytes(width, "little")
    if observed["heap"][0x10:0x210] != bytes(heap[0x10:0x210]):
        return "array contents differ"
    return None


def check(emulator, models_, archive, width, standard, handler, states, trials, rng):
    """Return (verdict, details) for one archive opcode."""
    kind = "float" if any(t in name(standard) for t in ("f", "d2", "2d", "dadd", "dsub", "dmul", "ddiv",
                                                          "drem", "dneg", "dcmp", "dload", "dstore")) else "int"
    candidates = {op: 0 for op in models_}
    tested = 0
    failure = None
    advances = set()
    for _ in range(trials):
        st = State(rng, width, kind)
        observed = emulator.run(handler, st)
        if "table" in observed:
            advances.add(observed["advance"])
        expected = models_[standard](st) if standard in models_ else None
        if expected is not None:
            tested += 1
            reason = compare(expected, observed, st, states)
            if reason and failure is None:
                failure = reason
        for op, model in models_.items():
            want = model(st)
            if want is not None and compare(want, observed, st, states) is None:
                candidates[op] += 1
            elif want is not None:
                candidates[op] = -10**6
    matching = sorted(op for op, n in candidates.items() if n > 0)
    if advances and advances != {width}:
        return "width", dict(advances=sorted(advances), matching=[name(o) for o in matching])
    if tested == 0:
        return "untested", dict(matching=[name(o) for o in matching])
    if failure is None:
        return "ok", dict(trials=tested, also=[name(o) for o in matching if o != standard])
    return "mismatch", dict(reason=failure, matching=[name(o) for o in matching])


# ------------------------------------------------- decoder translations

_LENGTHS = {0x10: 2, 0x11: 3, 0x84: 3, **{op: 2 for op in range(0x15, 0x1A)}, **{op: 2 for op in range(0x36, 0x3B)}}
_WIDE_RESULT = {"itos": 1, "ftos": 1, "atos": 1, "ltos": 2, "dtos": 2}


def translate(archive_bytes):
    """Standard bytecode the decoder emits for one archive instruction (no trailing return)."""
    code, _, _ = rc.translate_code(bytes(archive_bytes) + b"\x7c", [None])   # 0x7c: archive `return`
    if code[-1:] != b"\xb1":
        raise ValueError("translation did not end with the appended return")
    return code[:-1]


def interpret(models_, code, st):
    """Run standard `code` on st's inputs; return (stack top-first as (value, mask) or None, locals, heap)."""
    stack = list(st.stack)
    masks = [None] * len(stack)            # None: original slot, compare to the input as is
    locals_, heap = {}, {}
    cursor = 0
    while cursor < len(code):
        op = code[cursor]
        length = _LENGTHS.get(op, 1)
        if op not in models_:
            return None
        view = _View(stack, st, code[cursor:cursor + length] + bytes(4), locals_)
        result = models_[op](view)
        if result is None:
            return None
        del stack[:result.pops]
        del masks[:result.pops]
        if result.tos == "vtos":
            for value in reversed(result.pushes):
                stack.insert(0, u64(value))
                masks.insert(0, 0xFFFFFFFFFFFFFFFF)
        elif _WIDE_RESULT[result.tos] == 2:
            stack[0:0] = [u64(result.value), 0]
            masks[0:0] = [0xFFFFFFFFFFFFFFFF, 0]
        else:
            stack.insert(0, u64(result.value))
            masks.insert(0, 0xFFFFFFFF if result.tos != "atos" else 0xFFFFFFFFFFFFFFFF)
        for index, (width, value) in result.locals.items():
            locals_[index] = (width, value)
        heap.update(result.heap)
        cursor += length
    return list(zip(stack, masks)), locals_, heap


class _View:
    """What a model sees: the current stack, the input locals overlaid with writes so far."""

    def __init__(self, stack, st, code, written):
        self.stack = stack + [0] * 8
        self.code = code
        self.length, self.array, self.boolean_array = st.length, st.array, st.boolean_array
        self.heap, self.heap_value = st.heap, st.heap_value
        self.locals = list(st.locals0)
        for index, (width, value) in written.items():
            mask = (1 << 8 * width) - 1
            self.locals[index] = (self.locals[index] & ~mask) | (value & mask)


def compare_sequence(expected, observed, st, states):
    if "table" not in observed:
        return "no dispatch: " + observed.get("error", "left the handler")
    stack_expected, locals_, heap = expected
    tos = states.get(observed["table"], "?")
    memory = observed["stack"]
    rsp, rsp0 = observed["rsp"], observed["rsp0"]
    got = []
    if tos in ("itos", "ftos", "atos"):
        got.append(observed["rax"] if tos != "ftos" else observed["xmm0"])
    elif tos in ("ltos", "dtos"):
        got += [observed["rax"] if tos == "ltos" else observed["xmm0"], 0]
    top = rsp - STACK
    end = rsp0 + 8 * SLOTS - STACK
    got += [int.from_bytes(memory[a:a + 8], "little") for a in range(top, end, 8)]
    if len(got) != len(stack_expected):
        return f"stack depth {len(got)}, expected {len(stack_expected)} (result in {tos})"
    for slot, (have, (want, mask)) in enumerate(zip(got, stack_expected)):
        if mask is None:
            # An untouched input slot; if the handler handed it back in a 32-bit tos
            # register only the low half carries the value.
            mask = 0xFFFFFFFF if slot == 0 and tos in ("itos", "ftos") else 0xFFFFFFFFFFFFFFFF
            if slot == 1 and tos in ("ltos", "dtos"):
                mask = 0            # the unused second word of a long/double in a register
        if mask and (have & mask) != (want & mask):
            return f"slot {slot} = {have & mask:#x}, expected {want & mask:#x}"
    r14 = observed["r14"]
    for index, (width, value) in locals_.items():
        offset = r14 - 8 * index - LOCALS
        if int.from_bytes(observed["locals"][offset:offset + width], "little") != value & ((1 << 8 * width) - 1):
            return f"local {index} differs"
    for address, (width, value) in heap.items():
        offset = address - st.array
        if int.from_bytes(observed["heap"][offset:offset + width], "little") != value:
            return "array element differs"
    return None


def check_sequence(emulator, models_, archive_bytes, handler, states, trials, rng, kind="int"):
    try:
        code = translate(archive_bytes)
    except Exception as error:                      # noqa: BLE001 - reported per instruction
        return "untranslated", dict(error=str(error)[:120])
    tested, failure = 0, None
    for _ in range(trials):
        st = State(rng, len(archive_bytes), kind)
        st.code = bytes(archive_bytes) + st.code[len(archive_bytes):]
        expected = interpret(models_, code, st)
        if expected is None:
            continue
        observed = emulator.run(handler, st)
        if observed.get("advance") not in (None, len(archive_bytes)):
            return "width", dict(advance=observed.get("advance"), expected=len(archive_bytes))
        tested += 1
        reason = compare_sequence(expected, observed, st, states)
        if reason:
            failure = failure or reason
    if not tested:
        return "untested", dict(emitted=code.hex())
    if failure:
        return "mismatch", dict(reason=failure, emitted=code.hex()[:80])
    return "ok", dict(trials=tested, emitted_ops=len(code))


_CONDITIONS = {
    0x99: lambda st: s32(st.stack[0]) == 0, 0x9A: lambda st: s32(st.stack[0]) != 0,
    0x9B: lambda st: s32(st.stack[0]) < 0, 0x9C: lambda st: s32(st.stack[0]) >= 0,
    0x9D: lambda st: s32(st.stack[0]) > 0, 0x9E: lambda st: s32(st.stack[0]) <= 0,
    0x9F: lambda st: s32(st.stack[1]) == s32(st.stack[0]), 0xA0: lambda st: s32(st.stack[1]) != s32(st.stack[0]),
    0xA1: lambda st: s32(st.stack[1]) < s32(st.stack[0]), 0xA2: lambda st: s32(st.stack[1]) >= s32(st.stack[0]),
    0xA3: lambda st: s32(st.stack[1]) > s32(st.stack[0]), 0xA4: lambda st: s32(st.stack[1]) <= s32(st.stack[0]),
    0xA5: lambda st: u64(st.stack[1]) == u64(st.stack[0]), 0xA6: lambda st: u64(st.stack[1]) != u64(st.stack[0]),
    0xA7: lambda st: True, 0xC8: lambda st: True,
    0xC6: lambda st: u64(st.stack[0]) == 0, 0xC7: lambda st: u64(st.stack[0]) != 0,
}
_BRANCH_POPS = {**{op: 1 for op in range(0x99, 0x9F)}, **{op: 2 for op in range(0x9F, 0xA7)},
                0xA7: 0, 0xC8: 0, 0xC6: 1, 0xC7: 1}


def check_branch(emulator, archive, standard, handler, states, trials, rng):
    """Branches: the handler must jump by the displacement exactly when the condition holds."""
    width = 4 if standard == 0xC8 else 2
    taken = not_taken = 0
    for trial in range(trials):
        st = State(rng, 1 + width, "int")
        # Make equal / zero / null operands common so both outcomes occur.
        if trial % 3 == 0:
            st.stack[0] = st.stack[1] if trial % 2 else 0
        displacement = rng.randrange(8, 0x200)
        st.code = bytes([archive]) + displacement.to_bytes(width, "big") + bytes(8)
        observed = emulator.run(handler, st)
        if "table" not in observed:
            return "mismatch", dict(reason="no dispatch: " + observed.get("error", "left the handler"))
        want = _CONDITIONS[standard](st)
        expected_advance = displacement if want else 1 + width
        if observed["advance"] != expected_advance:
            return "mismatch", dict(reason=f"advance {observed['advance']}, expected {expected_advance} "
                                           f"(condition {'true' if want else 'false'})")
        if observed["rsp"] != observed["rsp0"] + 8 * _BRANCH_POPS[standard]:
            return "mismatch", dict(reason="popped a different number of operands")
        taken += want
        not_taken += not want
    if standard not in (0xA7, 0xC8) and (not taken or not not_taken):
        return "untested", dict(taken=taken, not_taken=not_taken)
    return "ok", dict(taken=taken, not_taken=not_taken)


def _is_stop_stub(emulator, handler):
    """HotSpot's plain lookupswitch template only calls stop(): the JVM rewrites it at link time."""
    insns = list(MD.disasm(emulator.process.read(handler, 160), handler))[:40]
    return any(i.mnemonic == "hlt" for i in insns) and any(i.mnemonic == "call" for i in insns)


def check_switch(emulator, archive, standard, handler, trials, rng):
    """tableswitch/lookupswitch: the handler must jump where the decoder's reading of the table says."""
    if standard == 0xAB and _is_stop_stub(emulator, handler):
        return "rewritten", dict(note="stop() stub: HotSpot rewrites lookupswitch to fast_linearswitch/"
                                      "fast_binaryswitch before it runs; those forms are checked")
    for trial in range(trials):
        st = State(rng, 1, "int")
        default = rng.randrange(0x100, 0x200)
        if standard == 0xAA:
            low = rng.randrange(-5, 5)
            offsets = [rng.randrange(0x200, 0x400) for _ in range(rng.randrange(1, 6))]
            body = struct.pack(">3i", default, low, low + len(offsets) - 1) + b"".join(struct.pack(">i", o) for o in offsets)
            key = rng.randrange(low - 2, low + len(offsets) + 2)
            want = offsets[key - low] if low <= key < low + len(offsets) else default
        else:
            keys = sorted(rng.sample(range(-50, 50), rng.randrange(1, 6)))
            pairs = [(k, rng.randrange(0x200, 0x400)) for k in keys]
            body = struct.pack(">2i", default, len(pairs)) + b"".join(struct.pack(">2i", k, o) for k, o in pairs)
            key = rng.choice(keys) if rng.random() < 0.7 else rng.randrange(-60, 60)
            want = dict(pairs).get(key, default)
        st.code = bytes([archive, 0, 0, 0]) + body + bytes(8)     # cursor 0: table starts at 4
        st.stack[0] = u32(key)
        observed = emulator.run(handler, st)
        if "table" not in observed:
            return "mismatch", dict(reason="no dispatch: " + observed.get("error", "left the handler"))
        if observed["advance"] != want:
            return "mismatch", dict(reason=f"key {key}: advance {observed['advance']}, expected {want}")
    return "ok", dict(trials=trials)


def check_wide(emulator, models_, inner, handler, states, trials, rng):
    """wide <op> <u2 index> [<s2 const>]: same effect as the narrow instruction on that local."""
    standard = rc.INSTRUCTIONS[inner][1]
    if standard not in models_:
        return "untested", {}
    failure = None
    for _ in range(trials):
        st = State(rng, 6, "int")
        index = rng.randrange(1, 40)
        const = rng.randrange(-0x8000, 0x8000)
        st.code = bytes([0x23, inner]) + index.to_bytes(2, "big") + (const & 0xFFFF).to_bytes(2, "big") + bytes(6)
        narrow = _View(st.stack, st, bytes([standard, index, 0]), {})
        expected = models_[standard](narrow)
        if expected is None:
            continue
        if standard == 0x84:
            expected = Result(0, locals_={index: (4, u32(s32(st.locals[index]) + const))})
        expected.advance = 6 if inner == 0x8A else 4
        observed = emulator.run(handler, st)
        if observed.get("advance") != expected.advance:
            return "mismatch", dict(reason=f"advance {observed.get('advance')}, expected {expected.advance}")
        reason = compare(expected, observed, st, states)
        failure = failure or reason
    return ("mismatch", dict(reason=failure)) if failure else ("ok", dict(trials=trials))


def translation_cases():
    """(label, archive bytes, kind) for every transform selector, known or not."""
    for prefix, kind in ((0x7D, "int"), (0x4F, "int"), *((op, "int") for op in sorted(rc.LONG_TRANSFORMS))):
        for selector in range(256):
            yield f"{prefix:02x}/{selector:02x}", bytes([prefix, selector]), kind


def main(argv=None):
    cli = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    cli.add_argument("--trials", type=int, default=48)
    cli.add_argument("--opcodes", help="comma-separated archive opcodes (hex)")
    cli.add_argument("--json", help="write the full report here")
    cli.add_argument("--process", default="stalzonew.exe")
    cli.add_argument("--branches", action="store_true", help="with --opcodes: also check branches")
    cli.add_argument("--transforms", action="store_true", help="with --opcodes: also check transforms")
    args = cli.parse_args(argv)
    models_ = models()
    rng = random.Random(1)
    wanted = {int(x, 16) for x in args.opcodes.split(",")} if args.opcodes else None
    rows = []
    with Process(args.process) as process:
        emulator = Emulator(process)
        table = emulator.jvm.base + ENTRY_TABLE      # the entry table is the vtos table
        states = emulator.table_states(table)
        handlers = {op: process.ptr(table + 8 * op) for op in range(256)}
        for archive, (width, standard) in sorted(rc.INSTRUCTIONS.items()):
            if wanted and archive not in wanted:
                continue
            if standard not in models_:
                continue
            verdict, details = check(emulator, models_, archive, width, standard, handlers[archive],
                                     states, args.trials, rng)
            rows.append(dict(archive=f"{archive:#04x}", width=width, mapped=name(standard),
                             verdict=verdict, **details))
            print(f"{archive:#04x} w{width} {name(standard):12} {verdict:9} "
                  + json.dumps(details, ensure_ascii=False), flush=True)
        if not args.opcodes or args.branches:
            for archive, standard in sorted(rc.BRANCHES.items()):
                verdict, details = check_branch(emulator, archive, standard, handlers[archive], states,
                                                args.trials, rng)
                rows.append(dict(archive=f"{archive:#04x}", mapped=f"branch {standard:#04x}",
                                 verdict=verdict, **details))
                print(f"{archive:#04x} branch {standard:#04x} {verdict:9} {json.dumps(details)}", flush=True)
        if not args.opcodes or args.branches:
            for archive, standard in sorted(rc.SWITCHES.items()):
                verdict, details = check_switch(emulator, archive, standard, handlers[archive], args.trials, rng)
                rows.append(dict(archive=f"{archive:#04x}", mapped=name(standard) if standard in NAMES else
                                 ("tableswitch" if standard == 0xAA else "lookupswitch"), verdict=verdict, **details))
                print(f"{archive:#04x} switch {standard:#04x} {verdict:9} {json.dumps(details)}", flush=True)
            for inner in sorted(rc.WIDE_OPCODES):
                verdict, details = check_wide(emulator, models_, inner, handlers[0x23], states, args.trials, rng)
                rows.append(dict(archive=f"0x23 {inner:#04x}", mapped="wide " + name(rc.INSTRUCTIONS[inner][1]),
                                 verdict=verdict, **details))
                print(f"0x23 {inner:#04x} wide {name(rc.INSTRUCTIONS[inner][1]):10} {verdict:9} {json.dumps(details)}",
                      flush=True)
        if not args.opcodes or args.transforms:
            for label, archive_bytes, kind in translation_cases():
                verdict, details = check_sequence(emulator, models_, archive_bytes, handlers[archive_bytes[0]],
                                                  states, max(8, args.trials // 4), rng, kind)
                rows.append(dict(archive=label, mapped="transform", verdict=verdict, **details))
                if verdict != "ok":
                    print(f"{label} transform {verdict:9} {json.dumps(details)}", flush=True)
    counts = {}
    for row in rows:
        counts[row["verdict"]] = counts.get(row["verdict"], 0) + 1
    print(counts)
    if args.json:
        with open(args.json, "w", encoding="utf-8") as out:
            json.dump(dict(counts=counts, rows=rows), out, indent=1)
    return 0 if not counts.get("mismatch") and not counts.get("width") and not counts.get("untranslated") else 1


if __name__ == "__main__":
    sys.exit(main())
