package sz.remapper.processor.impl

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertFailsWith
import kotlin.test.assertTrue
import org.objectweb.asm.Opcodes.*
import org.objectweb.asm.tree.InsnNode
import org.objectweb.asm.tree.LdcInsnNode
import org.objectweb.asm.tree.MethodInsnNode
import org.objectweb.asm.tree.MethodNode
import org.objectweb.asm.tree.VarInsnNode
import sz.remapper.processor.MatchException

class EntityInterpolationProcessorTest {
    @Test
    fun interpolationOrderDistinguishesPreviousFromCurrent() {
        val lerp = MethodNode(ACC_STATIC, "lerp", "(FFF)F", null, null)
        listOf(0, 1, 0).forEach { lerp.instructions.add(VarInsnNode(FLOAD, it)) }
        lerp.instructions.add(InsnNode(FSUB))
        lerp.instructions.add(VarInsnNode(FLOAD, 2))
        lerp.instructions.add(InsnNode(FMUL))
        lerp.instructions.add(InsnNode(FADD))
        lerp.instructions.add(InsnNode(FRETURN))
        assertTrue(EntityInterpolationProcessor.isLinearInterpolation(lerp))
        (lerp.instructions[0] as VarInsnNode).`var` = 1
        assertFalse(EntityInterpolationProcessor.isLinearInterpolation(lerp))
    }

    @Test
    fun decodedCoordinateProgramsPreserveGetterOrderAndRawBits() {
        val method = MethodNode(ACC_PUBLIC, "position", "()V", null, null)
        decode(method, "previous", 13L)
        decode(method, "current", -29L)
        val reads = EntityInterpolationProcessor.decodedReads(method, "Entity")
        assertEquals(listOf("previous", "current"), reads.map { it.getter })
        for (bits in listOf(0L, 1L, -1L, Long.MIN_VALUE, Long.MAX_VALUE)) {
            assertEquals(bits + 13L, reads[0].program.eval(bits, 0))
            assertEquals(bits - 29L, reads[1].program.eval(bits, 0))
        }
    }

    @Test
    fun decodeRejectsUnexpectedFloatingArithmetic() {
        val segment = listOf(InsnNode(DCONST_1), InsnNode(DADD))
        assertFailsWith<MatchException> { EntityInterpolationProcessor.compilePost(segment) }
    }

    private fun decode(method: MethodNode, getter: String, add: Long) {
        method.instructions.add(VarInsnNode(ALOAD, 0))
        method.instructions.add(MethodInsnNode(INVOKEVIRTUAL, "Entity", getter, "()D", false))
        method.instructions.add(MethodInsnNode(INVOKESTATIC, "java/lang/Double", "doubleToRawLongBits", "(D)J", false))
        method.instructions.add(LdcInsnNode(add))
        method.instructions.add(InsnNode(LADD))
        method.instructions.add(MethodInsnNode(INVOKESTATIC, "java/lang/Double", "longBitsToDouble", "(J)D", false))
    }
}
