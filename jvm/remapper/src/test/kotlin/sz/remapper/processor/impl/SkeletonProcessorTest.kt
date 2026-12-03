package sz.remapper.processor.impl

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertTrue
import org.objectweb.asm.Opcodes.*
import org.objectweb.asm.tree.FieldInsnNode
import org.objectweb.asm.tree.InsnNode
import org.objectweb.asm.tree.LabelNode
import org.objectweb.asm.tree.LineNumberNode
import org.objectweb.asm.tree.MethodInsnNode
import org.objectweb.asm.tree.MethodNode
import org.objectweb.asm.tree.TypeInsnNode
import org.objectweb.asm.tree.VarInsnNode

class SkeletonProcessorTest {
    @Test
    fun constructorComponentsFollowArgumentSlotsInsteadOfFieldOrder() {
        val method = MethodNode(ACC_PUBLIC, "<init>", "(FFF)V", null, null)
        val label = LabelNode()
        method.instructions.add(label)
        method.instructions.add(LineNumberNode(12, label))
        store(method, FLOAD, 3, "a", "F")
        store(method, FLOAD, 1, "z", "F")
        store(method, FLOAD, 2, "q", "F")
        method.instructions.add(InsnNode(RETURN))

        assertEquals(listOf("z", "q", "a"), (1..3).map { slot ->
            SkeletonProcessor.constructorStores(method, FLOAD, slot, false).single().name
        })
    }

    @Test
    fun primaryBoneArrayAndItsCountAreDifferentStores() {
        val method = MethodNode(ACC_PUBLIC, "<init>", "([LB;[LB;)V", null, null)
        store(method, ALOAD, 2, "secondary", "[LB;")
        store(method, ALOAD, 1, "primary", "[LB;")
        store(method, ALOAD, 2, "secondaryCount", "I", true)
        store(method, ALOAD, 1, "primaryCount", "I", true)

        assertEquals("primary", SkeletonProcessor.constructorStores(method, ALOAD, 1, false).single().name)
        assertEquals("primaryCount", SkeletonProcessor.constructorStores(method, ALOAD, 1, true).single().name)
        assertTrue(SkeletonProcessor.constructorStores(method, ALOAD, 3, false).isEmpty())
    }

    @Test
    fun ambiguousComponentStoresRemainAmbiguous() {
        val method = MethodNode(ACC_PUBLIC, "<init>", "(F)V", null, null)
        store(method, FLOAD, 1, "a", "F")
        store(method, FLOAD, 1, "b", "F")
        assertEquals(2, SkeletonProcessor.constructorStores(method, FLOAD, 1, false).size)
    }

    @Test
    fun storesOnAnotherReceiverAreNotConstructorFields() {
        val method = MethodNode(ACC_PUBLIC, "<init>", "(F)V", null, null)
        method.instructions.add(VarInsnNode(ALOAD, 4))
        method.instructions.add(VarInsnNode(FLOAD, 1))
        method.instructions.add(FieldInsnNode(PUTFIELD, "Other", "a", "F"))
        assertTrue(SkeletonProcessor.constructorStores(method, FLOAD, 1, false).isEmpty())
    }

    @Test
    fun allocatorReturningStoredPoseIsNotCachedPoseGetter() {
        val getter = MethodNode(ACC_PUBLIC, "cached", "()LPose;", null, null)
        getter.instructions.add(VarInsnNode(ALOAD, 0))
        getter.instructions.add(FieldInsnNode(GETFIELD, "Context", "pose", "LPose;"))
        getter.instructions.add(InsnNode(ARETURN))
        assertTrue(SkeletonProcessor.isDirectReadGetter(getter))

        val allocator = MethodNode(ACC_PUBLIC, "allocate", "()LPose;", null, null)
        allocator.instructions.add(VarInsnNode(ALOAD, 0))
        allocator.instructions.add(TypeInsnNode(NEW, "Pose"))
        allocator.instructions.add(InsnNode(DUP))
        allocator.instructions.add(MethodInsnNode(INVOKESPECIAL, "Pose", "<init>", "()V", false))
        allocator.instructions.add(FieldInsnNode(PUTFIELD, "Context", "pose", "LPose;"))
        allocator.instructions.add(VarInsnNode(ALOAD, 0))
        allocator.instructions.add(FieldInsnNode(GETFIELD, "Context", "pose", "LPose;"))
        allocator.instructions.add(InsnNode(ARETURN))
        assertFalse(SkeletonProcessor.isDirectReadGetter(allocator))
    }

    private fun store(method: MethodNode, opcode: Int, slot: Int, name: String, desc: String, length: Boolean = false) {
        method.instructions.add(VarInsnNode(ALOAD, 0))
        method.instructions.add(VarInsnNode(opcode, slot))
        if (length) {
            method.instructions.add(InsnNode(ARRAYLENGTH))
        }
        method.instructions.add(FieldInsnNode(PUTFIELD, "Fixture", name, desc))
    }
}
