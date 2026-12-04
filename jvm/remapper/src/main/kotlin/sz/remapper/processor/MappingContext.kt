package sz.remapper.processor

import org.objectweb.asm.Type
import sz.remapper.analysis.CodecCatalog
import sz.remapper.analysis.CodecProgram
import sz.remapper.analysis.FieldAccessAnalyzer
import sz.remapper.asm.isStatic
import sz.remapper.asm.method
import sz.remapper.model.ChainMapping
import sz.remapper.model.ClassMapping
import sz.remapper.model.DerivedMapping
import sz.remapper.model.FieldMapping
import sz.remapper.model.FieldPath
import sz.remapper.model.MethodMapping
import sz.remapper.pool.ClassEntry
import sz.remapper.pool.ClassIndex
import sz.remapper.pool.ClassPool
import sz.remapper.pool.MethodSite

/** Raised when a matcher does not find exactly what it expects. */
class MatchException(message: String) : RuntimeException(message)

/**
 * Shared state of one remapping run: the class pool, indexes, and every mapping produced so far.
 *
 * Registration methods verify what they are given, so a processor can only publish
 * mappings that hold for every variant of a family.
 */
class MappingContext(val pool: ClassPool, val index: ClassIndex, val codecs: CodecCatalog) {
    val fields = FieldAccessAnalyzer(index)

    private val classMap = LinkedHashMap<String, ClassMapping>()
    private val fieldMap = LinkedHashMap<String, FieldMapping>()
    private val methodMap = LinkedHashMap<String, MethodMapping>()
    private val chainMap = LinkedHashMap<String, ChainMapping>()
    private val derivedMap = LinkedHashMap<String, DerivedMapping>()

    val classes: Map<String, ClassMapping> get() = classMap
    val fieldMappings: Map<String, FieldMapping> get() = fieldMap
    val methods: Map<String, MethodMapping> get() = methodMap
    val chains: Map<String, ChainMapping> get() = chainMap
    val derived: Map<String, DerivedMapping> get() = derivedMap

    /** Captures the registries so a failed processor leaves no partial results. */
    internal fun snapshot(): () -> Unit {
        val c = LinkedHashMap(classMap); val f = LinkedHashMap(fieldMap); val m = LinkedHashMap(methodMap)
        val ch = LinkedHashMap(chainMap); val d = LinkedHashMap(derivedMap)
        return {
            chainMap.clear(); chainMap.putAll(ch)
            derivedMap.clear(); derivedMap.putAll(d)
            classMap.clear(); classMap.putAll(c)
            fieldMap.clear(); fieldMap.putAll(f)
            methodMap.clear(); methodMap.putAll(m)
        }
    }

    fun has(key: String): Boolean = key in classMap || key in fieldMap || key in methodMap || key in chainMap || key in derivedMap

    // ---- matching helpers -------------------------------------------------------------

    /** Exactly one candidate, or a [MatchException] that lists what was found. */
    fun <T> unique(what: String, candidates: Collection<T>): T {
        val distinct = candidates.distinct()
        if (distinct.size == 1) return distinct.first()
        val shown = distinct.take(10).joinToString { it.toString() }
        throw MatchException("$what: expected exactly 1 candidate, found ${distinct.size}${if (distinct.isEmpty()) "" else " [$shown]"}")
    }

    fun check(condition: Boolean, message: () -> String) {
        if (!condition) throw MatchException(message())
    }

    /** Names of classes containing [s] as a string constant. */
    fun classesWithString(s: String): Set<String> = index.sitesWithString(s).map { it.owner }.toSet()

    // ---- registration ------------------------------------------------------------------

    fun className(key: String): String = classMap[key]?.name ?: throw MatchException("class $key not mapped")
    fun classMapping(key: String): ClassMapping = classMap[key] ?: throw MatchException("class $key not mapped")
    fun method(key: String): MethodMapping = methodMap[key] ?: throw MatchException("method $key not mapped")
    fun field(key: String): FieldMapping = fieldMap[key] ?: throw MatchException("field $key not mapped")

