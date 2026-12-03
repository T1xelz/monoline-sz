package sz.remapper.processor.impl

import org.objectweb.asm.Opcodes.*
import org.objectweb.asm.Type
import org.objectweb.asm.tree.FieldInsnNode
import org.objectweb.asm.tree.LdcInsnNode
import org.objectweb.asm.tree.MethodInsnNode
import org.objectweb.asm.tree.MethodNode
import org.objectweb.asm.tree.TypeInsnNode
import sz.remapper.asm.isStatic
import sz.remapper.asm.realInsns
import sz.remapper.asm.strings
import sz.remapper.model.FieldPath
import sz.remapper.processor.MappingContext
import sz.remapper.processor.Processor

/** Entity-owned contexts and the attachment paths that consume the rendered body pose. */
class EntityBoneProcessor : Processor() {
    override val requires = setOf("Entity", "EntityPlayer", "AnimationContext", "AnimationPoseSource", "AnimationPoseSource.getSkeleton", "SkeletonPoseSource.getPose", "SkeletonState", "Vector3f")
    override val produces = setOf(
        "CharacterAnimation", "CharacterAnimation.lookup", "PlayerAnimationLookup", "PlayerAnimationLookup.getPlayerAnimation",
        "PlayerAnimation", "PlayerAnimation.getController", "PlayerAnimation.getBodyModel", "PlayerAnimation.getBodyPose",
        "CharacterAnimationController", "CharacterAnimationController.getContext", "CharacterAnimationController.isReady",
        "Npc", "Npc.animation", "NpcAnimation", "NpcAnimation.getController", "NpcAnimation.getBodyModel", "NpcAnimation.getBodyPose",
        "BodyModel", "BodyModel.getContext", "BodyModel.isReady", "DynamicAnimationContext", "DynamicAnimationContext.getSkeleton", "DynamicAnimationContext.getPose",
        "Mutant", "Mutant.getAnimationHandler", "MutantAnimationHandler", "MutantAnimationHandler.context",
        "EntityPositionSource", "EntityPositionSource.getPosition", "MutantBonePositionSource",
        "Npc.config", "NpcConfig", "NpcConfig.size", "Npc.isSneaking",
        "ItemAnimationHandler", "ItemAnimationHandler.get", "ItemAnimationHandler.context",
        "SkeletonDebugRenderer", "SkeletonDebugRenderer.draw", "SkeletonDebugRenderer.applyBoneTransform",
    )

