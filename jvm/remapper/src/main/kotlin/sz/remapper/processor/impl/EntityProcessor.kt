package sz.remapper.processor.impl

import org.objectweb.asm.Opcodes.*
import org.objectweb.asm.Type
import org.objectweb.asm.tree.AbstractInsnNode
import org.objectweb.asm.tree.InsnNode
import org.objectweb.asm.tree.MethodInsnNode
import org.objectweb.asm.tree.MethodNode
import org.objectweb.asm.tree.VarInsnNode
import sz.remapper.analysis.CodecCompiler
import sz.remapper.analysis.CodecOp
import sz.remapper.analysis.CodecProgram
import sz.remapper.asm.nextReal
import sz.remapper.asm.realInsns
import sz.remapper.model.FieldPath
import sz.remapper.processor.MappingContext
import sz.remapper.processor.MatchException
import sz.remapper.processor.Processor

/**
 * Entity, World and the entity position.
 *
 * Entity: the superclass of EntityPlayer whose code formats
 * `"x=%.2f, y=%.2f, z=%.2f"` (its toString). World: the type of Entity's only
 * one-argument constructor.
 *
 * Position: the game never stores coordinates in plain form. toString passes, in order
 * x, y, z, `post(doubleToRawLongBits(getter()))` to String.format. Each getter returns
 * `xor(rawField)` and the shared helper `xor(D)D` returns
 * `longBitsToDouble(doubleToRawLongBits(d) ^ keyField)`. So
 * `coordinate = post(bits(raw) ^ key)`. The post code is compiled to a program; raw and
 * key fields are resolved per variant through holders.
 */
class EntityProcessor : Processor() {
    override val requires = setOf("EntityPlayer")
    override val produces = setOf(
        "Entity", "World", "Entity.positionKey",
        "Entity.rawX", "Entity.rawY", "Entity.rawZ", "Entity.x", "Entity.y", "Entity.z",
    )

    private val format = "x=%.2f, y=%.2f, z=%.2f"

    override fun run(ctx: MappingContext) {
        val player = ctx.className("EntityPlayer")
        val chain = ctx.index.superChain(player)
        val entity = ctx.unique(
            "EntityPlayer super formatting \"$format\"",
            ctx.index.sitesWithString { it.contains(format) }.map { it.owner }.filter { it in chain && it != player },
        )
        ctx.putClass("Entity", entity, "EntityPlayer super whose toString formats \"$format\"")

        val ctors = ctx.pool.any(entity)!!.node.methods.filter { it.name == "<init>" }
        val worldType = ctx.unique("Entity constructor (LWorld;)V", ctors.mapNotNull { m ->
            val args = Type.getArgumentTypes(m.desc)
            args.singleOrNull()?.takeIf { it.sort == Type.OBJECT }?.internalName
        })
        ctx.check(ctors.size == 1) { "Entity has ${ctors.size} constructors, expected only (LWorld;)V" }
        ctx.putClass("World", worldType, "argument of the only Entity constructor")

        // Per body: getters and post programs from toString, raw and key paths.
        val raw = List(3) { LinkedHashMap<Int?, FieldPath>() }
        val key = LinkedHashMap<Int?, FieldPath>()
        var getters: List<String>? = null
        var programs: List<CodecProgram>? = null
        for (body in ctx.pool.bodies(entity)) {
            val toString = ctx.unique("toString with \"$format\" in $body",
                body.node.methods.filter { m -> m.realInsns().any { (it as? org.objectweb.asm.tree.LdcInsnNode)?.cst.let { c -> c is String && c.contains(format) } } })
            val coords = coordinateReads(ctx, entity, toString)
            ctx.check(coords.size == 3) { "$body toString reads ${coords.size} coordinate getters, expected 3" }
            val names = coords.map { it.first }
            val progs = coords.map { it.second }
            ctx.check(getters == null || getters == names) { "coordinate getters differ in $body: $names vs $getters" }
            ctx.check(programs == null || programs == progs) { "coordinate transforms differ in $body" }
            getters = names; programs = progs

            var helper: String? = null
            names.forEachIndexed { i, g ->
                val site = ctx.site(body, g, "()D")
                val reads = ctx.fields.accesses(site).filter { !it.isWrite }.map { it.path }.distinct()
                val r = ctx.unique("raw coordinate read in $site", reads.filter { valueDesc(it) == "D" })
                ctx.check(reads.size == 1) { "$site reads more than its raw coordinate: $reads" }
                raw[i][body.variant] = r
                val calls = site.method.realInsns().filterIsInstance<MethodInsnNode>()
                    .filter { it.owner == entity && it.desc == "(D)D" && it.opcode == INVOKEVIRTUAL }
                val h = ctx.unique("xor helper called by $site", calls.map { it.name })
                ctx.check(helper == null || helper == h) { "coordinate getters use different helpers in $body" }
                helper = h
            }
            val hs = ctx.site(body, helper!!, "(D)D")
            val ops = hs.method.realInsns()
            ctx.check(ops.count { it.opcode == LXOR } == 1) { "$hs is not a single XOR" }
            ctx.check(ops.any { it is MethodInsnNode && it.name == "doubleToRawLongBits" } &&
                ops.any { it is MethodInsnNode && it.name == "longBitsToDouble" }) { "$hs does not XOR raw bits" }
            val keyReads = ctx.fields.accesses(hs).filter { !it.isWrite }.map { it.path }.distinct()
            key[body.variant] = ctx.unique("key read in $hs", keyReads.filter { valueDesc(it) == "J" })
            ctx.check(keyReads.size == 1) { "$hs reads more than the key: $keyReads" }
        }

        ctx.putField("Entity.positionKey", "Entity", "J", false, key, "long XORed into every coordinate by the helper used by the toString coordinate getters")
        val axes = listOf("X", "Y", "Z")
        axes.forEachIndexed { i, a ->
            ctx.putField("Entity.raw$a", "Entity", "D", false, raw[i], "field returned (through the XOR helper) by coordinate getter #${i + 1} of toString")
            ctx.putDerived(
                "Entity.${a.lowercase()}", "Entity", "Entity.raw$a", "Entity.positionKey", programs!![i],
                "toString argument ${a.lowercase()}: post(bits(${getters!![i]}())) with ${getters[i]}() = raw ^ key",
            )
        }
    }