    fun putClass(key: String, name: String, evidence: String): ClassMapping {
        val existing = classMap[key]
        if (existing != null) {
            check(existing.name == name) { "class $key already mapped to ${existing.name}, not $name" }
            return existing
        }
        classMap.values.firstOrNull { it.name == name }?.let {
            throw MatchException("class $name is already mapped as ${it.key}; cannot also be $key")
        }
        return ClassMapping(key, name, pool.isFamily(name), pool.contains(name), evidence).also { classMap[key] = it }
    }

    /** Registers a method of a mapped class; it must exist with the same shape in every body. */
    fun putMethod(key: String, ownerKey: String, name: String, desc: String, evidence: String): MethodMapping {
        val owner = className(ownerKey)
        val bodies = pool.bodies(owner)
        check(bodies.isNotEmpty()) { "method $key: owner $owner has no body" }
        val statics = bodies.map { b ->
            val m = b.node.method(name, desc) ?: throw MatchException("method $key: $name$desc missing in $b")
            m.isStatic()
        }.toSet()
        check(statics.size == 1) { "method $key: static flag differs between variants" }
        return MethodMapping(key, ownerKey, owner, name, desc, statics.single(), evidence).also { methodMap[key] = it }
    }

    /**
     * Registers a field through a mapped getter: for every body of the owner the getter
     * must return exactly one logical field. Optionally a mapped setter must store into
     * the very same field in every body.
     */
    fun putFieldFromAccessors(key: String, getterKey: String, setterKey: String?, evidence: String): FieldMapping {
        val getter = method(getterKey)
        val setter = setterKey?.let(::method)
        val paths = LinkedHashMap<Int?, FieldPath>()
        for (body in pool.bodies(getter.owner)) {
            val site = site(body, getter.name, getter.desc)
            val path = fields.returnedField(site)
                ?: throw MatchException("field $key: getter $site does not return a single field")
            if (setter != null) {
                val sp = fields.assignedField(site(body, setter.name, setter.desc))
                check(sp?.storage == path.storage) { "field $key: setter writes $sp but getter reads $path in $body" }
            }
            paths[body.variant] = path
        }
        val desc = Type.getReturnType(getter.desc).descriptor
        return putField(key, getter.ownerKey, desc, getter.isStatic, paths, evidence)
    }

    /**
     * The single logical field returned by all of [getters] (name + desc on the owner),
     * resolved per body. Several equivalent getters are allowed; they must agree.
     */
    fun returnedByAll(ownerKey: String, getters: Collection<Pair<String, String>>): Map<Int?, FieldPath> {
        val owner = className(ownerKey)
        check(getters.isNotEmpty()) { "no getters given for $ownerKey" }
        val paths = LinkedHashMap<Int?, FieldPath>()
        for (body in pool.bodies(owner)) {
            val found = getters.map { (n, d) ->
                val s = site(body, n, d)
                fields.returnedField(s) ?: throw MatchException("$s does not return a single field")
            }
            unique("storage returned by ${getters.map { it.first + it.second }} in $body", found.map { it.storage })
            paths[body.variant] = found.first()
        }
        return paths
    }

    /** Registers a chain; each step's owner must accept the previous step's value. */
    fun putChain(key: String, description: String, steps: List<String>): ChainMapping {
        check(steps.isNotEmpty()) { "chain $key is empty" }
        val mapped = steps.map(::field)
        check(mapped.first().isStatic) { "chain $key must start at a static field, ${steps.first()} is not" }
        mapped.zipWithNext().forEach { (prev, next) ->
            check(!next.isStatic) { "chain $key: step ${next.key} is static" }
            val valueType = Type.getType(prev.desc)
            check(valueType.sort == Type.OBJECT) { "chain $key: ${prev.key} is not an object" }
            val nextOwner = className(next.ownerKey)
            check(nextOwner in index.superChain(valueType.internalName)) {
                "chain $key: ${prev.key} yields ${valueType.internalName}, which is not a ${next.ownerKey} ($nextOwner)"
            }
        }
        val last = Type.getType(mapped.last().desc)
        val result = if (last.sort == Type.OBJECT) classMap.values.firstOrNull { it.name == last.internalName }?.key else null
        return ChainMapping(key, description, steps, result).also { chainMap[key] = it }
    }

