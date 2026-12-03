package sz.remapper.asm

import org.objectweb.asm.Handle
import org.objectweb.asm.Opcodes
import org.objectweb.asm.Type
import org.objectweb.asm.tree.AbstractInsnNode
import org.objectweb.asm.tree.ClassNode
import org.objectweb.asm.tree.FieldInsnNode
import org.objectweb.asm.tree.FieldNode
import org.objectweb.asm.tree.IntInsnNode
import org.objectweb.asm.tree.InvokeDynamicInsnNode
import org.objectweb.asm.tree.LdcInsnNode
import org.objectweb.asm.tree.MethodInsnNode
import org.objectweb.asm.tree.MethodNode
import org.objectweb.asm.tree.TypeInsnNode

/** Instruction helpers. "Real" instructions skip labels, line numbers, frames and NOPs. */

fun MethodNode.realInsns(): List<AbstractInsnNode> =
    instructions.filter { it.opcode >= 0 && it.opcode != Opcodes.NOP }

fun AbstractInsnNode.nextReal(): AbstractInsnNode? {
    var cur = next
    while (cur != null && (cur.opcode < 0 || cur.opcode == Opcodes.NOP)) cur = cur.next
    return cur
}

fun AbstractInsnNode.prevReal(): AbstractInsnNode? {
    var cur = previous
    while (cur != null && (cur.opcode < 0 || cur.opcode == Opcodes.NOP)) cur = cur.previous
    return cur
}

/** Integer constant pushed by this instruction, if it is a plain int push. */
fun AbstractInsnNode.intConst(): Int? = when (opcode) {
    in Opcodes.ICONST_M1..Opcodes.ICONST_5 -> opcode - Opcodes.ICONST_0
    Opcodes.BIPUSH, Opcodes.SIPUSH -> (this as IntInsnNode).operand
    Opcodes.LDC -> (this as LdcInsnNode).cst as? Int
    else -> null
}

/** String constants used by a method: LDC strings and string bootstrap arguments of invokedynamic. */
fun MethodNode.strings(): List<String> {
    val out = ArrayList<String>()
    for (insn in instructions) {
        when (insn) {
            is LdcInsnNode -> (insn.cst as? String)?.let(out::add)
            is InvokeDynamicInsnNode -> insn.bsmArgs.forEach { arg -> (arg as? String)?.let(out::add) }
        }
    }
    return out
}

fun ClassNode.strings(): List<String> = methods.flatMap { it.strings() }

fun MethodNode.isStatic(): Boolean = access and Opcodes.ACC_STATIC != 0
fun FieldNode.isStatic(): Boolean = access and Opcodes.ACC_STATIC != 0
fun ClassNode.isInterface(): Boolean = access and Opcodes.ACC_INTERFACE != 0
fun ClassNode.method(name: String, desc: String): MethodNode? = methods.firstOrNull { it.name == name && it.desc == desc }
fun ClassNode.field(name: String, desc: String): FieldNode? = fields.firstOrNull { it.name == name && it.desc == desc }

/** Internal names of every object type mentioned by a descriptor (arrays unwrapped). */
fun descTypes(desc: String): List<String> {
    val types = if (desc.startsWith("(")) {
        val m = Type.getMethodType(desc)
        m.argumentTypes.toList() + m.returnType
    } else {
        listOf(Type.getType(desc))
    }
    return types.mapNotNull { t ->
        val e = if (t.sort == Type.ARRAY) t.elementType else t
        if (e.sort == Type.OBJECT) e.internalName else null
    }
}

/** Every class name an instruction points at (owners, descriptors, type operands, class constants). */
fun AbstractInsnNode.referencedTypes(): List<String> = when (this) {
    is FieldInsnNode -> listOf(owner) + descTypes(desc)
    is MethodInsnNode -> listOf(owner.removeArrayPrefix()) + descTypes(desc)
    is TypeInsnNode -> listOf(desc.removeArrayPrefix())
    is LdcInsnNode -> (cst as? Type)?.let { t ->
        val e = if (t.sort == Type.ARRAY) t.elementType else t
        if (e.sort == Type.OBJECT) listOf(e.internalName) else null
    } ?: emptyList()
    is InvokeDynamicInsnNode -> descTypes(desc) + bsmArgs.filterIsInstance<Handle>().map { it.owner }
    else -> emptyList()
}

private fun String.removeArrayPrefix(): String =
    if (startsWith("[")) Type.getType(this).elementType.let { if (it.sort == Type.OBJECT) it.internalName else this } else this

fun MethodNode.signature(): String = name + desc
