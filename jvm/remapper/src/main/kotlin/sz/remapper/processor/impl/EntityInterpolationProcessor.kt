package sz.remapper.processor.impl

import org.objectweb.asm.Opcodes.*
import org.objectweb.asm.Type
import org.objectweb.asm.tree.AbstractInsnNode
import org.objectweb.asm.tree.FieldInsnNode
import org.objectweb.asm.tree.InsnNode
import org.objectweb.asm.tree.MethodInsnNode
import org.objectweb.asm.tree.MethodNode
import org.objectweb.asm.tree.VarInsnNode
import sz.remapper.analysis.CodecCompiler
import sz.remapper.analysis.CodecOp
import sz.remapper.analysis.CodecProgram
import sz.remapper.asm.isStatic
import sz.remapper.asm.method
import sz.remapper.asm.realInsns
import sz.remapper.model.FieldPath
import sz.remapper.processor.MappingContext
import sz.remapper.processor.MatchException
import sz.remapper.processor.Processor

/** The attachment position source identifies previous/current pairs used for rendering. */
class EntityInterpolationProcessor : Processor() {
    override val requires = setOf(
        "Entity", "World", "Entity.positionKey", "Entity.rawX", "Entity.rawY", "Entity.rawZ",
        "Entity.x", "Entity.y", "Entity.z", "EntityPositionSource.getPosition",
    )
    override val produces = setOf(
        "Entity.rawPrevX", "Entity.rawPrevY", "Entity.rawPrevZ", "Entity.prevX", "Entity.prevY", "Entity.prevZ",
        "Entity.getInterpolatedPosition", "Vector3d", "Vector3d.x", "Vector3d.y", "Vector3d.z",
        "World.snapshotEntityPosition",
    )

