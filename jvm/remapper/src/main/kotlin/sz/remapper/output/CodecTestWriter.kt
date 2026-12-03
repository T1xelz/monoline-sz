package sz.remapper.output

import sz.remapper.analysis.CodecCatalog
import sz.remapper.analysis.CodecProgram
import java.nio.file.Files
import java.nio.file.Path
import java.util.SplittableRandom

/**
 * Exports codec programs with input/output vectors for the C++ evaluator test.
 * Expected outputs come from the reference evaluator, which [CodecCatalog] already
 * proved equal to the real JVM methods.
 */
object CodecTestWriter {
    fun write(path: Path, catalog: CodecCatalog, count: Int) {
        val rnd = SplittableRandom(42)
        val all = catalog.methods.values.toList()
        val picked = if (all.size <= count) all else all.shuffled(java.util.Random(7)).take(count)
        val tests = picked.map { m ->
            linkedMapOf(
                "impl" to m.impl,
                "method" to m.name + m.desc,
                "program" to programJson(m.program),
                "vectors" to List(16) {
                    val v = rnd.nextLong()
                    val k = rnd.nextInt()
                    listOf(v, k.toLong(), m.program.eval(v, k))
                },
            )
        }
        Files.writeString(path, Json.write(linkedMapOf("codecMethods" to catalog.methods.size, "tests" to tests)) + "\n")
    }

    fun programJson(p: CodecProgram): Map<String, Any?> = linkedMapOf(
        "type" to p.type.toString(),
        "maxStack" to maxStack(p),
        "insns" to p.insns.map { i ->
            if (i.op.name.endsWith("CONST")) linkedMapOf("op" to i.op.name.lowercase(), "value" to i.operand)
            else linkedMapOf("op" to i.op.name.lowercase())
        },
    )

    fun maxStack(p: CodecProgram): Int {
        var sp = 0
        var max = 0
        for (i in p.insns) {
            sp += when (i.op.name) {
                "VALUE", "KEY", "ICONST", "LCONST" -> 1
                "INEG", "LNEG", "I2L", "L2I", "I2B", "I2C", "I2S" -> 0
                else -> -1
            }
            max = maxOf(max, sp)
        }
        return max
    }
}
