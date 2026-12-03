package sz.remapper.processor.impl

import org.objectweb.asm.Type
import sz.remapper.asm.isStatic
import sz.remapper.processor.MappingContext
import sz.remapper.processor.Processor

/**
 * LocalPlayer and Minecraft.player.
 *
 * Minecraft keeps exactly one field whose type is a subclass of EntityPlayer: the
 * controlled player. Its type is LocalPlayer. Every instance getter `()LocalPlayer`
 * must return that one field and every setter `(LocalPlayer)V` must write it, in all
 * variants. The type itself need not be decodable; it is identified from Minecraft.
 */
class LocalPlayerProcessor : Processor() {
    override val requires = setOf("Minecraft", "Minecraft.instance", "EntityPlayer")
    override val produces = setOf("LocalPlayer", "Minecraft.player", "Minecraft.getPlayer", "@localPlayer")

    override fun run(ctx: MappingContext) {
        val mc = ctx.className("Minecraft")
        val entityPlayer = ctx.className("EntityPlayer")
        val node = ctx.pool.any(mc)!!.node

        fun isPlayerType(t: Type) = t.sort == Type.OBJECT && t.internalName != entityPlayer &&
            entityPlayer in ctx.index.superChain(t.internalName)

        // Types of all of Minecraft's fields, in every variant, through holders as well.
        val getterTypes = node.methods
            .filter { !it.isStatic() && Type.getArgumentTypes(it.desc).isEmpty() && isPlayerType(Type.getReturnType(it.desc)) }
        val type = ctx.unique(
            "EntityPlayer subtype returned by a Minecraft getter",
            getterTypes.map { Type.getReturnType(it.desc).internalName },
        )
        ctx.putClass("LocalPlayer", type, "only EntityPlayer subtype returned by a Minecraft instance getter")

        val getter = ctx.unique("Minecraft getter ()LocalPlayer", getterTypes)
        val setters = node.methods.filter { !it.isStatic() && it.desc == "(L$type;)V" }
        ctx.putMethod("Minecraft.getPlayer", "Minecraft", getter.name, getter.desc, "only instance ()LocalPlayer on Minecraft")
        val field = ctx.putFieldFromAccessors("Minecraft.player", "Minecraft.getPlayer", null, "returned by Minecraft.getPlayer")

        // Every setter of that type must write the same storage, and no other field of
        // Minecraft may hold an EntityPlayer subtype.
        for (body in ctx.pool.bodies(mc)) {
            val expected = field.paths.getValue(body.variant).storage
            setters.forEach { s ->
                val w = ctx.fields.assignedField(ctx.site(body, s.name, s.desc))
                ctx.check(w?.storage == expected) { "setter ${s.name}${s.desc} in $body writes $w, expected $expected" }
            }
            val playerFields = body.node.fields.filter { !it.isStatic() && isPlayerType(Type.getType(it.desc)) }
            playerFields.forEach { f ->
                val used = ctx.index.usersOfField(mc, f.name, f.desc).any { it.entry === body }
                ctx.check(!used || expected == "$mc.${f.name}:${f.desc}") {
                    "$body has another used player field ${f.name}:${f.desc}"
                }
            }
        }

        ctx.putChain("@localPlayer", "Local (controlled) player", listOf("Minecraft.instance", "Minecraft.player"))
    }
}
