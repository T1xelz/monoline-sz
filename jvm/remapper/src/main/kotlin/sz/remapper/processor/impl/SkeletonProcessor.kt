package sz.remapper.processor.impl

import org.objectweb.asm.Opcodes.*
import org.objectweb.asm.Type
import org.objectweb.asm.tree.FieldInsnNode
import org.objectweb.asm.tree.MethodNode
import org.objectweb.asm.tree.VarInsnNode
import sz.remapper.asm.isStatic
import sz.remapper.asm.method
import sz.remapper.asm.realInsns
import sz.remapper.model.FieldPath
import sz.remapper.pool.ClassEntry
import sz.remapper.processor.MappingContext
import sz.remapper.processor.MatchException
import sz.remapper.processor.Processor

/** Skeleton data is anchored by validation messages; axes follow constructor arguments. */
class SkeletonProcessor : Processor() {
    override val requires = emptySet<String>()
    override val produces = setOf(
        "Skeleton", "SkeletonState", "Bone", "Vector3f", "Quaternionf", "AnimationContext",
        "AnimationPoseSource", "SkeletonPoseSource",
        "Skeleton.findBone", "Skeleton.getBone", "Skeleton.bones", "Skeleton.boneCount", "Skeleton.defaultPose",
        "Bone.name", "Bone.index", "Bone.parent", "Bone.children",
        "SkeletonState.positions", "SkeletonState.rotations", "SkeletonState.getX", "SkeletonState.getY",
        "SkeletonState.getZ", "SkeletonState.getBoneCount",
        "Vector3f.x", "Vector3f.y", "Vector3f.z", "Quaternionf.x", "Quaternionf.y", "Quaternionf.z", "Quaternionf.w",
        "AnimationContext.getSkeleton", "AnimationContext.getPose", "AnimationContext.getCachedPose",
        "AnimationPoseSource.getSkeleton", "SkeletonPoseSource.getPose",
    )