    override fun run(ctx: MappingContext) {
        val entity = ctx.className("Entity")
        val source = ctx.method("EntityPositionSource.getPosition")
        val sourceBodies = ctx.pool.bodies(source.owner)
        val sourceReads = sourceBodies.map { body ->
            val method = body.node.method(source.name, source.desc) ?: throw MatchException("position source missing in $body")
            val reads = decodedReads(method, entity)
            ctx.check(reads.size == 6) { "$body position source must decode three previous/current pairs, got ${reads.size}" }
            val lerps = method.realInsns().filterIsInstance<MethodInsnNode>().filter { it.opcode == INVOKESTATIC && it.desc == "(FFF)F" }
            ctx.check(lerps.size == 3 && lerps.map { it.owner to it.name }.distinct().size == 1) { "$body position source does not use three identical float lerps" }
            val lerp = lerps.first()
            ctx.pool.bodies(lerp.owner).forEach { lerpBody ->
                val m = lerpBody.node.method(lerp.name, lerp.desc)
                ctx.check(m != null && isLinearInterpolation(m)) { "${lerp.owner}.${lerp.name} is not previous + (current - previous) * alpha" }
            }
            val insns = method.realInsns()
            lerps.forEachIndexed { axis, call ->
                val end = insns.indexOf(call)
                val start = if (axis == 0) 0 else insns.indexOf(lerps[axis - 1]) + 1
                ctx.check(insns.subList(start, end).filterIsInstance<MethodInsnNode>().count { it.owner == entity && it.desc == "()D" } == 2) {
                    "$body interpolation axis $axis does not consume exactly two decoded entity coordinates"
                }
            }
            reads
        }
        val reads = ctx.unique("decoded interpolation getters and programs across source variants", sourceReads)
        val rawPrev = List(3) { LinkedHashMap<Int?, FieldPath>() }
        val currentGetters = ArrayList<String>()
        val previousGetters = ArrayList<String>()
        val previousSetters = ArrayList<String>()
        val axes = listOf("X", "Y", "Z")
        axes.forEachIndexed { axis, letter ->
            val previous = reads[axis * 2]
            val current = reads[axis * 2 + 1]
            val currentMapping = ctx.derived.getValue("Entity.${letter.lowercase()}")
            ctx.check(current.program == currentMapping.program) { "position source current $letter decode differs from Entity.${letter.lowercase()}" }
            val setters = ctx.pool.bodies(entity).map { body ->
                fun raw(getter: String): FieldPath {
                    val site = ctx.site(body, getter, "()D")
                    val fields = ctx.fields.accesses(site).filter { !it.isWrite }.map { it.path }.distinct()
                    val path = ctx.unique("coordinate field read by $site", fields)
                    ctx.check(EntityProcessor.valueDesc(path) == "D") { "$site does not read a double" }
                    val helpers = site.method.realInsns().filterIsInstance<MethodInsnNode>().filter { it.owner == entity && it.desc == "(D)D" }
                    val helper = ctx.unique("coordinate XOR helper in $site", helpers.map { it.name })
                    val helperSite = ctx.site(body, helper, "(D)D")
                    val keys = ctx.fields.accesses(helperSite).filter { !it.isWrite }.map { it.path }.distinct()
                    ctx.check(keys.singleOrNull()?.storage == ctx.field("Entity.positionKey").paths.getValue(body.variant).storage &&
                        helperSite.method.realInsns().count { it.opcode == LXOR } == 1) { "$site does not use the Entity coordinate XOR key" }
                    return path
                }
                val currentPath = raw(current.getter)
                ctx.check(currentPath.storage == ctx.field("Entity.raw$letter").paths.getValue(body.variant).storage) {
                    "$body position source current $letter does not match Entity.raw$letter"
                }
                val previousPath = raw(previous.getter)
                ctx.check(previousPath.storage != currentPath.storage) { "$body previous $letter aliases current $letter" }
                rawPrev[axis][body.variant] = previousPath
                ctx.unique("previous $letter setter in $body", body.node.methods.filter { m ->
                    !m.isStatic() && m.desc == "(D)D" &&
                        ctx.fields.accesses(ctx.site(body, m.name, m.desc)).filter { it.isWrite }.map { it.path.storage }.distinct() == listOf(previousPath.storage)
                }.map { it.name })
            }
            previousGetters += previous.getter
            currentGetters += current.getter
            previousSetters += ctx.unique("previous $letter setter across Entity variants", setters)
            ctx.putField("Entity.rawPrev$letter", "Entity", "D", false, rawPrev[axis], "previous coordinate input #${axis + 1} to attachment interpolation")
            ctx.putDerived("Entity.prev$letter", "Entity", "Entity.rawPrev$letter", "Entity.positionKey", previous.program,
                "decoded previous $letter in previous + (current - previous) * partialTicks; snapshotted from current by World")
        }
        ctx.pool.bodies(entity).forEach { body ->
            ctx.check(rawPrev.map { it.getValue(body.variant).storage }.distinct().size == 3) {
                "previous coordinate fields alias across axes in $body"
            }
        }

        val interpolatedMethods = ctx.pool.bodies(entity).map { body ->
            ctx.unique("double-precision Entity interpolation in $body", body.node.methods.filter { m ->
                !m.isStatic() && Type.getArgumentTypes(m.desc).toList() == listOf(Type.FLOAT_TYPE) &&
                    Type.getReturnType(m.desc).sort == Type.OBJECT && decodedReads(m, entity).map { it.getter } ==
                    axes.indices.flatMap { listOf(previousGetters[it], currentGetters[it], previousGetters[it]) } &&
                    m.realInsns().let { insns -> insns.count { it.opcode == DSUB } == 3 && insns.count { it.opcode == DMUL } == 3 && insns.count { it.opcode == DADD } == 3 }
            }.map { it.name to it.desc })
        }
        val (name, desc) = ctx.unique("Entity interpolation signature across variants", interpolatedMethods)
        ctx.putMethod("Entity.getInterpolatedPosition", "Entity", name, desc, "returns a vector from three double-precision previous + (current - previous) * alpha expressions")
        val vector = ctx.unique("concrete vector constructed by Entity interpolation", ctx.pool.bodies(entity).flatMap { body ->
            body.node.method(name, desc)!!.realInsns().filterIsInstance<MethodInsnNode>().filter { it.name == "<init>" && it.desc == "(DDD)V" }.map { it.owner }
        })
        ctx.putClass("Vector3d", vector, "(DDD) vector constructed by Entity.getInterpolatedPosition")
        axes.forEachIndexed { axis, letter ->
            val paths = ctx.pool.bodies(vector).associate { body ->
                val ctor = body.node.method("<init>", "(DDD)V") ?: throw MatchException("Vector3d constructor missing in $body")
                val f = SkeletonProcessor.constructorStores(ctor, DLOAD, 1 + axis * 2, false).singleOrNull()
                    ?: throw MatchException("Vector3d $letter constructor argument is not a unique direct field in $body")
                ctx.check(f.owner == vector && f.desc == "D") { "Vector3d $letter does not assign its own double field" }
                body.variant to FieldPath.Direct(f.owner, f.name, f.desc, false)
            }
            ctx.putField("Vector3d.${letter.lowercase()}", "Vector3d", "D", false, paths, "argument ${axis + 1} of Vector3d(DDD)")
        }

        val world = ctx.className("World")
        val snapshots = ctx.pool.bodies(world).map { body ->
            ctx.unique("World current-to-previous snapshot in $body", body.node.methods.filter { m ->
                !m.isStatic() && m.desc == "(L$entity;)V" && snapshotMatches(m, entity, reads, previousSetters)
            }.map { it.name })
        }
        ctx.putMethod("World.snapshotEntityPosition", "World", ctx.unique("World snapshot method across variants", snapshots), "(L$entity;)V",
            "copies current XYZ to the three rendering previous-coordinate slots; each transfer decode/encode composition verified")
    }

