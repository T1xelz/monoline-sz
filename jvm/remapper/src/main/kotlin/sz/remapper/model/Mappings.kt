package sz.remapper.model

import sz.remapper.analysis.CodecProgram

/**
 * Mapping results. Keys are the stable human names used by consumers
 * (`Minecraft`, `Minecraft.player`, `Minecraft.getInstance`); values hold the
 * obfuscated names of the current build.
 */
data class ClassMapping(
    val key: String,
    val name: String,
    /** True when the loader picks one of several variants at random on each launch. */
    val family: Boolean,
    /** False when the class is known only from references (its body could not be decoded). */
    val present: Boolean,
    /** How the class was recognised; written to the JSON for review. */
    val evidence: String,
)

data class MethodMapping(
    val key: String,
    val ownerKey: String,
    val owner: String,
    val name: String,
    val desc: String,
    val isStatic: Boolean,
    val evidence: String,
)

/**
 * A logical field. For an ordinary class [paths] has the single key `null`.
 * For a family it has one entry per variant index.
 */
data class FieldMapping(
    val key: String,
    val ownerKey: String,
    /** Logical value type descriptor (independent of how the value is stored). */
    val desc: String,
    val isStatic: Boolean,
    val paths: Map<Int?, FieldPath>,
    val evidence: String,
)

/** A minimal set of fields that exists only in one variant of a family. */
data class VariantFingerprint(val variant: Int, val fields: List<Pair<String, String>>)

/**
 * A full access path: start at a static field, then follow instance fields, each
 * read from the object produced by the previous step. Every step names a
 * [FieldMapping]; its owner class picks its own variant independently at runtime.
 */
data class ChainMapping(
    val key: String,
    val description: String,
    val steps: List<String>,
    /** Class key of the final value, if it is a mapped class. */
    val resultClassKey: String?,
)

/**
 * A value computed from mapped fields of one object, for values the game never stores
 * in plain form (entity coordinates).
 *
 * Read [sourceKey] (and [xorKey] when set) from the same object, take both as raw bits,
 * XOR them, then run [program] on the result: `value = program(bits(source) ^ bits(xor))`.
 * [type] is the JVM descriptor letter of the result (and of the program).
 */
data class DerivedMapping(
    val key: String,
    val ownerKey: String,
    val type: Char,
    val sourceKey: String,
    val xorKey: String?,
    val program: CodecProgram,
    val evidence: String,
)