    override fun run(ctx: MappingContext) {
        val state = ctx.unique("skeleton state copy validation", ctx.classesWithString(COPY_ERROR))
        val animation = ctx.unique("animation context null skeleton validation", ctx.classesWithString(CONTEXT_ERROR))
        ctx.putClass("SkeletonState", state, COPY_ERROR)
        ctx.putClass("AnimationContext", animation, CONTEXT_ERROR)

        val objectArrays = ctx.pool.any(state)!!.node.fields.filter { !it.isStatic() && it.desc.startsWith("[L") }
        ctx.check(objectArrays.size == 2) { "$state must have exactly two object arrays for positions and rotations" }
        val vector = ctx.unique("3-float skeleton state array element", objectArrays.map { Type.getType(it.desc).elementType.internalName }
            .filter { floatFields(ctx.pool.any(it)!!) == 3 })
        val quaternion = ctx.unique("4-float skeleton state array element", objectArrays.map { Type.getType(it.desc).elementType.internalName }
            .filter { floatFields(ctx.pool.any(it)!!) == 4 })
        ctx.putClass("Vector3f", vector, "3-float object array element of SkeletonState")
        ctx.putClass("Quaternionf", quaternion, "4-float object array element of SkeletonState")
        directByDesc(ctx, "SkeletonState.positions", "SkeletonState", "[L$vector;")
        directByDesc(ctx, "SkeletonState.rotations", "SkeletonState", "[L$quaternion;")
        mapComponents(ctx, "Vector3f", listOf("x", "y", "z"))
        mapComponents(ctx, "Quaternionf", listOf("x", "y", "z", "w"))

        val skeleton = ctx.unique("animation context field whose type owns skeleton bone-array constructor",
            ctx.pool.any(animation)!!.node.fields.filter { !it.isStatic() && it.desc.startsWith("L") }.mapNotNull { f ->
                val n = Type.getType(f.desc).internalName
                val cn = ctx.pool.any(n)?.node ?: return@mapNotNull null
                if (cn.methods.any { m ->
                    val args = Type.getArgumentTypes(m.desc)
                    m.name == "<init>" && args.size == 3 && args[0].sort == Type.ARRAY &&
                        args[0].elementType.sort == Type.OBJECT && args[0] == args[1] && args[2].descriptor == "Ljava/util/List;"
                }) n else null
            })
        ctx.putClass("Skeleton", skeleton, "AnimationContext field with constructor (Bone[], Bone[], List)")
        val ctor = ctx.unique("Skeleton bone-array constructor", ctx.pool.any(skeleton)!!.node.methods.filter { m ->
            val args = Type.getArgumentTypes(m.desc)
            m.name == "<init>" && args.size == 3 && args[0].sort == Type.ARRAY && args[0] == args[1] &&
                args[0].elementType.sort == Type.OBJECT && args[2].descriptor == "Ljava/util/List;"
        })
        val bone = Type.getArgumentTypes(ctor.desc)[0].elementType.internalName
        ctx.putClass("Bone", bone, "element of Skeleton constructor's first array")
        constructorField(ctx, "Skeleton.bones", "Skeleton", ctor.desc, 1, false)
        constructorField(ctx, "Skeleton.boneCount", "Skeleton", ctor.desc, 1, true)
        directByDesc(ctx, "Skeleton.defaultPose", "Skeleton", "L$state;")
        directByDesc(ctx, "Bone.name", "Bone", "Ljava/lang/String;")
        directByDesc(ctx, "Bone.index", "Bone", "I")
        directByDesc(ctx, "Bone.parent", "Bone", "L$bone;")
        directByDesc(ctx, "Bone.children", "Bone", "Ljava/util/List;")
        mapMethod(ctx, "Skeleton.findBone", "Skeleton", "(Ljava/lang/String;)L$bone;")
        val boneArray = ctx.field("Skeleton.bones").paths
        mapMethod(ctx, "Skeleton.getBone", "Skeleton", "(I)L$bone;") { body, method ->
            method.realInsns().filterIsInstance<FieldInsnNode>().any { f ->
                val p = boneArray.getValue(body.variant) as FieldPath.Direct
                f.opcode == GETFIELD && f.owner == p.owner && f.name == p.name && f.desc == p.desc
            }
        }
        val positions = ctx.field("SkeletonState.positions").paths
        mapMethod(ctx, "SkeletonState.getBoneCount", "SkeletonState", "()I") { body, method ->
            val p = positions.getValue(body.variant) as FieldPath.Direct
            method.realInsns().let { insns -> insns.any { it.opcode == ARRAYLENGTH } && insns.any {
                it is FieldInsnNode && it.opcode == GETFIELD && it.owner == p.owner && it.name == p.name && it.desc == p.desc
            } }
        }
        listOf("X", "Y", "Z").forEach { axis ->
            val component = ctx.field("Vector3f.${axis.lowercase()}").paths
            mapMethod(ctx, "SkeletonState.get$axis", "SkeletonState", "(I)F") { body, method ->
                val p = component.getValue(body.variant) as FieldPath.Direct
                val array = positions.getValue(body.variant) as FieldPath.Direct
                val fields = method.realInsns().filterIsInstance<FieldInsnNode>()
                fields.size == 2 && fields[0].owner == array.owner && fields[0].name == array.name &&
                    fields[0].desc == array.desc && fields[1].owner == p.owner && fields[1].name == p.name && fields[1].desc == "F"
            }
        }

        mapMethod(ctx, "AnimationContext.getSkeleton", "AnimationContext", "()L$skeleton;") { body, method ->
            ctx.fields.returnedField(ctx.site(body, method.name, method.desc))?.let { fieldDesc(it) == "L$skeleton;" } == true
        }
        mapMethod(ctx, "AnimationContext.getCachedPose", "AnimationContext", "()L$state;") { body, method ->
            isDirectReadGetter(method) &&
                ctx.fields.returnedField(ctx.site(body, method.name, method.desc))?.let { fieldDesc(it) == "L$state;" } == true
        }

        val poseSource = ctx.unique("SkeletonState interface declaring pose getter", ctx.pool.any(state)!!.node.interfaces.filter { iface ->
            ctx.pool.any(iface)?.node?.methods?.any { !it.isStatic() && it.desc == "()L$state;" } == true
        })
        ctx.putClass("SkeletonPoseSource", poseSource, "SkeletonState interface declaring ()SkeletonState")
        mapMethod(ctx, "SkeletonPoseSource.getPose", "SkeletonPoseSource", "()L$state;")
        val poseName = ctx.method("SkeletonPoseSource.getPose").name
        mapMethod(ctx, "AnimationContext.getPose", "AnimationContext", "()L$state;") { _, method -> method.name == poseName }
        val animationSource = ctx.unique("AnimationContext interface extending SkeletonPoseSource and declaring skeleton getter",
            ctx.pool.any(animation)!!.node.interfaces.filter { iface ->
                val node = ctx.pool.any(iface)?.node
                node != null && poseSource in node.interfaces && node.methods.any { !it.isStatic() && it.desc == "()L$skeleton;" }
            })
        ctx.putClass("AnimationPoseSource", animationSource, "AnimationContext interface extending SkeletonPoseSource and declaring ()Skeleton")
        mapMethod(ctx, "AnimationPoseSource.getSkeleton", "AnimationPoseSource", "()L$skeleton;")
        ctx.check(ctx.method("SkeletonPoseSource.getPose").name == ctx.method("AnimationContext.getPose").name) {
            "AnimationContext pose getter does not implement SkeletonPoseSource"
        }
        ctx.check(ctx.method("AnimationPoseSource.getSkeleton").name == ctx.method("AnimationContext.getSkeleton").name) {
            "AnimationContext skeleton getter does not implement AnimationPoseSource"
        }
    }

    private fun floatFields(body: ClassEntry) = body.node.fields.count { !it.isStatic() && it.desc == "F" }