    override fun run(ctx: MappingContext) {
        val player = ctx.className("EntityPlayer")
        val pose = ctx.className("SkeletonState")
        val context = ctx.className("AnimationContext")
        val vector = ctx.className("Vector3f")
        val sources = ctx.index.sitesWithString("character_anim").filter {
            !it.method.isStatic() && Type.getArgumentTypes(it.method.desc).map(Type::getDescriptor) == listOf("L$player;") &&
                Type.getReturnType(it.method.desc).sort == Type.OBJECT
        }.filter { site ->
            val result = Type.getReturnType(site.method.desc).internalName
            ctx.pool.any(result)?.node?.fields?.any { f ->
                Type.getType(f.desc).sort == Type.OBJECT &&
                    Type.getType(f.desc).internalName in ctx.classesWithString("animContext")
            } == true
        }
        val lookup = ctx.unique("player character_anim lookup returning a controller-owning component", sources)
        val animation = Type.getReturnType(lookup.method.desc).internalName
        ctx.putClass("PlayerAnimationLookup", lookup.owner, "character_anim lookup $lookup")
        ctx.putClass("PlayerAnimation", animation, "return type of $lookup")
        ctx.putMethod("PlayerAnimationLookup.getPlayerAnimation", "PlayerAnimationLookup", lookup.method.name, lookup.method.desc, "looks up character_anim on EntityPlayer")
        val character = ctx.pool.any(animation)!!.node.superName
        ctx.putClass("CharacterAnimation", character, "superclass of PlayerAnimation")
        directField(ctx, "CharacterAnimation.lookup", "CharacterAnimation", "L${lookup.owner};", true)

        val body = ctx.unique("model with animationContextArmored", ctx.classesWithString("animationContextArmored"))
        ctx.putClass("BodyModel", body, "lateinit animationContextArmored")
        getter(ctx, "BodyModel.getContext", "BodyModel", "()L${ctx.className("AnimationPoseSource")};")
        val bodyReady = ctx.unique("BodyModel readiness null check", ctx.pool.any(body)!!.node.methods.filter { m ->
            m.desc == "()Z" && !m.isStatic() && m.realInsns().let { insns ->
                insns.none { it is MethodInsnNode } && insns.any { it.opcode == IFNULL || it.opcode == IFNONNULL } &&
                    insns.filterIsInstance<FieldInsnNode>().singleOrNull()?.desc == "L${ctx.className("AnimationPoseSource")};"
            }
        })
        ctx.putMethod("BodyModel.isReady", "BodyModel", bodyReady.name, bodyReady.desc, "tests animationContextArmored for null")
        getter(ctx, "PlayerAnimation.getBodyModel", "PlayerAnimation", "()L$body;")

        val controller = ctx.unique("player controller with animContext", ctx.pool.any(animation)!!.node.fields.mapNotNull { f ->
            Type.getType(f.desc).takeIf { it.sort == Type.OBJECT }?.internalName
        }.filter { it in ctx.classesWithString("animContext") })
        ctx.putClass("CharacterAnimationController", controller, "PlayerAnimation field whose getter checks lateinit animContext")
        getter(ctx, "PlayerAnimation.getController", "PlayerAnimation", "()L$controller;")
        getter(ctx, "CharacterAnimationController.getContext", "CharacterAnimationController", "()L$context;")
        val ready = ctx.unique("controller boolean getter of one field", ctx.pool.any(controller)!!.node.methods.filter {
            !it.isStatic() && it.desc == "()Z" && ctx.fields.returnedField(ctx.site(ctx.pool.any(controller)!!, it.name, it.desc)) != null
        })
        ctx.putMethod("CharacterAnimationController.isReady", "CharacterAnimationController", ready.name, ready.desc, "single boolean readiness field; context initialization sets it true")

        val npc = ctx.unique("NPC with save keys NPCDialogOptions and NpcDeathTime",
            ctx.classesWithString("NPCDialogOptions") intersect ctx.classesWithString("NpcDeathTime"))
        ctx.putClass("Npc", npc, "NPCDialogOptions and NpcDeathTime")
        ctx.check(ctx.className("Entity") in ctx.index.superChain(npc)) { "Npc is not an Entity" }
        val sneaking = ctx.unique("NPC sneaking pose comparison", ctx.pool.any(npc)!!.node.methods.filter { m ->
            m.desc == "()Z" && !m.isStatic() && m.realInsns().filterIsInstance<FieldInsnNode>().any {
                it.opcode == GETSTATIC && it.name == "SNEAKING"
            }
        })
        ctx.putMethod("Npc.isSneaking", "Npc", sneaking.name, sneaking.desc, "compares NPC pose to SNEAKING")
        val npcAnimation = ctx.unique("NPC controller owning body model and character controller", ctx.pool.entries.filter { entry ->
            entry.name != animation && entry.node.fields.any { it.desc == "L$body;" } &&
                entry.node.fields.any { it.desc == "L$controller;" } && entry.node.methods.any { m ->
                    m.name == "<init>" && Type.getArgumentTypes(m.desc).firstOrNull()?.descriptor == "L$npc;"
                }
        }.map { it.name })
        ctx.putClass("NpcAnimation", npcAnimation, "NPC constructor, body model and character controller fields")
        val npcControllerSupers = ctx.index.superChain(npcAnimation).filter { it != "java/lang/Object" }.toSet()
        val npcField = ctx.unique("Npc field accepting its animation controller", ctx.pool.any(npc)!!.node.fields.filter {
            !it.isStatic() && Type.getType(it.desc).let { t -> t.sort == Type.OBJECT && t.internalName in npcControllerSupers }
        })
        directField(ctx, "Npc.animation", "Npc", npcField.desc, false)
        getter(ctx, "NpcAnimation.getController", "NpcAnimation", "()L$controller;")
        getter(ctx, "NpcAnimation.getBodyModel", "NpcAnimation", "()L$body;")
        bodyPoseGetter(ctx, "PlayerAnimation.getBodyPose", "PlayerAnimation", pose, body)
        bodyPoseGetter(ctx, "NpcAnimation.getBodyPose", "NpcAnimation", pose, body)

        val dynamic = ctx.unique("DynamicAnimationContext toString", ctx.index.sitesWithString { it.contains("{DynamicAnimationContext for ") }.map { it.owner })
        ctx.putClass("DynamicAnimationContext", dynamic, "DynamicAnimationContext toString")
        val getSkeleton = ctx.method("AnimationPoseSource.getSkeleton")
        ctx.putMethod("DynamicAnimationContext.getSkeleton", "DynamicAnimationContext", getSkeleton.name, getSkeleton.desc, "implements AnimationPoseSource.getSkeleton")
        val getPose = ctx.method("SkeletonPoseSource.getPose")
        ctx.putMethod("DynamicAnimationContext.getPose", "DynamicAnimationContext", getPose.name, getPose.desc, "implements SkeletonPoseSource.getPose")

        val mutant = ctx.unique("mutant base with NBT error", ctx.classesWithString("Shouldn't read mutants from NBT!"))
        ctx.putClass("Mutant", mutant, "Shouldn't read mutants from NBT!")
        ctx.check(ctx.className("Entity") in ctx.index.superChain(mutant)) { "Mutant is not an Entity" }
        val handlerGetter = ctx.unique("mutant handler with idle_stand and a dynamic context", ctx.pool.any(mutant)!!.node.methods.filter { m ->
            !m.isStatic() && Type.getArgumentTypes(m.desc).isEmpty() && Type.getReturnType(m.desc).let { t ->
                t.sort == Type.OBJECT && t.internalName in ctx.classesWithString("idle_stand") &&
                    ctx.pool.any(t.internalName)?.node?.fields?.any { it.desc == "L$dynamic;" } == true &&
                    m.realInsns().filterIsInstance<MethodInsnNode>().any { call ->
                        call.owner == mutant && call.desc == "()Ljava/lang/Object;" &&
                            ctx.pool.any(mutant)!!.node.methods.any { target ->
                                target.name == call.name && target.desc == call.desc && "_animationHandler" in target.strings()
                            }
                    }
            }
        })
        ctx.putClass("MutantAnimationHandler", Type.getReturnType(handlerGetter.desc).internalName, "mutant typed getter, idle_stand and DynamicAnimationContext field")
        ctx.putMethod("Mutant.getAnimationHandler", "Mutant", handlerGetter.name, handlerGetter.desc, "typed animation handler getter")
        directField(ctx, "MutantAnimationHandler.context", "MutantAnimationHandler", "L$dynamic;", false)

        val factory = ctx.unique("mutant attachment factory returning an entity-position provider", ctx.pool.any(mutant)!!.node.methods.filter { m ->
            val ret = Type.getReturnType(m.desc)
            val args = Type.getArgumentTypes(m.desc)
            ret.sort == Type.OBJECT && args.size == 3 && args.last().descriptor == "Ljava/lang/String;" &&
                ctx.pool.any(ret.internalName)?.node?.methods?.any { it.name == "<init>" && it.desc == "(L${ctx.className("Entity")};)V" } == true &&
                m.realInsns().any { it.opcode == NEW }
        })
        val origin = Type.getReturnType(factory.desc).internalName
        ctx.putClass("EntityPositionSource", origin, "base returned by mutant attachment factory")
        val position = getter(ctx, "EntityPositionSource.getPosition", "EntityPositionSource", "(L$vector;Ljava/lang/String;)L$vector;")
        val provider = ctx.unique("mutant bone attachment allocation", factory.realInsns().filterIsInstance<TypeInsnNode>().filter { it.opcode == NEW }.map { it.desc })
        ctx.putClass("MutantBonePositionSource", provider, "allocated by mutant attachment factory")
        ctx.check(ctx.pool.any(provider)?.node?.superName == origin) { "mutant provider does not extend EntityPositionSource" }
        val npcFactory = ctx.unique("NPC override of attachment factory", ctx.pool.any(npc)!!.node.methods.filter {
            it.name == factory.name && it.desc == factory.desc
        })
        val npcProvider = ctx.unique("NPC attachment allocation", npcFactory.realInsns().filterIsInstance<TypeInsnNode>().filter { it.opcode == NEW }.map { it.desc })
        val scaleMethod = ctx.unique("NPC bone position method", ctx.pool.any(npcProvider)!!.node.methods.filter { it.name == position.name && it.desc == position.desc })
        val reads = scaleMethod.realInsns().filterIsInstance<FieldInsnNode>().filter { it.opcode == GETFIELD }
        val config = ctx.unique("NPC config read by position provider", reads.filter { it.owner == npc && Type.getType(it.desc).sort == Type.OBJECT }.map { Triple(it.owner, it.name, it.desc) })
        ctx.putClass("NpcConfig", Type.getType(config.third).internalName, "NPC config read by bone attachment scale")
        directField(ctx, "Npc.config", "Npc", config.third, false, config.second)
        val size = ctx.unique("integer size divided by 5 in NPC attachment", reads.filter { it.owner == ctx.className("NpcConfig") && it.desc == "I" }.map { it.name })
        ctx.check(scaleMethod.realInsns().any { it.opcode == FDIV } && 5.0f in scaleMethod.realInsns().filterIsInstance<LdcInsnNode>().map { it.cst }) {
            "NPC attachment scale is not size / 5"
        }
        directField(ctx, "NpcConfig.size", "NpcConfig", "I", false, size)

        val itemHandler = ctx.unique("ItemAnimationHandler tag", ctx.classesWithString("ItemAnimationHandler"))
        ctx.putClass("ItemAnimationHandler", itemHandler, "ItemAnimationHandler tag used for attachment lookup")
        val itemGet = ctx.unique("static item animation handler lookup", ctx.pool.any(itemHandler)!!.node.methods.filter { m ->
            m.isStatic() && Type.getReturnType(m.desc).descriptor == "L$itemHandler;" && Type.getArgumentTypes(m.desc).size == 1
        })
        ctx.putMethod("ItemAnimationHandler.get", "ItemAnimationHandler", itemGet.name, itemGet.desc, "lookup/creation by ItemAnimationHandler tag")
        directField(ctx, "ItemAnimationHandler.context", "ItemAnimationHandler", "L$dynamic;", false)

        val draw = ctx.unique("debug skeleton line renderer", ctx.index.callersOf("org/lwjgl/opengl/GL11", "glLineWidth", "(F)V").filter {
            it.method.isStatic() && it.method.desc == "(L$pose;L${ctx.className("Skeleton")};)V"
        })
        ctx.putClass("SkeletonDebugRenderer", draw.owner, "skeleton renderer calling glLineWidth")
        ctx.putMethod("SkeletonDebugRenderer.draw", "SkeletonDebugRenderer", draw.method.name, draw.method.desc, "draws the skeleton with OpenGL lines")
        val transform = ctx.unique("single-bone debug transform", ctx.pool.any(draw.owner)!!.node.methods.filter {
            it.isStatic() && it.desc == "(L$pose;I)V"
        })
        ctx.putMethod("SkeletonDebugRenderer.applyBoneTransform", "SkeletonDebugRenderer", transform.name, transform.desc, "applies a skeleton bone transform to the render matrix")
    }

