package sz.remapper.analysis

import org.objectweb.asm.tree.ClassNode
import sz.remapper.asm.isStatic
import sz.remapper.pool.ClassEntry
import sz.remapper.pool.ClassIndex

/** A field as a runtime lookup sees it (JNI `GetFieldID` / `GetStaticFieldID`). */
data class FieldKey(val name: String, val desc: String, val isStatic: Boolean) {
    override fun toString() = "${if (isStatic) "static " else ""}$name:$desc"
}

/**
 * Detection rule for one variant: it is the loaded one iff every [present] field exists
 * and no [absent] field exists. Exactly one variant must match; zero matches means an
 * unknown variant, more than one means ambiguity. Both are errors, never a guess.
 */
data class VariantFingerprint(val variant: Int, val present: List<FieldKey>, val absent: List<FieldKey>) {
    fun matches(has: (FieldKey) -> Boolean): Boolean = present.all(has) && absent.none(has)
}

/** How a loaded class body was matched to a variant. */
enum class DetectStatus {
    /** Declared field set equals one known variant exactly. The only fully trusted result. */
    EXACT,
    /** No exact match, but exactly one present/absent rule matches: layout changed, treat as suspect. */
    RULES,
    /** Nothing matches: unknown variant. */
    UNKNOWN,
    /** Several rules match. */
    AMBIGUOUS,
}

data class DetectResult(val status: DetectStatus, val variant: Int?)

/**
 * Detection data for a family.
 *
 * Primary rule: the runtime reads the declared fields of the loaded class (STALZONE
 * `jvm_fields`: `declared_fields_view(klass)`, own fields only) and compares the whole
 * set (name, descriptor, static) with each variant's [declared] set. Variant sets are
 * pairwise distinct (checked here), so at most one can match.
 * Fallback: [fingerprints] rules, which survive small layout changes but are reported
 * as [DetectStatus.RULES].
 */
data class FamilyFingerprints(
    val fingerprints: List<VariantFingerprint>,
    /** Full declared field set of every variant, in declaration order. */
    val declared: Map<Int, List<FieldKey>>,
    /** name+desc visible through super classes and interfaces; never used in rules. */
    val inherited: Set<Pair<String, String>>,
    /** Super types whose fields are unknown (not in the pool and not java.lang.Object). */
    val unknownSupers: List<String>,
) {
    fun detect(body: ClassNode): DetectResult =
        detect(body.fields.map { FieldKey(it.name, it.desc, it.isStatic()) })

    /** Same algorithm the generated C++ helper runs. */
    fun detect(fields: List<FieldKey>): DetectResult {
        val own = fields.toSet()
        val exact = declared.filterValues { it.size == own.size && own.containsAll(it) }.keys
        if (exact.size == 1) return DetectResult(DetectStatus.EXACT, exact.single())
        val has = { k: FieldKey -> k in own }
        val byRules = fingerprints.filter { it.matches(has) }
        return when (byRules.size) {
            0 -> DetectResult(DetectStatus.UNKNOWN, null)
            1 -> DetectResult(DetectStatus.RULES, byRules.single().variant)
            else -> DetectResult(DetectStatus.AMBIGUOUS, null)
        }
    }
}

/**
 * Builds per-variant detection rules for a family.
 *
 * Methods of a family are identical in every variant; field layouts are not. Rules use
 * only fields that are declared by the family itself (a lookup also searches super
 * classes and interfaces, so inherited names would match every variant), and whose
 * static flag is the same wherever the name+desc occurs. Every rule is then checked
 * against every variant: each variant must be recognised as itself and nothing else.
 */
object VariantFingerprints {
    private const val MIN_PRESENT = 2

    fun compute(bodies: List<ClassEntry>, index: ClassIndex): FamilyFingerprints {
        val sets = bodies.associate { e -> e.variant!! to e.node.fields.map { FieldKey(it.name, it.desc, it.isStatic()) }.toSet() }
        val (inherited, unknown) = inheritedFields(bodies.first().node, index)

        // name+desc that occur with both static flags in the family are unsafe.
        val mixed = sets.values.flatten().groupBy { it.name to it.desc }
            .filterValues { ks -> ks.map { it.isStatic }.distinct().size > 1 }.keys
        fun usable(k: FieldKey) = (k.name to k.desc) !in inherited && (k.name to k.desc) !in mixed

        val rules = sets.keys.sorted().map { v ->
            val own = sets.getValue(v).filter(::usable).sortedWith(compareBy({ it.name }, { it.desc }, { it.isStatic }))
            val others = sets.filterKeys { it != v }
            val present = pickPresent(v, own, others.values)
            val absent = pickAbsent(sets.getValue(v), others.mapValues { (_, s) -> s.filter(::usable) })
            VariantFingerprint(v, present, absent)
        }

        val result = FamilyFingerprints(
            rules,
            bodies.associate { e -> e.variant!! to e.node.fields.map { FieldKey(it.name, it.desc, it.isStatic()) } },
            inherited,
            unknown,
        )
        selfCheck(result, sets)
        return result
    }