    private fun directByDesc(ctx: MappingContext, key: String, ownerKey: String, desc: String) {
        val owner = ctx.className(ownerKey)
        val paths = ctx.pool.bodies(owner).associate { body ->
            val f = ctx.unique("$key field in $body", body.node.fields.filter { !it.isStatic() && it.desc == desc })
            body.variant to FieldPath.Direct(owner, f.name, f.desc, false)
        }
        ctx.putField(key, ownerKey, desc, false, paths, "unique instance field with descriptor $desc")
    }

    private fun constructorField(ctx: MappingContext, key: String, ownerKey: String, desc: String, slot: Int, length: Boolean) {
        val owner = ctx.className(ownerKey)
        val paths = ctx.pool.bodies(owner).associate { body ->
            val ctor = body.node.method("<init>", desc) ?: throw MatchException("constructor $desc missing in $body")
            val field = constructorStores(ctor, ALOAD, slot, length).singleOrNull()
                ?: throw MatchException("$key: constructor argument $slot does not assign a unique ${if (length) "array length" else "field"} in $body")
            ctx.check(field.owner == owner && field.opcode == PUTFIELD) { "$key constructor store belongs to ${field.owner}" }
            body.variant to FieldPath.Direct(field.owner, field.name, field.desc, false)
        }
        val valueDesc = ctx.unique("$key descriptor", paths.values.map { it.desc })
        ctx.putField(key, ownerKey, valueDesc, false, paths, "stored from constructor argument $slot${if (length) " array length" else ""}")
    }

    private fun mapComponents(ctx: MappingContext, ownerKey: String, axes: List<String>) {
        val owner = ctx.className(ownerKey)
        val desc = "(" + "F".repeat(axes.size) + ")V"
        val paths = axes.map { LinkedHashMap<Int?, FieldPath>() }
        ctx.pool.bodies(owner).forEach { body ->
            val ctor = body.node.method("<init>", desc) ?: throw MatchException("$body missing float component constructor $desc")
            val stores = axes.indices.map { index ->
                val field = constructorStores(ctor, FLOAD, index + 1, false).singleOrNull()
                    ?: throw MatchException("$body constructor component ${index + 1} is not a unique direct field")
                ctx.check(field.owner == owner && field.desc == "F") { "$body constructor component writes ${field.owner}.${field.name}:${field.desc}" }
                field
            }
            ctx.check(stores.map { it.name }.distinct().size == axes.size) { "$body constructor components alias the same field" }
            stores.forEachIndexed { index, f -> paths[index][body.variant] = FieldPath.Direct(owner, f.name, f.desc, false) }
        }
        axes.forEachIndexed { index, axis ->
            ctx.putField("$ownerKey.$axis", ownerKey, "F", false, paths[index], "argument ${index + 1} of the ${axes.size}-float constructor")
        }
    }

    private fun mapMethod(
        ctx: MappingContext, key: String, ownerKey: String, desc: String,
        predicate: (ClassEntry, MethodNode) -> Boolean = { _, _ -> true },
    ) {
        val names = ctx.pool.bodies(ctx.className(ownerKey)).map { body ->
            ctx.unique("$key method in $body", body.node.methods.filter { !it.isStatic() && it.desc == desc && predicate(body, it) }.map { it.name })
        }
        val name = ctx.unique("$key method across variants", names)
        ctx.putMethod(key, ownerKey, name, desc, "unique $desc method matching $key in every body")
    }

    private fun fieldDesc(path: FieldPath) = when (path) {
        is FieldPath.Direct -> path.desc
        is FieldPath.Virtual -> path.implFieldDesc
    }

    companion object {
        internal const val COPY_ERROR = "Can not copy skeleton state from state with different number of bones!"
        internal const val CONTEXT_ERROR = "Tried to create animation context with null skeleton, model: "

        internal fun isDirectReadGetter(method: MethodNode): Boolean {
            val insns = method.realInsns()
            val receiver = insns.firstOrNull() as? VarInsnNode
            return insns.size == 3 && receiver?.opcode == ALOAD && receiver.`var` == 0 &&
                insns[1] is FieldInsnNode && insns[1].opcode == GETFIELD && insns[2].opcode == ARETURN
        }

        internal fun constructorStores(method: MethodNode, loadOpcode: Int, slot: Int, length: Boolean): List<FieldInsnNode> {
            val insns = method.realInsns()
            return insns.indices.mapNotNull { i ->
                val receiver = insns[i] as? VarInsnNode
                val argument = insns.getOrNull(i + 1) as? VarInsnNode
                val fieldIndex = i + if (length) 3 else 2
                val field = insns.getOrNull(fieldIndex) as? FieldInsnNode
                if (receiver?.opcode == ALOAD && receiver.`var` == 0 && argument?.opcode == loadOpcode && argument.`var` == slot &&
                    (!length || insns.getOrNull(i + 2)?.opcode == ARRAYLENGTH) && field?.opcode == PUTFIELD) field else null
            }
        }
    }
}