    /**
     * Registers a value computed from fields of the same object; see [DerivedMapping].
     * Source and XOR fields must be mapped on [ownerKey] (or one of its supers) and be
     * 64-bit when combined, so the XOR acts on whole raw values.
     */
    fun putDerived(
        key: String,
        ownerKey: String,
        sourceKey: String,
        xorKey: String?,
        program: CodecProgram,
        evidence: String,
    ): DerivedMapping {
        check(key !in derivedMap) { "derived $key already mapped" }
        val owner = className(ownerKey)
        val source = field(sourceKey)
        val sourceOwner = className(source.ownerKey)
        check(sourceOwner in index.superChain(owner)) { "derived $key: source ${source.key} is not on $owner" }
        check(!source.isStatic) { "derived $key: source ${source.key} is static" }
        check(source.desc.length == 1 && source.desc[0] == program.type) {
            "derived $key: source type ${source.desc} does not match program type ${program.type}"
        }
        xorKey?.let(::field)?.let { x ->
            check(className(x.ownerKey) in index.superChain(owner)) { "derived $key: xor ${x.key} is not on $owner" }
            check(!x.isStatic) { "derived $key: xor ${x.key} is static" }
            check(x.desc in setOf("J", "D") && source.desc in setOf("J", "D")) { "derived $key: XOR needs 64-bit values" }
        }
        return DerivedMapping(key, ownerKey, program.type, sourceKey, xorKey, program, evidence).also { derivedMap[key] = it }
    }

    fun putField(
        key: String,
        ownerKey: String,
        desc: String,
        isStatic: Boolean,
        paths: Map<Int?, FieldPath>,
        evidence: String,
    ): FieldMapping {
        val owner = className(ownerKey)
        val expected = pool.bodies(owner).map { it.variant }.toSet()
        check(paths.keys == expected) { "field $key: paths for ${paths.keys}, bodies are $expected" }
        paths.forEach { (v, p) ->
            val pathOwner = when (p) {
                is FieldPath.Direct -> p.owner
                is FieldPath.Virtual -> p.owner
            }
            check(pathOwner == owner || index.superChain(owner).contains(pathOwner)) {
                "field $key: variant $v path is owned by $pathOwner, not $owner"
            }
            // Every field a path reads must be declared where the path says.
            val body = pool.bodies(owner).first { it.variant == v }
            fun declared(cls: String, name: String, desc: String): Boolean {
                val node = if (cls == owner) body.node else pool.any(cls)?.node
                return node?.fields?.any { it.name == name && it.desc == desc } == true
            }
            when (p) {
                is FieldPath.Direct -> check(declared(p.owner, p.name, p.desc)) { "field $key: $p not declared (variant $v)" }
                is FieldPath.Virtual -> {
                    check(declared(p.owner, p.holderField, p.holderFieldDesc)) { "field $key: holder field of $p not declared (variant $v)" }
                    check(declared(p.implClass, p.implField, p.implFieldDesc)) { "field $key: impl field of $p not declared" }
                    p.codec?.let { c -> check(declared(p.implClass, c.field, c.fieldDesc)) { "field $key: codec field of $p not declared" } }
                }
            }
        }
        val withDecoders = paths.mapValues { (_, p) -> attachDecoders(key, p) }
        return FieldMapping(key, ownerKey, desc, isStatic, withDecoders, evidence).also { fieldMap[key] = it }
    }

    /** Encoded holder slots get a verified decode program for every possible codec class. */
    private fun attachDecoders(key: String, p: FieldPath): FieldPath {
        if (p !is FieldPath.Virtual) return p
        val c = p.codec ?: return p
        check(c.impls.isNotEmpty()) { "field $key: codec ${c.decodeOwner} has no implementations" }
        val decoders = c.impls.associateWith { impl ->
            codecs.get(impl, c.decodeName, c.decodeDesc)?.program
                ?: throw MatchException("field $key: no verified program for codec $impl.${c.decodeName}${c.decodeDesc}")
        }
        return p.copy(codec = c.copy(decoders = decoders))
    }

    fun site(body: ClassEntry, name: String, desc: String): MethodSite =
        FieldAccessAnalyzer.site(body, name, desc) ?: throw MatchException("$name$desc missing in $body")
}
