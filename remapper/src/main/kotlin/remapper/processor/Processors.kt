package remapper.processor

import remapper.processor.impl.CameraRotationProcessor
import remapper.processor.impl.EntityPlayerProcessor
import remapper.processor.impl.EntityProcessor
import remapper.processor.impl.LivingEntityProcessor
import remapper.processor.impl.MatrixProcessor
import remapper.processor.impl.WorldProcessor
import remapper.processor.impl.LocalPlayerProcessor
import remapper.processor.impl.MinecraftProcessor
import remapper.processor.impl.SkeletonProcessor
import remapper.processor.impl.EntityBoneProcessor
import remapper.processor.impl.EntityVisibilityProcessor
import remapper.processor.impl.EntityInterpolationProcessor
import remapper.processor.impl.EntityAffiliationProcessor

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
