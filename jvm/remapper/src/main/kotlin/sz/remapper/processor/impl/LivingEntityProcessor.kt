package sz.remapper.processor.impl

import org.objectweb.asm.Opcodes.*
import org.objectweb.asm.Type
import org.objectweb.asm.tree.LdcInsnNode
import org.objectweb.asm.tree.MethodInsnNode
import org.objectweb.asm.tree.TypeInsnNode
import org.objectweb.asm.tree.VarInsnNode
import sz.remapper.asm.nextReal
import sz.remapper.asm.realInsns
import sz.remapper.model.FieldPath
import sz.remapper.processor.MappingContext
import sz.remapper.processor.Processor
import sz.remapper.processor.impl.EntityProcessor.Companion.valueDesc

/**
 * LivingEntity and its health.
 *
 * LivingEntity: the EntityPlayer super using the NBT key "HealF". Its save method writes
 * `nbt.setFloat("HealF", this.getHealth())`, so getHealth is the `()F` called on `this`
 * right after that string. getHealth returns `((Float) this.entry.get()).floatValue()`:
 * entry is a synced data entry (DataEntry) and its getter returns one Object field.
 * Health = that Object (a java.lang.Float) unboxed.
 */
class LivingEntityProcessor : Processor() {
    override val requires = setOf("EntityPlayer", "Entity")
    override val produces = setOf(
        "LivingEntity", "LivingEntity.getHealth", "LivingEntity.healthEntry",
        "DataEntry", "DataEntry.get", "DataEntry.value",
    )

    override fun run(ctx: MappingContext) {
        val player = ctx.className("EntityPlayer")
        val chain = ctx.index.superChain(player)
        val living = ctx.unique("EntityPlayer super with \"HealF\"", ctx.classesWithString("HealF").filter { it in chain && it != player })
        ctx.putClass("LivingEntity", living, "EntityPlayer super using NBT key \"HealF\"")
        ctx.check(ctx.className("Entity") in ctx.index.superChain(living)) { "LivingEntity is not an Entity" }

        val calls = ctx.pool.any(living)!!.node.methods.flatMap { m ->
            m.realInsns().filter { (it as? LdcInsnNode)?.cst == "HealF" }.mapNotNull { ldc ->
                val self = ldc.nextReal() as? VarInsnNode ?: return@mapNotNull null
                if (self.opcode != ALOAD || self.`var` != 0) return@mapNotNull null
                val get = self.nextReal() as? MethodInsnNode ?: return@mapNotNull null
                if (get.desc != "()F" || get.opcode != INVOKEVIRTUAL) null else get.name
            }
        }
        val getHealth = ctx.unique("()F written under \"HealF\"", calls)
        ctx.putMethod("LivingEntity.getHealth", "LivingEntity", getHealth, "()F", "value saved under NBT key \"HealF\"")

        val entries = LinkedHashMap<Int?, FieldPath>()
        var entryType: String? = null
        var valueGetter: String? = null
        for (body in ctx.pool.bodies(living)) {
            val site = ctx.site(body, getHealth, "()F")
            val reads = ctx.fields.accesses(site).filter { !it.isWrite }.map { it.path }.distinct()
            val entry = ctx.unique("entry read in $site", reads)
            val t = Type.getType(valueDesc(entry))
            ctx.check(t.sort == Type.OBJECT) { "$site reads ${valueDesc(entry)}, expected an entry object" }
            ctx.check(entryType == null || entryType == t.internalName) { "health entry type differs between variants" }
            entryType = t.internalName
            entries[body.variant] = entry
            val insns = site.method.realInsns()
            val get = ctx.unique("entry getter in $site", insns.filterIsInstance<MethodInsnNode>()
                .filter { it.owner == t.internalName && it.desc == "()Ljava/lang/Object;" }.map { it.name })
            ctx.check(valueGetter == null || valueGetter == get) { "health entry getter differs between variants" }
            valueGetter = get
            ctx.check(insns.any { it is TypeInsnNode && it.opcode == CHECKCAST && it.desc == "java/lang/Float" }) { "$site does not unbox a Float" }
        }
        ctx.putClass("DataEntry", entryType!!, "type of the entry read by LivingEntity.getHealth")
        ctx.putField("LivingEntity.healthEntry", "LivingEntity", "L$entryType;", false, entries, "entry unboxed by LivingEntity.getHealth")
        ctx.putMethod("DataEntry.get", "DataEntry", valueGetter!!, "()Ljava/lang/Object;", "getter called by LivingEntity.getHealth")
        ctx.putFieldFromAccessors("DataEntry.value", "DataEntry.get", null, "returned by DataEntry.get (boxed value)")
    }
}
