package sz.remapper.processor.impl

import org.objectweb.asm.Opcodes.*
import org.objectweb.asm.Type
import org.objectweb.asm.tree.MethodInsnNode
import org.objectweb.asm.tree.TypeInsnNode
import sz.remapper.asm.isStatic
import sz.remapper.asm.realInsns
import sz.remapper.model.FieldPath
import sz.remapper.processor.MappingContext
import sz.remapper.processor.Processor
import sz.remapper.processor.impl.EntityProcessor.Companion.valueDesc

/**
 * Minecraft.world, World.players and EntityPlayer.name.
 *
 * Minecraft.world: the only instance getter of Minecraft whose return type is a World
 * subtype (that type is WorldClient).
 * World.getPlayerByName: the only World method `(String)EntityPlayer`. It iterates one
 * List field (the player list), casts each element to EntityPlayer and compares the
 * argument with one `()String` getter of EntityPlayer (the player name).
 */
class WorldProcessor : Processor() {
    override val requires = setOf("Minecraft", "Minecraft.instance", "EntityPlayer", "World")
    override val produces = setOf(
        "WorldClient", "Minecraft.getWorld", "Minecraft.world",
        "World.getPlayerByName", "World.players", "EntityPlayer.getName", "EntityPlayer.name",
        "@worldPlayers",
    )

    override fun run(ctx: MappingContext) {
        val mc = ctx.className("Minecraft")
        val world = ctx.className("World")
        val player = ctx.className("EntityPlayer")

        val getters = ctx.pool.any(mc)!!.node.methods.filter { m ->
            val r = Type.getReturnType(m.desc)
            !m.isStatic() && Type.getArgumentTypes(m.desc).isEmpty() && r.sort == Type.OBJECT &&
                world in ctx.index.superChain(r.internalName)
        }
        val getter = ctx.unique("Minecraft instance getter returning a World", getters)
        ctx.putClass("WorldClient", Type.getReturnType(getter.desc).internalName, "return type of the only Minecraft getter of a World")
        ctx.putMethod("Minecraft.getWorld", "Minecraft", getter.name, getter.desc, "only instance ()World on Minecraft")
        ctx.putFieldFromAccessors("Minecraft.world", "Minecraft.getWorld", null, "returned by Minecraft.getWorld")

        val byNameDesc = "(Ljava/lang/String;)L$player;"
        val byName = ctx.unique("World method $byNameDesc",
            ctx.pool.any(world)!!.node.methods.filter { !it.isStatic() && it.desc == byNameDesc })
        ctx.putMethod("World.getPlayerByName", "World", byName.name, byName.desc, "only World method (String)EntityPlayer")

        val lists = LinkedHashMap<Int?, FieldPath>()
        var nameGetter: String? = null
        for (body in ctx.pool.bodies(world)) {
            val site = ctx.site(body, byName.name, byName.desc)
            val reads = ctx.fields.accesses(site).filter { !it.isWrite }.map { it.path }.distinct()
            lists[body.variant] = ctx.unique("List read in $site", reads.filter { valueDesc(it) == "Ljava/util/List;" })
            ctx.check(reads.size == 1) { "$site reads more than the player list: $reads" }
            val insns = site.method.realInsns()
            ctx.check(insns.any { it is TypeInsnNode && it.opcode == CHECKCAST && it.desc == player }) { "$site does not cast to EntityPlayer" }
            ctx.check(insns.any { it is MethodInsnNode && it.name == "iterator" && it.owner == "java/util/List" }) { "$site does not iterate the list" }
            val names = insns.filterIsInstance<MethodInsnNode>()
                .filter { it.opcode == INVOKEVIRTUAL && it.owner == player && it.desc == "()Ljava/lang/String;" }.map { it.name }
            val n = ctx.unique("EntityPlayer ()String called by $site", names)
            ctx.check(nameGetter == null || nameGetter == n) { "World variants compare different name getters" }
            nameGetter = n
        }
        ctx.putField("World.players", "World", "Ljava/util/List;", false, lists, "list iterated by World.getPlayerByName")
        ctx.putMethod("EntityPlayer.getName", "EntityPlayer", nameGetter!!, "()Ljava/lang/String;", "name compared by World.getPlayerByName")
        ctx.putFieldFromAccessors("EntityPlayer.name", "EntityPlayer.getName", null, "returned by EntityPlayer.getName")

        ctx.putChain("@worldPlayers", "Players of the client world", listOf("Minecraft.instance", "Minecraft.world", "World.players"))
    }
}
