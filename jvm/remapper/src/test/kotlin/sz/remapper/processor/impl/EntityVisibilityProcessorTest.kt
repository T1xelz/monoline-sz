package sz.remapper.processor.impl

import org.objectweb.asm.Opcodes.*
import org.objectweb.asm.tree.FieldInsnNode
import org.objectweb.asm.tree.MethodInsnNode
import org.objectweb.asm.tree.MethodNode
import org.objectweb.asm.tree.TypeInsnNode
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertNull

class EntityVisibilityProcessorTest {
    private fun trace(access: Int = ACC_STATIC, coordinates: String = "DDDDDD", objectMode: String = "SEEK_ONLY"): MethodNode {
        val method = MethodNode(access, "renamed", "(LW;${coordinates}LE;LF;)Z", null, null)
        repeat(2) { method.instructions.add(TypeInsnNode(NEW, "V")) }
        method.instructions.add(MethodInsnNode(INVOKEVIRTUAL, "W", "terrain", "(LV;LV;ZZLF;LC;)LH;", false))
        method.instructions.add(FieldInsnNode(GETSTATIC, "Mode", objectMode, "LMode;"))
        return method
    }

    @Test
    fun findsSegmentQueryWithBothTerrainAndObjectMode() {
        assertEquals("terrain", EntityVisibilityProcessor.blockRayCall(trace(), "W", "E", "V")?.name)
    }

    @Test
    fun rejectsDifferentModeAndNonstaticMethods() {
        assertNull(EntityVisibilityProcessor.blockRayCall(trace(objectMode = "DEFAULT"), "W", "E", "V"))
        assertNull(EntityVisibilityProcessor.blockRayCall(trace(access = ACC_PUBLIC), "W", "E", "V"))
    }

    @Test
    fun rejectsWrongCoordinateShapeAndAmbiguousTerrainCalls() {
        assertNull(EntityVisibilityProcessor.blockRayCall(trace(coordinates = "DDDDDF"), "W", "E", "V"))
        val ambiguous = trace()
        ambiguous.instructions.add(MethodInsnNode(INVOKEVIRTUAL, "W", "other", "(LV;LV;ZZLF;LC;)LH;", false))
        assertNull(EntityVisibilityProcessor.blockRayCall(ambiguous, "W", "E", "V"))
    }
}
