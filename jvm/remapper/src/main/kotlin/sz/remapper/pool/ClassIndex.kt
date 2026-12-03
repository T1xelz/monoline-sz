package sz.remapper.pool

import org.objectweb.asm.tree.FieldInsnNode
import org.objectweb.asm.tree.MethodInsnNode
import org.objectweb.asm.tree.MethodNode
import org.slf4j.LoggerFactory
import sz.remapper.asm.descTypes
import sz.remapper.asm.referencedTypes
import sz.remapper.asm.strings

/** A method body inside a concrete class body. */
data class MethodSite(val entry: ClassEntry, val method: MethodNode) {
    val owner: String get() = entry.name
    override fun toString(): String = "$entry.${method.name}${method.desc}"
}

/** Member reference key: `owner.name desc` (methods) or `owner.name:desc` (fields). */
fun methodKey(owner: String, name: String, desc: String) = "$owner.$name$desc"
fun fieldKey(owner: String, name: String, desc: String) = "$owner.$name:$desc"

/**
 * Reverse indexes over every class body of a [ClassPool].
 *
 * All lookups return sites from every variant, so a caller that cares about
 * variants must group by [ClassEntry.variant] itself.
 */
class ClassIndex(val pool: ClassPool) {
    private val stringSites = HashMap<String, MutableList<MethodSite>>()
    private val callers = HashMap<String, MutableList<MethodSite>>()
    private val fieldUsers = HashMap<String, MutableList<MethodSite>>()
    private val typeUsers = HashMap<String, MutableSet<String>>()
    private val subclasses = HashMap<String, MutableSet<String>>()
    private val implementers = HashMap<String, MutableSet<String>>()

    init {
        val log = LoggerFactory.getLogger(ClassIndex::class.java)
        for (entry in pool.entries) {
            val cn = entry.node
            cn.superName?.let { subclasses.getOrPut(it) { HashSet() } += cn.name }
            cn.interfaces.forEach { implementers.getOrPut(it) { HashSet() } += cn.name }
            cn.fields.forEach { f -> descTypes(f.desc).forEach { addTypeUser(it, cn.name) } }

            for (m in cn.methods) {
                descTypes(m.desc).forEach { addTypeUser(it, cn.name) }
                val site = MethodSite(entry, m)
                m.strings().distinct().forEach { stringSites.getOrPut(it) { ArrayList() } += site }
                for (insn in m.instructions) {
                    when (insn) {
                        is MethodInsnNode -> callers.getOrPut(methodKey(insn.owner, insn.name, insn.desc)) { ArrayList() } += site
                        is FieldInsnNode -> fieldUsers.getOrPut(fieldKey(insn.owner, insn.name, insn.desc)) { ArrayList() } += site
                    }
                    insn.referencedTypes().forEach { addTypeUser(it, cn.name) }
                }
            }
        }
        log.info("Indexed {} strings, {} called methods, {} accessed fields", stringSites.size, callers.size, fieldUsers.size)
    }

    private fun addTypeUser(type: String, user: String) {
        if (type != user) typeUsers.getOrPut(type) { HashSet() } += user
    }

    fun sitesWithString(s: String): List<MethodSite> = stringSites[s].orEmpty().distinct()

    /** Sites whose strings satisfy [predicate]; scans the string table, not the classes. */
    fun sitesWithString(predicate: (String) -> Boolean): List<MethodSite> =
        stringSites.entries.filter { predicate(it.key) }.flatMap { it.value }.distinct()

    fun callersOf(owner: String, name: String, desc: String): List<MethodSite> =
        callers[methodKey(owner, name, desc)].orEmpty().distinct()

    fun usersOfField(owner: String, name: String, desc: String): List<MethodSite> =
        fieldUsers[fieldKey(owner, name, desc)].orEmpty().distinct()

    /** Classes whose declarations or code mention [type]. */
    fun usersOfType(type: String): Set<String> = typeUsers[type].orEmpty()

    fun directSubclasses(name: String): Set<String> = subclasses[name].orEmpty()
    fun directImplementers(name: String): Set<String> = implementers[name].orEmpty()

    /** Super chain of [name], starting with [name] itself, stopping at the first class not in the pool. */
    fun superChain(name: String): List<String> {
        val out = ArrayList<String>()
        var cur: String? = name
        while (cur != null && cur !in out) {
            out += cur
            cur = pool.any(cur)?.node?.superName
        }
        return out
    }
}
