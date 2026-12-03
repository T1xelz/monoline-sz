package sz.remapper.analysis

import java.nio.file.Path
import org.objectweb.asm.tree.ClassNode
import org.slf4j.LoggerFactory
import sz.remapper.pool.ClassIndex
import sz.remapper.pool.ClassPool

/** One detection run against a class body that did not come from the variant set. */
data class DetectionCheck(
    val family: String,
    val source: String,
    val expected: Int?,
    val result: DetectResult,
) {
    /** A check fails if it names a variant other than the expected one, or misses an expected one. */
    val ok: Boolean
        get() = when {
            expected != null -> result.status == DetectStatus.EXACT && result.variant == expected
            else -> result.status != DetectStatus.AMBIGUOUS
        }
}

/**
 * Builds detection data for every family (each one self-checked) and runs it on
 * independent bodies: the jar's own copy of each family and class files dumped from
 * the live JVM (`<file>` or `<file>=<expected variant>`).
 */
class DetectionChecks(private val index: ClassIndex) {
    private val log = LoggerFactory.getLogger(DetectionChecks::class.java)

    val families: Map<String, FamilyFingerprints> = index.pool.familyNames.associateWith { name ->
        VariantFingerprints.compute(index.pool.bodies(name), index)
    }

    fun run(live: List<String>): List<DetectionCheck> {
        val out = ArrayList<DetectionCheck>()
        for ((name, node) in index.pool.jarCopies) {
            val fp = families[name] ?: continue
            out += DetectionCheck(name, "jar", null, fp.detect(node))
        }
        for (spec in live) {
            val file = spec.substringBefore('=')
            val expected = spec.substringAfter('=', "").toIntOrNull()
            val node: ClassNode = ClassPool.readClass(Path.of(file))
            val fp = families[node.name] ?: error("live class ${node.name} ($file) is not a known family")
            out += DetectionCheck(node.name, "live:${Path.of(file).fileName}", expected, fp.detect(node))
        }
        families.forEach { (name, f) ->
            if (f.unknownSupers.isNotEmpty()) log.warn("family {}: supers not in pool {}", name, f.unknownSupers)
        }
        out.forEach { c ->
            val msg = "detect {} [{}]: {} {}{}"
            val args = arrayOf<Any?>(c.family, c.source, c.result.status, c.result.variant, c.expected?.let { " (expected $it)" } ?: "")
            when {
                !c.ok -> log.error(msg, *args)
                c.result.status != DetectStatus.EXACT -> log.warn(msg, *args)
                else -> log.info(msg, *args)
            }
        }
        log.info("Variant detection: {} families self-checked, {} external checks, {} failed",
            families.size, out.size, out.count { !it.ok })
        return out
    }
}
