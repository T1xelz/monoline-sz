package sz.remapper.processor.impl

import org.objectweb.asm.Opcodes.*
import org.objectweb.asm.Type
import org.objectweb.asm.tree.AbstractInsnNode
import org.objectweb.asm.tree.LdcInsnNode
import org.objectweb.asm.tree.MethodInsnNode
import sz.remapper.asm.method
import sz.remapper.asm.prevReal
import sz.remapper.asm.realInsns
import sz.remapper.processor.MappingContext
import sz.remapper.processor.Processor

/**
 * Camera pitch and yaw of a living entity (declared on LivingBase, between Entity and LivingEntity).
 *
 * The renderer applies the view rotation in a static method `(LPlayer;F)V`:
 * `ModelViewStack.rotate(lerp(prevPitch, pitch, t), 1, 0, 0)` then
 * `ModelViewStack.rotate(lerpAngle(prevYaw, yaw, t) + 180, 0, 1, 0)`. The `()F` getters
 * it calls are pitch (second of the first group) and yaw (second of the second group);
 * their fields are resolved per variant on the class that declares them.
 */
class CameraRotationProcessor : Processor() {
    override val requires = setOf("Entity", "EntityPlayer", "ModelViewStack")
    override val produces = setOf(
        "LivingBase", "LivingBase.getPitch", "LivingBase.getYaw", "LivingBase.pitch", "LivingBase.yaw",
        "LivingBase.getPrevPitch", "LivingBase.getPrevYaw", "LivingBase.prevPitch", "LivingBase.prevYaw",
    )

    override fun run(ctx: MappingContext) {
        val stack = ctx.className("ModelViewStack")
        val entity = ctx.className("Entity")
        val player = ctx.className("EntityPlayer")

        fun isRotate(i: AbstractInsnNode?) = i is MethodInsnNode && i.opcode == INVOKESTATIC && i.owner == stack && i.desc == "(FFFF)V"
        fun axis(call: AbstractInsnNode): List<Int>? {
            val z = call.prevReal(); val y = z?.prevReal(); val x = y?.prevReal()
            return listOf(x, y, z).map { n ->
                when (n?.opcode) { FCONST_0 -> 0; FCONST_1 -> 1; else -> return null }
            }
        }

        val found = ctx.pool.entries.flatMap { e -> e.node.methods.map { e to it } }.mapNotNull { (e, m) ->
            if (m.access and ACC_STATIC == 0 || !m.desc.endsWith("F)V")) return@mapNotNull null
            val args = Type.getArgumentTypes(m.desc)
            if (args.size != 2 || args[0].sort != Type.OBJECT || player !in ctx.index.superChain(args[0].internalName)) return@mapNotNull null
            val insns = m.realInsns()
            val rotates = insns.filter(::isRotate)
            if (rotates.size != 2 || axis(rotates[0]) != listOf(1, 0, 0) || axis(rotates[1]) != listOf(0, 1, 0)) return@mapNotNull null
            if (insns.none { (it as? LdcInsnNode)?.cst == 180.0f }) return@mapNotNull null
            val first = insns.subList(0, insns.indexOf(rotates[0]))
            val second = insns.subList(insns.indexOf(rotates[0]) + 1, insns.indexOf(rotates[1]))
            fun getters(part: List<AbstractInsnNode>) = part.filterIsInstance<MethodInsnNode>()
                .filter { it.opcode == INVOKEVIRTUAL && it.desc == "()F" }
            Triple("${e.name}.${m.name}${m.desc}", getters(first), getters(second))
        }
        ctx.check(found.isNotEmpty()) { "no static view rotation (player, t): rotate(pitch,1,0,0); rotate(yaw+180,0,1,0)" }
        // pitch: prev + (cur - prev) * t  -> calls prev, cur, prev; yaw: lerpAngle(prev, cur, t)
        found.forEach { (s, p, y) ->
            ctx.check(p.size == 3 && p[0].name == p[2].name) { "$s: unexpected pitch interpolation" }
            ctx.check(y.size == 2) { "$s: unexpected yaw interpolation" }
        }
        // Several renderers (world, first-person hand) apply the same rotation; they must agree.
        ctx.unique("previous/current pitch/yaw getters used by view rotations", found.map { (_, p, y) ->
            listOf(p[0].name, p[1].name, y[0].name, y[1].name)
        })
        val (site, pitchCalls, yawCalls) = found.first()

        fun register(key: String, call: MethodInsnNode) {
            val declaring = ctx.index.superChain(call.owner).firstOrNull { ctx.pool.any(it)?.node?.method(call.name, call.desc) != null }
            ctx.check(declaring != null && entity in ctx.index.superChain(declaring) && declaring in ctx.index.superChain(player)) {
                "$site: ${call.name}()F is declared in $declaring, not between EntityPlayer and Entity"
            }
            ctx.putClass("LivingBase", declaring!!, "declares the pitch/yaw getters used by the view rotation $site")
            ctx.putMethod("LivingBase.get$key", "LivingBase", call.name, call.desc, "$key input interpolated by $site")
            ctx.putFieldFromAccessors("LivingBase.${key.replaceFirstChar { it.lowercaseChar() }}", "LivingBase.get$key", null, "returned by LivingBase.get$key")
        }
        register("Pitch", pitchCalls[1])
        register("Yaw", yawCalls[1])
        register("PrevPitch", pitchCalls[0])
        register("PrevYaw", yawCalls[0])
    }
}
