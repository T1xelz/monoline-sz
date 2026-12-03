package sz.remapper.analysis

import org.objectweb.asm.ClassWriter
import org.objectweb.asm.Type
import org.objectweb.asm.tree.ClassNode
import org.slf4j.LoggerFactory
import sz.remapper.asm.isInterface
import sz.remapper.asm.method
import sz.remapper.pool.ClassIndex
import java.util.SplittableRandom

/** Compiled and JVM-verified codec method of one implementation. */
data class CodecMethod(
    val iface: String,
    val impl: String,
    val name: String,
    val desc: String,
    val program: CodecProgram,
    /** Method of the same impl that undoes this one (decode for an encode and back), if any. */
    val inverse: String?,
)

/**
 * Every number codec in the pool, compiled to [CodecProgram]s and verified.
 *
 * A codec interface is an interface whose methods all have the shape `T m(T, int)`
 * (T = int, long, float, double). Each implementation method is compiled, then the
 * real classes are loaded into an isolated class loader and every program is compared
 * with the real method on random and edge inputs. A mismatch is an error.
 */
class CodecCatalog(private val index: ClassIndex, samples: Int = 256) {
    private val log = LoggerFactory.getLogger(CodecCatalog::class.java)

    /** `impl.name desc` -> method. */
    val methods: Map<String, CodecMethod>
    val rejected: Map<String, String>

    init {
        val pool = index.pool
        val ifaces = pool.entries.map { it.node }
            .filter { it.isInterface() && !pool.isFamily(it.name) && it.methods.isNotEmpty() }
            .filter { n -> n.methods.all { CodecCompiler.isCodecDesc(it.desc) } }
            .filter { index.directImplementers(it.name).isNotEmpty() }

        val out = LinkedHashMap<String, CodecMethod>()
        val bad = LinkedHashMap<String, String>()
        val rnd = SplittableRandom(0x5eed)
        for (iface in ifaces) {
            val loader = IsolatedLoader(listOf(iface) + index.directImplementers(iface.name).mapNotNull { pool.any(it)?.node })
            for (implName in index.directImplementers(iface.name).sorted()) {
                val impl = pool.any(implName)?.node ?: continue
                val compiled = LinkedHashMap<String, CodecProgram>()
                for (m in iface.methods) {
                    val id = "$implName.${m.name}${m.desc}"
                    val body = impl.method(m.name, m.desc) ?: run { bad[id] = "missing in impl"; null } ?: continue
                    try {
                        compiled[m.name + m.desc] = CodecCompiler.compile(body)
                    } catch (e: CodecCompiler.Rejected) {
                        bad[id] = e.message ?: "rejected"
                    }
                }
                val instance = loader.loadClass(implName.replace('/', '.')).getDeclaredConstructor().newInstance()
                val inputs = sampleInputs(rnd, samples)
                // Verify each program against the real method.
                val real = compiled.keys.associateWith { sig -> reflect(instance, sig) }
                compiled.forEach { (sig, prog) ->
                    for ((v, k) in inputs) {
                        val expected = real.getValue(sig)(v, k)
                        val got = prog.eval(v, k)
                        check(expected == got) {
                            "codec $implName.$sig: program gives ${got.toULong().toString(16)} for (${v.toULong().toString(16)}, $k), JVM gives ${expected.toULong().toString(16)}"
                        }
                    }
                }
                // Pair each method with its inverse (same type, undoes it for all samples).
                compiled.forEach { (sig, prog) ->
                    val inverse = compiled.entries.firstOrNull { (other, p2) ->
                        other != sig && p2.type == prog.type && inputs.all { (v, k) -> sameBits(prog.type, p2.eval(prog.eval(v, k), k), v) }
                    }?.key
                    val name = sig.substringBefore('(')
                    out["$implName.$sig"] = CodecMethod(iface.name, implName, name, sig.substring(name.length), prog, inverse)
                }
            }
        }
        methods = out
        rejected = bad
        log.info(
            "Codecs: {} interfaces, {} methods compiled and verified against the JVM, {} rejected",
            ifaces.size, out.size, bad.size,
        )
        bad.entries.take(10).forEach { (k, v) -> log.warn("codec rejected {}: {}", k, v) }
    }

    fun get(impl: String, name: String, desc: String): CodecMethod? = methods["$impl.$name$desc"]

    private fun sameBits(type: Char, a: Long, b: Long) =
        if (type == 'I' || type == 'F') a.toInt() == b.toInt() else a == b

    private fun sampleInputs(rnd: SplittableRandom, n: Int): List<Pair<Long, Int>> {
        val edges = listOf(0L, 1L, -1L, Long.MIN_VALUE, Long.MAX_VALUE, Int.MIN_VALUE.toLong(), Int.MAX_VALUE.toLong(),
            java.lang.Double.doubleToRawLongBits(Double.NaN), 0x7ff0000000000001L, 0xfff8000000000001uL.toLong(),
            java.lang.Float.floatToRawIntBits(Float.NaN).toLong(), 0x7f800001L)
        val keys = listOf(0, 1, -1, Int.MIN_VALUE, Int.MAX_VALUE)
        return edges.flatMap { v -> keys.map { v to it } } + List(n) { rnd.nextLong() to rnd.nextInt() }
    }

    /** Calls the real method with value bits; returns result bits. */
    private fun reflect(instance: Any, sig: String): (Long, Int) -> Long {
        val name = sig.substringBefore('(')
        val t = Type.getMethodType(sig.substring(name.length))
        return when (t.returnType.descriptor) {
            "I" -> instance.javaClass.getMethod(name, Int::class.java, Int::class.java).let { m ->
                { v: Long, k: Int -> (m.invoke(instance, v.toInt(), k) as Int).toLong() }
            }
            "J" -> instance.javaClass.getMethod(name, Long::class.java, Int::class.java).let { m ->
                { v: Long, k: Int -> m.invoke(instance, v, k) as Long }
            }
            "F" -> instance.javaClass.getMethod(name, Float::class.java, Int::class.java).let { m ->
                { v: Long, k: Int ->
                    java.lang.Float.floatToRawIntBits(m.invoke(instance, java.lang.Float.intBitsToFloat(v.toInt()), k) as Float).toLong()
                }
            }
            "D" -> instance.javaClass.getMethod(name, Double::class.java, Int::class.java).let { m ->
                { v: Long, k: Int ->
                    java.lang.Double.doubleToRawLongBits(m.invoke(instance, java.lang.Double.longBitsToDouble(v), k) as Double)
                }
            }
            else -> error("bad codec type $sig")
        }
    }

    /** Defines the given classes only; everything else comes from the platform loader. */
    private class IsolatedLoader(nodes: List<ClassNode>) : ClassLoader(getPlatformClassLoader()) {
        private val bytes = nodes.associate { n ->
            n.name.replace('/', '.') to object : ClassWriter(COMPUTE_FRAMES) {
                // Codec classes only meet each other and java.lang; Object is a safe join.
                override fun getCommonSuperClass(type1: String, type2: String) = "java/lang/Object"
            }.also { n.accept(it) }.toByteArray()
        }

        override fun findClass(name: String): Class<*> {
            val b = bytes[name] ?: throw ClassNotFoundException(name)
            return defineClass(name, b, 0, b.size)
        }
    }
}
