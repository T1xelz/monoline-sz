package sz.remapper.processor.impl

import org.objectweb.asm.Opcodes.*
import org.objectweb.asm.Type
import org.objectweb.asm.tree.FieldInsnNode
import org.objectweb.asm.tree.MethodInsnNode
import org.objectweb.asm.tree.VarInsnNode
import sz.remapper.asm.intConst
import sz.remapper.asm.nextReal
import sz.remapper.asm.realInsns
import sz.remapper.model.FieldPath
import sz.remapper.processor.MappingContext
import sz.remapper.processor.MatchException
import sz.remapper.processor.Processor

/**
 * Projection and model-view matrices, and the element layout of Matrix4f.
 *
 * The renderer uploads the camera uniform block with one method that writes two static
 * matrices into a FloatBuffer (`matrix.get(buffer)`, offsets 0 and 16) and then calls
 * `glBufferSubData(GL_UNIFORM_BUFFER, ...)`. The first matrix is the projection, the
 * second the model-view (the block layout the shaders expect; both owners are matrix
 * stacks with "Stack overflow"/"Stack underflow" checks).
 *
 * Matrix4f elements: the 16-float constructor passes argument k (column-major index,
 * JOML order m00 m01 m02 m03 m10 ...) to a setter that stores exactly one float field.
 */
class MatrixProcessor : Processor() {
    override val requires = emptySet<String>()
    override val produces = setOf(
        "Matrix4f", "ProjectionStack", "ModelViewStack",
        "ProjectionStack.current", "ModelViewStack.current", "@projectionMatrix", "@modelViewMatrix",
        "ViewCapture", "ViewCapture.viewProjection", "@viewProjectionMatrix",
    ) + elementKeys

    override fun run(ctx: MappingContext) {
        val uploads = ctx.index.callersOf("org/lwjgl/opengl/GL31", "glBufferSubData", "(IJLjava/nio/FloatBuffer;)V") +
            ctx.index.callersOf("org/lwjgl/opengl/GL15", "glBufferSubData", "(IJLjava/nio/FloatBuffer;)V")
        val found = uploads.distinct().mapNotNull { site ->
            val insns = site.method.realInsns()
            if (insns.none { it.intConstOrNull() == GL_UNIFORM_BUFFER }) return@mapNotNull null
            // GETSTATIC owner.matrix; GETSTATIC buffer; INVOKEVIRTUAL Matrix.get(FloatBuffer)
            val writes = insns.mapNotNull { i ->
                val m = i as? FieldInsnNode ?: return@mapNotNull null
                if (m.opcode != GETSTATIC || Type.getType(m.desc).sort != Type.OBJECT) return@mapNotNull null
                val buf = m.nextReal() as? FieldInsnNode ?: return@mapNotNull null
                if (buf.desc != "Ljava/nio/FloatBuffer;") return@mapNotNull null
                val call = buf.nextReal() as? MethodInsnNode ?: return@mapNotNull null
                if (call.owner != Type.getType(m.desc).internalName || call.desc != "(Ljava/nio/FloatBuffer;)Ljava/nio/FloatBuffer;") null
                else m
            }
            if (writes.size == 2 && writes.map { it.desc }.distinct().size == 1) site to writes else null
        }
        val (site, writes) = ctx.unique("uniform-buffer upload of two static matrices", found)
        val matrix = Type.getType(writes[0].desc).internalName
        ctx.putClass("Matrix4f", matrix, "type of the matrices uploaded by $site")
        listOf("ProjectionStack" to writes[0], "ModelViewStack" to writes[1]).forEach { (k, f) ->
            ctx.check(ctx.classesWithString("Stack overflow").contains(f.owner) && ctx.classesWithString("Stack underflow").contains(f.owner)) {
                "${f.owner} is not a matrix stack"
            }
            ctx.putClass(k, f.owner, "owner of matrix #${if (k == "ProjectionStack") 1 else 2} uploaded by $site")
            ctx.putField("$k.current", k, f.desc, true, mapOf(null to FieldPath.Direct(f.owner, f.name, f.desc, true)),
                "static matrix uploaded at offset ${if (k == "ProjectionStack") 0 else 16} of the camera uniform block")
        }
        ctx.check(writes[0].owner != writes[1].owner) { "both uploaded matrices come from ${writes[0].owner}" }
        ctx.putChain("@projectionMatrix", "Current projection matrix", listOf("ProjectionStack.current"))
        ctx.putChain("@modelViewMatrix", "Current model-view matrix", listOf("ModelViewStack.current"))
        mapViewCapture(ctx, matrix, writes[0], writes[1])

        val body = ctx.pool.bodies(matrix).single()
        val ctor = ctx.site(body, "<init>", "(" + "F".repeat(16) + ")V")
        val insns = ctor.method.realInsns()
        for (k in 0 until 16) {
            val load = insns.filterIsInstance<VarInsnNode>().filter { it.opcode == FLOAD && it.`var` == k + 1 }
            val call = load.singleOrNull()?.nextReal() as? MethodInsnNode
                ?: throw MatchException("argument ${k + 1} of $ctor is not passed straight to a setter")
            ctx.check(call.owner == matrix && call.desc == "(F)L$matrix;") { "argument ${k + 1} of $ctor goes to ${call.owner}.${call.name}${call.desc}" }
            val written = ctx.fields.assignedField(ctx.site(body, call.name, call.desc))
            ctx.check(written is FieldPath.Direct && written.desc == "F" && !written.isStatic && written.owner == matrix) {
                "setter ${call.name}${call.desc} writes $written"
            }
            ctx.putField(elementKeys[k], "Matrix4f", "F", false, mapOf(null to written!!),
                "stored by the setter receiving argument ${k + 1} of the 16-float constructor (column-major index $k)")
        }
        val distinct = elementKeys.map { (ctx.field(it).paths.getValue(null) as FieldPath.Direct).name }.toSet()
        ctx.check(distinct.size == 16) { "Matrix4f elements share fields: $distinct" }
    }

