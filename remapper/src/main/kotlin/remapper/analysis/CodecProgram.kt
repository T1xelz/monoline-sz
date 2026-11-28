package remapper.analysis

/**
 * A number codec method (`T m(T value, int key)`) compiled into a postfix program.
 *
 * Values live on a stack as 64-bit slots. Ints are kept sign-extended; floats and
 * doubles are kept as their raw IEEE bits, so `doubleToRawLongBits`, `longBitsToDouble`,
 * `floatToRawIntBits` and `intBitsToFloat` compile to nothing. The program reads the
 * input as bits and leaves the result as bits; the caller reinterprets them by [type].
 * Semantics follow the JVM exactly: 32/64-bit wrapping, shift counts masked to 31/63.
 */
enum class CodecOp {
    VALUE, KEY, ICONST, LCONST,
    IADD, ISUB, IMUL, IAND, IOR, IXOR, ISHL, ISHR, IUSHR, INEG,
    LADD, LSUB, LMUL, LAND, LOR, LXOR, LSHL, LSHR, LUSHR, LNEG,
    I2L, L2I, I2B, I2C, I2S,
}

data class CodecInsn(val op: CodecOp, val operand: Long = 0)

/** [type] is the JVM descriptor letter of value and result: I, J, F or D. */
data class CodecProgram(val type: Char, val insns: List<CodecInsn>) {
    /** Reference evaluator; the generated C++ one must agree with it. */
    fun eval(valueBits: Long, key: Int): Long {
        val st = LongArray(insns.size + 1)
        var sp = 0
        fun i(x: Long) = x.toInt()
        for (insn in insns) {
            when (insn.op) {
                CodecOp.VALUE -> st[sp++] = if (type == 'I' || type == 'F') valueBits.toInt().toLong() else valueBits
                CodecOp.KEY -> st[sp++] = key.toLong()
                CodecOp.ICONST, CodecOp.LCONST -> st[sp++] = insn.operand
                CodecOp.INEG -> st[sp - 1] = (-i(st[sp - 1])).toLong()
                CodecOp.LNEG -> st[sp - 1] = -st[sp - 1]
                CodecOp.I2L -> {}
                CodecOp.L2I -> st[sp - 1] = st[sp - 1].toInt().toLong()
                CodecOp.I2B -> st[sp - 1] = st[sp - 1].toInt().toByte().toLong()
                CodecOp.I2C -> st[sp - 1] = (st[sp - 1].toInt() and 0xffff).toLong()
                CodecOp.I2S -> st[sp - 1] = st[sp - 1].toInt().toShort().toLong()
                else -> {
                    val b = st[--sp]
                    val a = st[sp - 1]
                    st[sp - 1] = when (insn.op) {
                        CodecOp.IADD -> (i(a) + i(b)).toLong()
                        CodecOp.ISUB -> (i(a) - i(b)).toLong()
                        CodecOp.IMUL -> (i(a) * i(b)).toLong()
                        CodecOp.IAND -> (i(a) and i(b)).toLong()
                        CodecOp.IOR -> (i(a) or i(b)).toLong()
                        CodecOp.IXOR -> (i(a) xor i(b)).toLong()
                        CodecOp.ISHL -> (i(a) shl i(b)).toLong()
                        CodecOp.ISHR -> (i(a) shr i(b)).toLong()
                        CodecOp.IUSHR -> (i(a) ushr i(b)).toLong()
                        CodecOp.LADD -> a + b
                        CodecOp.LSUB -> a - b
                        CodecOp.LMUL -> a * b
                        CodecOp.LAND -> a and b
                        CodecOp.LOR -> a or b
                        CodecOp.LXOR -> a xor b
                        CodecOp.LSHL -> a shl i(b)
                        CodecOp.LSHR -> a shr i(b)
                        CodecOp.LUSHR -> a ushr i(b)
                        else -> error("unexpected ${insn.op}")
                    }
                }
            }
        }
        check(sp == 1) { "codec program left $sp values" }
        val r = st[0]
        return if (type == 'I' || type == 'F') r.toInt().toLong() else r
    }
}
