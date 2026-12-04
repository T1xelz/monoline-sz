package sz.remapper.processor.impl

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertTrue
import org.objectweb.asm.Opcodes.ACC_PUBLIC
import org.objectweb.asm.Opcodes.GETFIELD
import org.objectweb.asm.Opcodes.PUTFIELD
import org.objectweb.asm.tree.FieldInsnNode
import org.objectweb.asm.tree.LdcInsnNode
import org.objectweb.asm.tree.MethodNode

class EntityAffiliationProcessorTest {
    @Test
    fun serializedFieldsAreSelectedByKeyOwnerAndDirection() {
        val method = MethodNode(ACC_PUBLIC, "save", "()V", null, null)
        method.instructions.add(LdcInsnNode("Id"))
        method.instructions.add(FieldInsnNode(GETFIELD, "Other", "wrongOwner", "Ljava/lang/String;"))
        method.instructions.add(FieldInsnNode(PUTFIELD, "Faction", "wrongDirection", "Ljava/lang/String;"))
        method.instructions.add(FieldInsnNode(GETFIELD, "Faction", "id", "Ljava/lang/String;"))
        method.instructions.add(LdcInsnNode("parentAllianceId"))
        method.instructions.add(FieldInsnNode(GETFIELD, "Faction", "parent", "Ljava/lang/String;"))

        val processor = EntityAffiliationProcessor()
        assertEquals("id", processor.fieldsAfterKey(method, "Id", "Faction", GETFIELD).single().name)
        assertEquals("parent", processor.fieldsAfterKey(method, "parentAllianceId", "Faction", GETFIELD).single().name)
    }

    @Test
    fun missingFieldDoesNotBorrowTheNextKeysValue() {
        val method = MethodNode(ACC_PUBLIC, "save", "()V", null, null)
        method.instructions.add(LdcInsnNode("Id"))
        method.instructions.add(LdcInsnNode("parentAllianceId"))
        method.instructions.add(FieldInsnNode(GETFIELD, "Faction", "parent", "Ljava/lang/String;"))

        assertTrue(EntityAffiliationProcessor().fieldsAfterKey(method, "Id", "Faction", GETFIELD).isEmpty())
    }

    @Test
    fun repeatedKeyPreservesAmbiguityForUniqueCheck() {
        val method = MethodNode(ACC_PUBLIC, "load", "()V", null, null)
        for (name in listOf("first", "second")) {
            method.instructions.add(LdcInsnNode("name"))
            method.instructions.add(FieldInsnNode(PUTFIELD, "Alliance", name, "Ljava/lang/String;"))
        }

        assertEquals(listOf("first", "second"),
            EntityAffiliationProcessor().fieldsAfterKey(method, "name", "Alliance", PUTFIELD).map { it.name })
    }
}
