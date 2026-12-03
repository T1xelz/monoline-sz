package sz.remapper.processor.impl

import org.objectweb.asm.Type
import sz.remapper.asm.isStatic
import sz.remapper.model.FieldPath
import sz.remapper.processor.MappingContext
import sz.remapper.processor.Processor

/**
 * Minecraft: the client main class, and its singleton field.
 *
 * Class: the only class using the string "Timer hack thread" (name of the timer
 * thread it starts).
 * Instance: every static no-arg method returning Minecraft must return the same
 * static field of type Minecraft, in every variant.
 */
class MinecraftProcessor : Processor() {
    override val requires = emptySet<String>()
    override val produces = setOf("Minecraft", "Minecraft.instance")

    override fun run(ctx: MappingContext) {
        val name = ctx.unique("class with \"Timer hack thread\"", ctx.classesWithString("Timer hack thread"))
        ctx.putClass("Minecraft", name, "only class with string \"Timer hack thread\"")

        val selfDesc = "()L$name;"
        val node = ctx.pool.any(name)!!.node
        val getters = node.methods.filter { it.isStatic() && it.desc == selfDesc }.map { it.name to it.desc }
        val paths = ctx.returnedByAll("Minecraft", getters)
        paths.values.forEach { p ->
            ctx.check(p is FieldPath.Direct && p.isStatic && p.desc == "L$name;") {
                "Minecraft.instance must be a direct static field of type Minecraft, got $p"
            }
        }
        ctx.putField(
            "Minecraft.instance", "Minecraft", Type.getObjectType(name).descriptor, true, paths,
            "static field returned by all ${getters.size} static ()Minecraft methods",
        )
    }
}
