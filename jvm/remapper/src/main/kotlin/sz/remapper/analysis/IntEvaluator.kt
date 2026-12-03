package sz.remapper.analysis

import org.objectweb.asm.Opcodes.*
import org.objectweb.asm.tree.AbstractInsnNode
import org.objectweb.asm.tree.IincInsnNode
import org.objectweb.asm.tree.JumpInsnNode
import org.objectweb.asm.tree.LabelNode
import org.objectweb.asm.tree.LookupSwitchInsnNode
import org.objectweb.asm.tree.MethodNode
import org.objectweb.asm.tree.TableSwitchInsnNode
import org.objectweb.asm.tree.VarInsnNode
import sz.remapper.asm.intConst

/**
 * Straight-line integer evaluator for the key prologue of field-holder accessors.
 *
 * Holder accessors look like `key = f(a, b); switch (key) { case K: ... }`. The exact
 * mixing function is an obfuscator detail that may change, so instead of hard-coding
 * it we run the method's own int arithmetic up to its first switch and read the
 * branch taken. Anything outside the supported subset aborts with null, so a changed
 * prologue fails loudly instead of producing a wrong branch.
 */
object IntEvaluator {
    /**
     * Where the key dispatch led. [body] is the first instruction of the selected branch.
     * [isDefault] is true when a switch fell to its default label.
     */
    class SwitchResult(val key: Int?, val body: AbstractInsnNode, val isDefault: Boolean)

    /**
     * Runs [method] with the given int locals until the key dispatch.
     * Returns null if the prologue uses anything outside the supported int subset.
     */
    fun evaluateFirstSwitch(method: MethodNode, intArgs: Map<Int, Int>): SwitchResult? {
        val locals = HashMap<Int, Int>(intArgs)
        val stack = ArrayDeque<Int?>()
        var insn: AbstractInsnNode? = method.instructions.first
        var steps = 0

        fun pop(): Int? = stack.removeLastOrNull()
        fun binary(op: (Int, Int) -> Int): Boolean {
            val b = pop() ?: return false
            val a = pop() ?: return false
            stack.addLast(op(a, b))
            return true
        }

        while (insn != null) {
            if (++steps > 10_000) return null
            val op = insn.opcode
            if (op < 0 || op == NOP) {
                insn = insn.next
                continue
            }
            val c = insn.intConst()
            if (c != null) {
                stack.addLast(c)
                insn = insn.next
                continue
            }
            val ok = when (op) {
                ILOAD -> locals[(insn as VarInsnNode).`var`]?.let { stack.addLast(it); true } ?: false
                ISTORE -> pop()?.let { locals[(insn as VarInsnNode).`var`] = it; true } ?: false
                IINC -> (insn as IincInsnNode).let { i ->
                    locals[i.`var`]?.let { locals[i.`var`] = it + i.incr; true } ?: false
                }
                IADD -> binary { a, b -> a + b }
                ISUB -> binary { a, b -> a - b }
                IMUL -> binary { a, b -> a * b }
                IAND -> binary { a, b -> a and b }
                IOR -> binary { a, b -> a or b }
                IXOR -> binary { a, b -> a xor b }
                ISHL -> binary { a, b -> a shl b }
                ISHR -> binary { a, b -> a shr b }
                IUSHR -> binary { a, b -> a ushr b }
                INEG -> pop()?.let { stack.addLast(-it); true } ?: false
                DUP -> stack.lastOrNull()?.let { stack.addLast(it); true } ?: false
                POP -> pop() != null
                SWAP -> {
                    val b = pop(); val a = pop()
                    if (a == null || b == null) false else { stack.addLast(b); stack.addLast(a); true }
                }
                GOTO -> {
                    insn = (insn as JumpInsnNode).label
                    continue
                }
                IFEQ, IFNE, IFLT, IFGE, IFGT, IFLE -> {
                    val v = pop() ?: return null
                    val taken = when (op) {
                        IFEQ -> v == 0; IFNE -> v != 0; IFLT -> v < 0
                        IFGE -> v >= 0; IFGT -> v > 0; else -> v <= 0
                    }
                    insn = if (taken) (insn as JumpInsnNode).label else insn.next
                    continue
                }
                IF_ICMPEQ, IF_ICMPNE, IF_ICMPLT, IF_ICMPGE, IF_ICMPGT, IF_ICMPLE -> {
                    val b = pop() ?: return null
                    val a = pop() ?: return null
                    val taken = when (op) {
                        IF_ICMPEQ -> a == b; IF_ICMPNE -> a != b; IF_ICMPLT -> a < b
                        IF_ICMPGE -> a >= b; IF_ICMPGT -> a > b; else -> a <= b
                    }
                    insn = if (taken) (insn as JumpInsnNode).label else insn.next
                    continue
                }
                LOOKUPSWITCH -> {
                    val sw = insn as LookupSwitchInsnNode
                    val key = pop() ?: return null
                    val i = sw.keys.indexOf(key)
                    return if (i >= 0) SwitchResult(key, sw.labels[i], false) else SwitchResult(key, sw.dflt, true)
                }
                TABLESWITCH -> {
                    val sw = insn as TableSwitchInsnNode
                    val key = pop() ?: return null
                    val i = key - sw.min
                    return if (key in sw.min..sw.max) SwitchResult(key, sw.labels[i], false)
                    else SwitchResult(key, sw.dflt, true)
                }
                else -> null
            }
            // First instruction outside the int subset: with an empty stack this is the
            // start of the selected branch (if-chain dispatch); otherwise give up.
            if (ok == null) return if (stack.isEmpty() && steps > 1) SwitchResult(null, insn, false) else null
            if (!ok) return null
            insn = insn.next
        }
        return null
    }
}