    /**
     * In toString, every `INVOKEVIRTUAL entity.g()D` followed by straight-line code from
     * `doubleToRawLongBits` to `longBitsToDouble`: returns (g, compiled post program) in order.
     */
    private fun coordinateReads(ctx: MappingContext, entity: String, m: MethodNode): List<Pair<String, CodecProgram>> {
        val out = ArrayList<Pair<String, CodecProgram>>()
        for (insn in m.realInsns()) {
            if (insn !is MethodInsnNode || insn.opcode != INVOKEVIRTUAL || insn.owner != entity || insn.desc != "()D") continue
            val start = insn.nextReal() as? MethodInsnNode
            if (start == null || start.name != "doubleToRawLongBits") continue
            val segment = ArrayList<AbstractInsnNode>()
            var cur: AbstractInsnNode? = start
            while (cur != null) {
                segment += cur
                if (cur is MethodInsnNode && cur.name == "longBitsToDouble") break
                cur = cur.nextReal()
            }
            ctx.check(cur != null) { "no longBitsToDouble after ${insn.name}()D in toString" }
            out += insn.name to compilePost(ctx, segment)
        }
        return out
    }

    /** Wraps `D -> D` straight-line code into a codec-shaped method and compiles it. */
    private fun compilePost(ctx: MappingContext, segment: List<AbstractInsnNode>): CodecProgram {
        val m = MethodNode(ACC_PUBLIC, "post", "(DI)D", null, null)
        m.instructions.add(VarInsnNode(DLOAD, 1))
        segment.forEach { m.instructions.add(it.clone(emptyMap())) }
        m.instructions.add(InsnNode(DRETURN))
        return try {
            CodecCompiler.compile(m)
        } catch (e: CodecCompiler.Rejected) {
            throw MatchException("coordinate transform not compilable: ${e.message}")
        }.also { p -> ctx.check(p.insns.none { it.op == CodecOp.KEY }) { "transform uses a key" } }
    }

    companion object {
        /** Value type a path yields: the field type, or the holder getter's return type. */
        fun valueDesc(p: FieldPath): String = when (p) {
            is FieldPath.Direct -> p.desc
            is FieldPath.Virtual -> Type.getReturnType(p.getterDesc).descriptor
        }
    }
}
