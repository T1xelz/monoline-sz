package sz.remapper.analysis

import org.objectweb.asm.Opcodes.*
import org.objectweb.asm.Type
import org.objectweb.asm.tree.LdcInsnNode
import org.objectweb.asm.tree.MethodInsnNode
import org.objectweb.asm.tree.MethodNode
import org.objectweb.asm.tree.VarInsnNode
import sz.remapper.asm.intConst
import sz.remapper.asm.isStatic

/**
 * Compiles a codec method into a [CodecProgram].
 *
 * The method must be straight-line integer/long arithmetic over its two arguments,
 * plus raw bit casts between floating types and their bits. Locals are inlined as
 * expression fragments (the code is pure, so duplication is safe). Anything else —
 * branches, calls, fields, floating arithmetic — is rejected with a reason, never
 * approximated.
 */
object CodecCompiler {
    class Rejected(message: String) : Exception(message)

    private const val MAX_PROGRAM = 4096

    private val bitCasts = setOf(
        "java/lang/Double.doubleToRawLongBits(D)J",
        "java/lang/Double.longBitsToDouble(J)D",
        "java/lang/Float.floatToRawIntBits(F)I",
        "java/lang/Float.intBitsToFloat(I)F",
    )

    /** Codec shape: `T m(T, int)` with T in I, J, F, D. */
    fun isCodecDesc(desc: String): Boolean {
        val t = Type.getMethodType(desc)
        val a = t.argumentTypes
        return a.size == 2 && a[1] == Type.INT_TYPE && a[0] == t.returnType &&
            t.returnType.descriptor in setOf("I", "J", "F", "D")
    }

    fun compile(m: MethodNode): CodecProgram {
        if (m.isStatic() || !isCodecDesc(m.desc)) throw Rejected("not a codec method: ${m.name}${m.desc}")
        val type = Type.getReturnType(m.desc).descriptor[0]
        val wide = type == 'J' || type == 'D'
        val locals = HashMap<Int, List<CodecInsn>>()
        locals[1] = listOf(CodecInsn(CodecOp.VALUE))
        locals[if (wide) 3 else 2] = listOf(CodecInsn(CodecOp.KEY))
        val stack = ArrayDeque<List<CodecInsn>>()

        fun pop() = stack.removeLastOrNull() ?: throw Rejected("stack underflow")
        fun push(f: List<CodecInsn>) {
            if (f.size > MAX_PROGRAM) throw Rejected("program too large")
            stack.addLast(f)
        }
        fun bin(op: CodecOp) { val b = pop(); val a = pop(); push(a + b + CodecInsn(op)) }
        fun un(op: CodecOp) = push(pop() + CodecInsn(op))

        for (insn in m.instructions) {
            val op = insn.opcode
            if (op < 0 || op == NOP) continue
            val c = insn.intConst()
            if (c != null) { push(listOf(CodecInsn(CodecOp.ICONST, c.toLong()))); continue }
            when (op) {
                LCONST_0, LCONST_1 -> push(listOf(CodecInsn(CodecOp.LCONST, (op - LCONST_0).toLong())))
                LDC -> when (val cst = (insn as LdcInsnNode).cst) {
                    is Long -> push(listOf(CodecInsn(CodecOp.LCONST, cst)))
                    else -> throw Rejected("ldc ${cst::class.simpleName}")
                }
                ILOAD, LLOAD, FLOAD, DLOAD -> push(locals[(insn as VarInsnNode).`var`] ?: throw Rejected("unset local ${insn.`var`}"))
                ISTORE, LSTORE, FSTORE, DSTORE -> locals[(insn as VarInsnNode).`var`] = pop()
                IADD -> bin(CodecOp.IADD)
                ISUB -> bin(CodecOp.ISUB)
                IMUL -> bin(CodecOp.IMUL)
                IAND -> bin(CodecOp.IAND)
                IOR -> bin(CodecOp.IOR)
                IXOR -> bin(CodecOp.IXOR)
                ISHL -> bin(CodecOp.ISHL)
                ISHR -> bin(CodecOp.ISHR)
                IUSHR -> bin(CodecOp.IUSHR)
                INEG -> un(CodecOp.INEG)
                LADD -> bin(CodecOp.LADD)
                LSUB -> bin(CodecOp.LSUB)
                LMUL -> bin(CodecOp.LMUL)
                LAND -> bin(CodecOp.LAND)
                LOR -> bin(CodecOp.LOR)
                LXOR -> bin(CodecOp.LXOR)
                LSHL -> bin(CodecOp.LSHL)
                LSHR -> bin(CodecOp.LSHR)
                LUSHR -> bin(CodecOp.LUSHR)
                LNEG -> un(CodecOp.LNEG)
                I2L -> un(CodecOp.I2L)
                L2I -> un(CodecOp.L2I)
                I2B -> un(CodecOp.I2B)
                I2C -> un(CodecOp.I2C)
                I2S -> un(CodecOp.I2S)
                DUP -> { val a = pop(); push(a); push(a) }
                POP -> pop()
                // Category-2 values (long/double) take two slots: pop2/dup2 act on one of them.
                POP2 -> if (isWide(pop(), wide)) Unit else pop()
                DUP2 -> {
                    val a = pop()
                    if (isWide(a, wide)) { push(a); push(a) } else { val b = pop(); push(b); push(a); push(b); push(a) }
                }
                SWAP -> { val b = pop(); val a = pop(); push(b); push(a) }
                INVOKESTATIC -> {
                    val mi = insn as MethodInsnNode
                    if ("${mi.owner}.${mi.name}${mi.desc}" !in bitCasts) throw Rejected("call ${mi.owner}.${mi.name}${mi.desc}")
                    // Values are carried as bits already.
                }
                IRETURN, LRETURN, FRETURN, DRETURN -> {
                    val result = pop()
                    if (stack.isNotEmpty()) throw Rejected("values left on stack at return")
                    return CodecProgram(type, result)
                }
                else -> throw Rejected("opcode $op")
            }
        }
        throw Rejected("no return")
    }

    /**
     * Whether a fragment yields a long/double. Decided by its last instruction; bit casts
     * emit nothing and keep the category (double<->long, float<->int).
     */
    private fun isWide(f: List<CodecInsn>, valueWide: Boolean): Boolean = when (f.last().op) {
        CodecOp.VALUE -> valueWide
        CodecOp.LCONST, CodecOp.LADD, CodecOp.LSUB, CodecOp.LMUL, CodecOp.LAND, CodecOp.LOR, CodecOp.LXOR,
        CodecOp.LSHL, CodecOp.LSHR, CodecOp.LUSHR, CodecOp.LNEG, CodecOp.I2L -> true
        else -> false
    }
}