    /**
     * The stacks change during a frame (world, then hand, then GUI), so a reader on another
     * thread sees random matrices. Once per frame, right after the world camera is set up, the
     * renderer stores `copy(projection).mul(modelView)` into a static matrix:
     * `GETSTATIC dst; GETSTATIC projection; INVOKEVIRTUAL set; GETSTATIC modelView; INVOKEVIRTUAL mul`.
     * The world is rendered camera-relative: this matrix maps `position - cameraPosition`.
     */
    private fun mapViewCapture(ctx: MappingContext, matrix: String, projection: FieldInsnNode, modelView: FieldInsnNode) {
        val desc = "L$matrix;"
        fun FieldInsnNode.same(o: FieldInsnNode) = owner == o.owner && name == o.name && desc == o.desc
        val sites = ctx.index.usersOfField(projection.owner, projection.name, projection.desc)
            .filter { it.method.access and ACC_STATIC != 0 }
            .mapNotNull { site ->
                val insns = site.method.realInsns()
                insns.indices.mapNotNull { i ->
                    val dst = insns[i] as? FieldInsnNode ?: return@mapNotNull null
                    val p = insns.getOrNull(i + 1) as? FieldInsnNode
                    val set = insns.getOrNull(i + 2) as? MethodInsnNode
                    val mv = insns.getOrNull(i + 3) as? FieldInsnNode
                    val mul = insns.getOrNull(i + 4) as? MethodInsnNode
                    if (dst.opcode == GETSTATIC && dst.desc == desc && !dst.same(projection) && !dst.same(modelView) &&
                        p != null && p.opcode == GETSTATIC && p.same(projection) &&
                        set != null && set.owner == matrix && Type.getReturnType(set.desc).descriptor == desc &&
                        mv != null && mv.opcode == GETSTATIC && mv.same(modelView) &&
                        mul != null && mul.owner == matrix && Type.getReturnType(mul.desc).descriptor == desc
                    ) site to dst else null
                }.singleOrNull()
            }
        val (site, dst) = ctx.unique("static copy(projection).mul(modelView) into a static matrix", sites)
        ctx.check(ctx.index.usersOfField(dst.owner, dst.name, dst.desc).none { u ->
            u.method.realInsns().any { it is FieldInsnNode && it.opcode == PUTSTATIC && it.owner == dst.owner && it.name == dst.name && u.method.name != "<clinit>" }
        }) { "${dst.owner}.${dst.name} is reassigned outside <clinit>" }
        ctx.putClass("ViewCapture", dst.owner, "owner of the per-frame projection*modelView copy made by $site")
        ctx.putField("ViewCapture.viewProjection", "ViewCapture", desc, true,
            mapOf(null to FieldPath.Direct(dst.owner, dst.name, dst.desc, true)),
            "set to projection * modelView by $site after the world camera setup (camera-relative)")
        ctx.putChain("@viewProjectionMatrix", "Per-frame world projection * model-view (camera-relative)", listOf("ViewCapture.viewProjection"))
    }

    private fun org.objectweb.asm.tree.AbstractInsnNode.intConstOrNull(): Int? = intConst()

    companion object {
        const val GL_UNIFORM_BUFFER = 35345

        /** Column-major element keys: Matrix4f.m<column><row>, index = column * 4 + row. */
        val elementKeys: List<String> = (0 until 16).map { "Matrix4f.m${it / 4}${it % 4}" }
    }
}
