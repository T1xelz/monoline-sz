package sz.remapper.processor.impl

import org.objectweb.asm.Opcodes.*
import org.objectweb.asm.Type
import org.objectweb.asm.tree.FieldInsnNode
import org.objectweb.asm.tree.MethodInsnNode
import org.objectweb.asm.tree.MethodNode
import org.objectweb.asm.tree.TypeInsnNode
import sz.remapper.asm.isStatic
import sz.remapper.asm.realInsns
import sz.remapper.processor.MappingContext
import sz.remapper.processor.Processor

/** Client eye-to-eye visibility includes both terrain and game-object colliders. */
class EntityVisibilityProcessor : Processor() {
    override val requires = setOf("Entity", "World", "LivingEntity", "LivingBase", "Vector3d")
    override val produces = setOf(
        "EntityBase", "Entity.getWorld", "LivingBase.getEyeHeight", "LivingEntity.canSeeEntity",
        "Raycast", "Raycast.canSeeEntity", "Raycast.hasLineOfSight", "Raycast.hasLineOfSightFiltered",
        "BlockRayHit", "World.rayTraceBlocks", "World.rayTraceBlocksFiltered",
    )

    override fun run(ctx: MappingContext) {
        val world = ctx.className("World")
        val entity = ctx.className("Entity")
        val vector = ctx.className("Vector3d")
        val traces = ctx.pool.entries.flatMap { entry -> entry.node.methods.mapNotNull { method ->
            blockRayCall(method, world, entity, vector)?.let { Triple(entry, method, it) }
        } }
        val (entry, trace, blockCall) = ctx.unique("point visibility trace with SEEK_ONLY and terrain raycast", traces)
        ctx.putClass("Raycast", entry.name, "point visibility trace tests blocks and SEEK_ONLY game objects")
        ctx.putMethod("Raycast.hasLineOfSightFiltered", "Raycast", trace.name, trace.desc, "false on terrain hit, otherwise requires no SEEK_ONLY object hit")
        val traceArgs = Type.getArgumentTypes(trace.desc)
        val simpleDesc = Type.getMethodDescriptor(Type.BOOLEAN_TYPE, *traceArgs.dropLast(1).toTypedArray())
        val simple = ctx.unique("visibility trace with default block filter", entry.node.methods.filter { method ->
            method.isStatic() && method.desc == simpleDesc && method.realInsns().filterIsInstance<MethodInsnNode>().any {
                it.owner == entry.name && it.name == trace.name && it.desc == trace.desc
            }
        })
        ctx.putMethod("Raycast.hasLineOfSight", "Raycast", simple.name, simple.desc, "point visibility with null block filter; excludes the supplied observer from object tests")

        val base = ctx.pool.any(entity)!!.node.superName
        ctx.putClass("EntityBase", base, "Entity superclass accepted as the visibility target")
        val visible = ctx.unique("entity eye-to-eye visibility", entry.node.methods.filter { method ->
            method.isStatic() && method.desc == "(L$entity;L$base;)Z" && method.realInsns().filterIsInstance<MethodInsnNode>().any {
                it.owner == entry.name && it.name == trace.name && it.desc == trace.desc
            }
        })
        ctx.putMethod("Raycast.canSeeEntity", "Raycast", visible.name, visible.desc, "client target-state check and eye-to-eye trace with entity-aware block filter")
        val calls = visible.realInsns().filterIsInstance<MethodInsnNode>()
        val getWorld = ctx.unique("observer world getter", calls.filter { it.owner == entity && it.desc == "()L$world;" }.map { it.name })
        ctx.putMethod("Entity.getWorld", "Entity", getWorld, "()L$world;", "world used by the visibility trace")
        val livingBase = ctx.className("LivingBase")
        val eye = ctx.unique("eye-height getter used at both endpoints", calls.filter { it.owner == livingBase && it.desc == "()F" }.map { it.name })
        ctx.putMethod("LivingBase.getEyeHeight", "LivingBase", eye, "()F", "eye height added to each living endpoint Y; nonliving fallback is 0.1")
        val living = ctx.className("LivingEntity")
        val wrappers = ctx.pool.bodies(living).map { body ->
            ctx.unique("LivingEntity visibility delegate in $body", body.node.methods.filter { method ->
                !method.isStatic() && method.desc == "(L$base;)Z" && method.realInsns().filterIsInstance<MethodInsnNode>().let { refs ->
                    refs.size == 1 && refs[0].owner == entry.name && refs[0].name == visible.name && refs[0].desc == visible.desc
                }
            }.map { it.name })
        }
        ctx.putMethod("LivingEntity.canSeeEntity", "LivingEntity", ctx.unique("visibility delegate across variants", wrappers), "(L$base;)Z", "delegates to Raycast.canSeeEntity")

        val hit = Type.getReturnType(blockCall.desc).internalName
        ctx.putClass("BlockRayHit", hit, "terrain raycast result; null means no block hit")
        ctx.putMethod("World.rayTraceBlocksFiltered", "World", blockCall.name, blockCall.desc, "terrain segment query used by line-of-sight, with filters")
        val blockDesc = "(L$vector;L$vector;ZZ)L$hit;"
        val block = ctx.unique("unfiltered terrain raycast delegate", ctx.pool.any(world)!!.node.methods.filter { method ->
            !method.isStatic() && method.desc == blockDesc && method.realInsns().filterIsInstance<MethodInsnNode>().any {
                it.owner == world && it.name == blockCall.name && it.desc == blockCall.desc
            }
        })
        ctx.putMethod("World.rayTraceBlocks", "World", block.name, block.desc, "terrain segment query with two flags; visibility uses false, true")
    }

    companion object {
        internal fun blockRayCall(method: MethodNode, world: String, entity: String, vector: String): MethodInsnNode? {
            val args = Type.getArgumentTypes(method.desc).map { it.descriptor }
            if (!method.isStatic() || Type.getReturnType(method.desc) != Type.BOOLEAN_TYPE ||
                args.size != 9 || args[0] != "L$world;" || args.subList(1, 7) != List(6) { "D" } ||
                args[7] != "L$entity;" || Type.getType(args[8]).sort != Type.OBJECT) {
                return null
            }
            val insns = method.realInsns()
            if (insns.filterIsInstance<TypeInsnNode>().count { it.opcode == NEW && it.desc == vector } != 2 ||
                insns.none { it is FieldInsnNode && it.opcode == GETSTATIC && it.name == "SEEK_ONLY" }) {
                return null
            }
            return insns.filterIsInstance<MethodInsnNode>().singleOrNull { call ->
                val parameters = Type.getArgumentTypes(call.desc).map { it.descriptor }
                call.opcode == INVOKEVIRTUAL && call.owner == world && parameters.size == 6 &&
                    parameters.take(4) == listOf("L$vector;", "L$vector;", "Z", "Z") &&
                    parameters[4] == args[8] && Type.getType(parameters[5]).sort == Type.OBJECT &&
                    Type.getReturnType(call.desc).sort == Type.OBJECT
            }
        }
    }
}