    /**
     * Proves the rules cannot pick a wrong known variant:
     * - variant field sets are pairwise distinct (exact matching is unambiguous);
     * - every variant is detected as itself, exactly;
     * - with exact matching disabled (layout drift), every variant still matches only its own rule;
     * - removing or adding any single field never makes a body match another variant's rule.
     */
    private fun selfCheck(r: FamilyFingerprints, sets: Map<Int, Set<FieldKey>>) {
        val vs = sets.keys.sorted()
        for (i in vs.indices) for (j in i + 1 until vs.size) {
            check(sets.getValue(vs[i]) != sets.getValue(vs[j])) { "variants ${vs[i]} and ${vs[j]} have identical fields" }
        }
        val allFields = sets.values.flatten().toSet()
        for (v in vs) {
            val own = sets.getValue(v)
            val d = r.detect(own.toList())
            check(d == DetectResult(DetectStatus.EXACT, v)) { "variant $v detected as $d" }
            val ruleHits = r.fingerprints.filter { fp -> fp.matches { it in own } }.map { it.variant }
            check(ruleHits == listOf(v)) { "variant $v matches rules of $ruleHits" }
            // Single-field drift: result may degrade to UNKNOWN, never to another variant.
            val drifts = own.map { own - it } + (allFields - own).map { own + it }
            for (drift in drifts) {
                val got = r.detect(drift.toList())
                check(got.variant == null || got.variant == v) { "variant $v with one field changed detected as $got" }
            }
        }
    }

    private fun pickPresent(v: Int, own: List<FieldKey>, others: Collection<Set<FieldKey>>): List<FieldKey> {
        fun separates(c: List<FieldKey>) = others.none { o -> o.containsAll(c) }
        val minimal = sequence {
            own.forEach { yield(listOf(it)) }
            for (i in own.indices) for (j in i + 1 until own.size) yield(listOf(own[i], own[j]))
            for (i in own.indices) for (j in i + 1 until own.size) for (k in j + 1 until own.size) yield(listOf(own[i], own[j], own[k]))
        }.firstOrNull(::separates) ?: error("variant $v: no separating field set of up to 3 own fields")
        // Extra present fields make a damaged or unknown variant fail instead of matching.
        val extra = own.filter { it !in minimal }.sortedBy { k -> others.count { k in it } }
        return minimal + extra.take((MIN_PRESENT - minimal.size).coerceAtLeast(0))
    }

    /** Greedy cover: for each other variant, one field it has and this variant lacks. */
    private fun pickAbsent(mine: Set<FieldKey>, others: Map<Int, List<FieldKey>>): List<FieldKey> {
        val mineNames = mine.map { it.name to it.desc }.toSet()
        val candidates = others.mapValues { (_, ks) -> ks.filter { (it.name to it.desc) !in mineNames }.toSet() }
        val uncovered = candidates.filterValues { it.isNotEmpty() }.keys.toMutableSet()
        val chosen = ArrayList<FieldKey>()
        while (uncovered.isNotEmpty()) {
            val best = uncovered.flatMap { candidates.getValue(it) }.distinct()
                .maxWith(compareBy<FieldKey> { k -> uncovered.count { k in candidates.getValue(it) } }.thenByDescending { it.name }.thenByDescending { it.desc })
            chosen += best
            uncovered.removeAll { best in candidates.getValue(it) }
        }
        return chosen.sortedWith(compareBy({ it.name }, { it.desc }))
    }

    /** name+desc of fields visible through super classes and all super interfaces. */
    private fun inheritedFields(node: ClassNode, index: ClassIndex): Pair<Set<Pair<String, String>>, List<String>> {
        val out = HashSet<Pair<String, String>>()
        val unknown = ArrayList<String>()
        val seen = HashSet<String>()
        val queue = ArrayDeque<String>()
        node.superName?.let(queue::add)
        queue.addAll(node.interfaces)
        while (queue.isNotEmpty()) {
            val t = queue.removeFirst()
            if (!seen.add(t) || t == "java/lang/Object") continue
            val bodies = index.pool.bodies(t)
            if (bodies.isEmpty()) {
                unknown += t
                continue
            }
            for (b in bodies) {
                b.node.fields.forEach { out += it.name to it.desc }
                b.node.superName?.let(queue::add)
                queue.addAll(b.node.interfaces)
            }
        }
        return out to unknown
    }
}