    private fun getter(ctx: MappingContext, key: String, owner: String, desc: String): MethodNode {
        val m = ctx.unique(key, ctx.pool.any(ctx.className(owner))!!.node.methods.filter { !it.isStatic() && it.desc == desc })
        ctx.putMethod(key, owner, m.name, m.desc, "unique instance method with descriptor $desc")
        return m
    }

    private fun bodyPoseGetter(ctx: MappingContext, key: String, owner: String, pose: String, body: String) {
        val m = ctx.unique(key, ctx.pool.any(ctx.className(owner))!!.node.methods.filter { m ->
            !m.isStatic() && m.desc == "()L$pose;" && m.realInsns().filterIsInstance<MethodInsnNode>().any { it.owner == body }
        })
        ctx.putMethod(key, owner, m.name, m.desc, "pose getter using the armored BodyModel")
    }

    private fun directField(ctx: MappingContext, key: String, ownerKey: String, desc: String, static: Boolean, name: String? = null) {
        val paths = ctx.pool.bodies(ctx.className(ownerKey)).associate { body ->
            val f = ctx.unique("$key in $body", body.node.fields.filter { it.desc == desc && it.isStatic() == static && (name == null || it.name == name) })
            body.variant to FieldPath.Direct(body.name, f.name, f.desc, static)
        }
        ctx.putField(key, ownerKey, desc, static, paths, "field on the verified entity animation/attachment path")
    }
}
