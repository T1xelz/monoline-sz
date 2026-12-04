package sz.remapper.processor

import sz.remapper.processor.impl.CameraRotationProcessor
import sz.remapper.processor.impl.EntityPlayerProcessor
import sz.remapper.processor.impl.EntityProcessor
import sz.remapper.processor.impl.LivingEntityProcessor
import sz.remapper.processor.impl.MatrixProcessor
import sz.remapper.processor.impl.WorldProcessor
import sz.remapper.processor.impl.LocalPlayerProcessor
import sz.remapper.processor.impl.MinecraftProcessor
import sz.remapper.processor.impl.SkeletonProcessor
import sz.remapper.processor.impl.EntityBoneProcessor
import sz.remapper.processor.impl.EntityVisibilityProcessor
import sz.remapper.processor.impl.EntityInterpolationProcessor
import sz.remapper.processor.impl.EntityAffiliationProcessor

/** Registry of every processor. Order does not matter; the manager sorts by dependencies. */
object Processors {
    fun all(): List<Processor> = listOf(
        MinecraftProcessor(),
        EntityPlayerProcessor(),
        LocalPlayerProcessor(),
        EntityProcessor(),
        WorldProcessor(),
        LivingEntityProcessor(),
        MatrixProcessor(),
        CameraRotationProcessor(),
        SkeletonProcessor(),
        EntityBoneProcessor(),
        EntityInterpolationProcessor(),
        EntityVisibilityProcessor(),
        EntityAffiliationProcessor(),
    )
}