    private fun snapshotMatches(method: MethodNode, entity: String, reads: List<DecodedCoordinate>, setters: List<String>): Boolean {
        val insns = method.realInsns()
        val calls = insns.filterIsInstance<MethodInsnNode>().filter { it.owner == entity && it.desc in setOf("()D", "(D)D") }
        if (calls.map { it.name } != (0..2).flatMap { listOf(reads[it * 2 + 1].getter, setters[it]) }) {
            return false
        }
        return (0..2).all { axis ->
            val from = insns.indexOf(calls[axis * 2]) + 1
            val to = insns.indexOf(calls[axis * 2 + 1])
            val transfer = compilePost(insns.subList(from, to))
            val previous = reads[axis * 2].program
            val current = reads[axis * 2 + 1].program
            listOf(0L, 1L, -1L, Long.MIN_VALUE, Long.MAX_VALUE, 0x3ff0000000000000L, 0x7ff8000000000001L).all { bits ->
                previous.eval(transfer.eval(bits, 0), 0) == current.eval(bits, 0)
            }
        }
    }

    companion object {
        internal data class DecodedCoordinate(val getter: String, val program: CodecProgram)

        internal fun decodedReads(method: MethodNode, entity: String): List<DecodedCoordinate> {
            val insns = method.realInsns()
            return insns.indices.mapNotNull { index ->
                val call = insns[index] as? MethodInsnNode ?: return@mapNotNull null
                if (call.owner != entity || call.desc != "()D" || call.opcode != INVOKEVIRTUAL) {
                    return@mapNotNull null
                }
                val start = insns.getOrNull(index + 1) as? MethodInsnNode
                if (start?.owner != "java/lang/Double" || start.name != "doubleToRawLongBits") {
                    return@mapNotNull null
                }
                val end = (index + 2 until insns.size).firstOrNull { i ->
                    (insns[i] as? MethodInsnNode)?.let { it.owner == "java/lang/Double" && it.name == "longBitsToDouble" } == true
                } ?: throw MatchException("no double decode end after ${call.owner}.${call.name}")
                DecodedCoordinate(call.name, compilePost(insns.subList(index + 1, end + 1)))
            }
        }

        internal fun compilePost(segment: List<AbstractInsnNode>): CodecProgram {
            val method = MethodNode(ACC_PUBLIC, "post", "(DI)D", null, null)
            method.instructions.add(VarInsnNode(DLOAD, 1))
            segment.forEach { method.instructions.add(it.clone(emptyMap())) }
            method.instructions.add(InsnNode(DRETURN))
            return try {
                CodecCompiler.compile(method)
            } catch (e: CodecCompiler.Rejected) {
                throw MatchException("coordinate decode/transfer not compilable: ${e.message}")
            }.also { program ->
                if (program.insns.any { it.op == CodecOp.KEY }) {
                    throw MatchException("coordinate post transform unexpectedly uses a codec key")
                }
            }
        }

        internal fun isLinearInterpolation(method: MethodNode): Boolean {
            val insns = method.realInsns()
            return insns.map { it.opcode } == listOf(FLOAD, FLOAD, FLOAD, FSUB, FLOAD, FMUL, FADD, FRETURN) &&
                listOf(0, 1, 2, 4).map { (insns[it] as VarInsnNode).`var` } == listOf(0, 1, 0, 2)
        }
    }
}
