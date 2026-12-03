package sz.remapper.pool

import org.objectweb.asm.ClassReader
import org.objectweb.asm.tree.ClassNode
import org.slf4j.LoggerFactory
import java.nio.file.Files
import java.nio.file.Path
import java.util.zip.ZipFile
import kotlin.io.path.isDirectory
import kotlin.io.path.name
import kotlin.io.path.nameWithoutExtension

/**
 * One concrete class body.
 *
 * Ordinary classes have [variant] == null. Classes of a variant family (the loader
 * picks one of `<name>_$$ext$0..9` at random on every launch) appear once per variant,
 * all with the same [ClassNode.name] and [variant] set to the variant index.
 */
class ClassEntry(val node: ClassNode, val variant: Int?) {
    val name: String get() = node.name
    override fun toString(): String = if (variant == null) name else "$name#v$variant"
}

/**
 * All classes known to the remapper.
 *
 * The deobfuscated archive jar provides the ordinary classes. Variant families come
 * from a directory of `<variant>.jar` files (or `<variant>/<name>.class` folders). When a family is known,
 * the copy inside the jar is ignored: it is just one random variant and would
 * duplicate a variant already loaded from the directory.
 */
class ClassPool private constructor(
    private val plain: Map<String, ClassEntry>,
    private val families: Map<String, List<ClassEntry>>,
    /** Non-class resources from the jar, by path. Only names are kept. */
    val resources: List<String>,
    /**
     * The jar's own copy of each family class (one random variant, or a different
     * decode). Not part of [entries]; kept only to cross-check variant detection.
     */
    val jarCopies: Map<String, ClassNode>,
) {
    /** Every concrete body: plain classes plus every variant of every family. */
    val entries: List<ClassEntry> = plain.values + families.values.flatten()

    val familyNames: Set<String> get() = families.keys

    fun isFamily(name: String): Boolean = name in families

    /** Variants of [name], ordered by variant index; a plain class yields one entry. */
    fun bodies(name: String): List<ClassEntry> =
        families[name] ?: plain[name]?.let(::listOf) ?: emptyList()

    /** Any body of [name]. Useful for structure that is identical across variants (methods, super types). */
    fun any(name: String): ClassEntry? = families[name]?.first() ?: plain[name]

    fun contains(name: String): Boolean = name in plain || name in families

    companion object {
        private val log = LoggerFactory.getLogger(ClassPool::class.java)
        private const val READ_FLAGS = ClassReader.SKIP_FRAMES

        /**
         * [extras]: jars of ordinary classes the main jar lacks (classes referenced only by
         * variant bodies). A class already in [jar] or a family wins over an extra copy.
         */
        fun load(jar: Path, variantsRoot: Path?, extras: List<Path> = emptyList()): ClassPool {
            val families = variantsRoot?.let(::loadFamilies) ?: emptyMap()
            val plain = LinkedHashMap<String, ClassEntry>()
            val resources = ArrayList<String>()
            val jarCopies = LinkedHashMap<String, ClassNode>()
            var broken = 0

            ZipFile(jar.toFile()).use { zip ->
                for (entry in zip.entries()) {
                    if (entry.isDirectory) continue
                    if (!entry.name.endsWith(".class")) {
                        resources += entry.name
                        continue
                    }
                    val bytes = zip.getInputStream(entry).use { it.readBytes() }
                    if (!isClassFile(bytes)) {
                        // The archive ships empty package-info.class records; they are resources.
                        resources += entry.name
                        continue
                    }
                    val node = readOrNull(bytes)
                    if (node == null) {
                        broken++
                        continue
                    }
                    if (node.name in families) {
                        jarCopies[node.name] = node
                        continue
                    }
                    plain[node.name] = ClassEntry(node, null)
                }
            }

            var added = 0
            for (extra in extras) {
                ZipFile(extra.toFile()).use { zip ->
                    for (entry in zip.entries()) {
                        if (entry.isDirectory || !entry.name.endsWith(".class")) continue
                        val node = readOrNull(zip.getInputStream(entry).use { it.readBytes() })
                        if (node == null) { broken++; continue }
                        if (node.name in families || node.name in plain) continue
                        plain[node.name] = ClassEntry(node, null)
                        added++
                    }
                }
            }
            if (extras.isNotEmpty()) log.info("Added {} classes from {} extra jar(s)", added, extras.size)

            log.info(
                "Loaded {} plain classes, {} families ({} variant bodies), {} resources, {} unreadable",
                plain.size, families.size, families.values.sumOf { it.size }, resources.size, broken,
            )
            return ClassPool(plain, families, resources, jarCopies)
        }

        /**
         * Variant bodies from `<root>`: one `<variant>.jar` per variant holding that variant
         * of every family, as `sz deobfuscate` writes them, or a `<variant>/` folder of loose
         * `<name>.class` files, such as classes dumped from the live game.
         */
        private fun loadFamilies(root: Path): Map<String, List<ClassEntry>> {
            require(root.isDirectory()) { "Variant directory not found: $root" }
            val byName = HashMap<String, MutableList<ClassEntry>>()
            fun add(variant: Int, source: String, expected: String, bytes: ByteArray) {
                val node = readOrNull(bytes) ?: error("Unreadable variant class: $source")
                check(node.name == expected) { "Variant file $source declares ${node.name}" }
                val list = byName.getOrPut(node.name) { ArrayList() }
                check(list.none { it.variant == variant }) { "Variant $variant of ${node.name} appears twice" }
                list += ClassEntry(node, variant)
            }
            Files.list(root).use { paths ->
                paths.forEach { path ->
                    val jarVariant = path.name.removeSuffix(".jar").toIntOrNull()
                        ?.takeIf { path.name.endsWith(".jar") && Files.isRegularFile(path) }
                    val dirVariant = path.name.toIntOrNull()?.takeIf { path.isDirectory() }
                    if (jarVariant != null) {
                        ZipFile(path.toFile()).use { zip ->
                            for (entry in zip.entries()) {
                                if (entry.isDirectory || !entry.name.endsWith(".class")) continue
                                add(jarVariant, "$path!${entry.name}", entry.name.removeSuffix(".class"),
                                    zip.getInputStream(entry).use { it.readBytes() })
                            }
                        }
                    } else if (dirVariant != null) {
                        Files.list(path).use { files ->
                            files.filter { it.name.endsWith(".class") }.forEach { file ->
                                add(dirVariant, file.toString(), file.nameWithoutExtension, Files.readAllBytes(file))
                            }
                        }
                    }
                }
            }
            val counts = byName.values.map { it.size }.toSet()
            check(counts.size <= 1) { "Families have different variant counts: $counts" }
            return byName.mapValues { (_, list) -> list.sortedBy { it.variant } }.toSortedMap()
        }

        /** Reads a single class file, e.g. a class dumped from the live JVM. */
        fun readClass(path: Path): ClassNode =
            readOrNull(Files.readAllBytes(path)) ?: error("Unreadable class file: $path")

        private fun isClassFile(bytes: ByteArray): Boolean =
            bytes.size >= 4 && bytes[0] == 0xCA.toByte() && bytes[1] == 0xFE.toByte() &&
                bytes[2] == 0xBA.toByte() && bytes[3] == 0xBE.toByte()

        private fun readOrNull(bytes: ByteArray): ClassNode? = try {
            ClassNode().also { ClassReader(bytes).accept(it, READ_FLAGS) }
        } catch (_: Exception) {
            null
        }
    }
}
