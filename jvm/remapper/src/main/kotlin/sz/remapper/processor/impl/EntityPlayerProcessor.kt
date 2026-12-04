package sz.remapper.processor.impl

import sz.remapper.processor.MappingContext
import sz.remapper.processor.Processor

/**
 * EntityPlayer: base class of all players.
 *
 * The only class whose code uses both NBT keys "PlayerPersisted" and "SelectedItemSlot"
 * (player save/load). Each string alone also appears in serializer helpers.
 */
class EntityPlayerProcessor : Processor() {
    override val requires = emptySet<String>()
    override val produces = setOf("EntityPlayer")

    override fun run(ctx: MappingContext) {
        val both = ctx.classesWithString("PlayerPersisted") intersect ctx.classesWithString("SelectedItemSlot")
        val name = ctx.unique("class with \"PlayerPersisted\" and \"SelectedItemSlot\"", both)
        ctx.putClass("EntityPlayer", name, "only class with strings \"PlayerPersisted\" and \"SelectedItemSlot\"")
    }
}
