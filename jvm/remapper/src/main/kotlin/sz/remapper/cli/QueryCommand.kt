package sz.remapper.cli

import org.objectweb.asm.tree.MethodNode
import org.objectweb.asm.util.Textifier
import org.objectweb.asm.util.TraceMethodVisitor
import picocli.CommandLine.Command
import picocli.CommandLine.Mixin
import picocli.CommandLine.Option
import sz.remapper.analysis.FieldAccessAnalyzer
import sz.remapper.asm.isStatic
import sz.remapper.pool.ClassIndex
import sz.remapper.pool.MethodSite
import java.io.PrintWriter
import java.io.StringWriter
import java.util.concurrent.Callable

/**
 * Exploration tool for writing processors. Loads the pool once and runs queries:
 *
 *   string <text>                     classes using an exact string constant
 *   strings <substring>               string constants containing a substring, with users
 *   class <name>                      declaration summary (all variants for a family)
 *   callers <owner> <name> <desc>     call sites of a method
 *   fieldusers <owner> <name> <desc>  access sites of a field
 *   typeusers <type>                  classes mentioning a type
 *   subs <name> / impls <name>        direct subclasses / implementers
 *   getter <owner> <name> <desc>      logical field returned by a getter, per variant
 *   access <owner> <name> <desc>      logical field accesses in a method, per variant
 *   code <owner> <name> <desc> [v]    bytecode listing
 */
@Command(name = "query", mixinStandardHelpOptions = true, description = ["Run exploration queries."])
class QueryCommand : Callable<Int> {
    @Mixin
    lateinit var inputs: Inputs

    @Option(names = ["-e"], description = ["Query to run; repeatable. Without -e, reads queries from stdin."])
    var queries: List<String> = emptyList()

    @Option(names = ["--limit"], description = ["Max rows per query (default 60)"])
    var limit: Int = 60

    override fun call(): Int {
        val (_, index) = inputs.load()
        val fa = FieldAccessAnalyzer(index)
        val source = queries.ifEmpty { generateSequence(::readlnOrNull).toList() }
        for (q in source) {
            if (q.isBlank()) continue
            println("> $q")
            try {
                run(index, fa, q.trim())
            } catch (e: Exception) {
                println("  error: $e")
            }
        }
        return 0
    }

    private fun run(index: ClassIndex, fa: FieldAccessAnalyzer, q: String) {
        val parts = q.split(' ', limit = 2)
        val arg = parts.getOrElse(1) { "" }
        val a = arg.split(' ').filter { it.isNotEmpty() }
        val pool = index.pool
        fun out(rows: Collection<Any>) {
            rows.take(limit).forEach { println("  $it") }
            if (rows.size > limit) println("  ... ${rows.size - limit} more")
        }
        when (parts[0]) {
            "string" -> out(index.sitesWithString(arg))
            "strings" -> out(index.sitesWithString { it.contains(arg) }.map { s ->
                "$s  ${s.method.instructions.toArray().mapNotNull { (it as? org.objectweb.asm.tree.LdcInsnNode)?.cst as? String }.filter { it.contains(arg) }.distinct()}"
            })
            "class" -> {
                val bodies = pool.bodies(a[0])
                if (bodies.isEmpty()) { println("  not in pool; users: ${index.usersOfType(a[0]).size}"); return }
                val n = bodies.first().node
                println("  ${if (pool.isFamily(n.name)) "family x${bodies.size}" else "plain"} access=0x${n.access.toString(16)} super=${n.superName} interfaces=${n.interfaces}")
                println("  super chain: ${index.superChain(n.name)}")
                bodies.forEach { b -> println("  fields[$b]: " + b.node.fields.joinToString { "${if (it.isStatic()) "static " else ""}${it.name}:${it.desc}" }) }
                println("  methods (${n.methods.size}):")
                n.methods.forEach { m -> println("    ${if (m.isStatic()) "static " else ""}${m.name}${m.desc} insns=${FieldAccessAnalyzer.size(m)}") }
                println("  users=${index.usersOfType(n.name).size} subs=${index.directSubclasses(n.name)} impls=${index.directImplementers(n.name)}")
            }
            "callers" -> out(index.callersOf(a[0], a[1], a[2]))
            "fieldusers" -> out(index.usersOfField(a[0], a[1], a[2]))
            "typeusers" -> out(index.usersOfType(a[0]).sorted())
            "subs" -> out(index.directSubclasses(a[0]).sorted())
            "impls" -> out(index.directImplementers(a[0]).sorted())
            "getter" -> pool.bodies(a[0]).forEach { b ->
                val s = FieldAccessAnalyzer.site(b, a[1], a[2])
                println("  $b -> ${s?.let(fa::returnedField)}")
            }
            "access" -> pool.bodies(a[0]).forEach { b ->
                val s = FieldAccessAnalyzer.site(b, a[1], a[2]) ?: return@forEach
                println("  $b:")
                fa.accesses(s).forEach { println("    ${if (it.isWrite) "W" else "R"} ${it.path}") }
            }
            "code" -> {
                val bodies = pool.bodies(a[0])
                val b = if (a.size > 3) bodies.first { it.variant == a[3].toInt() } else bodies.first()
                val s = FieldAccessAnalyzer.site(b, a[1], a[2]) ?: error("no such method")
                println(listing(s))
            }
            else -> println("  unknown query")
        }
    }

    private fun listing(site: MethodSite): String {
        val t = Textifier()
        val v = TraceMethodVisitor(t)
        val m: MethodNode = site.method
        m.instructions.forEach { it.accept(v) }
        m.tryCatchBlocks.forEach { it.accept(v) }
        val sw = StringWriter()
        t.print(PrintWriter(sw))
        return "  $site\n" + sw.toString().lines().filterNot { it.trim() == "NOP" }.joinToString("\n")
    }
}
