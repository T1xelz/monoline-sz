package sz.remapper.cli

import picocli.CommandLine.Option
import sz.remapper.pool.ClassIndex
import sz.remapper.pool.ClassPool
import java.nio.file.Path

/** Input options shared by every command. */
class Inputs {
    @Option(
        names = ["--deobfuscated"],
        description = ["Output folder of `sz deobfuscate`: uses <dir>/classes.jar and every variant in " +
            "<dir>/variants/<n>.jar. Default without --jar: $DEFAULT_DEOBFUSCATED (run from the repository root)"],
    )
    var deobfuscated: Path? = null

    @Option(names = ["--jar"], description = ["Deobfuscated archive jar, instead of --deobfuscated"])
    var jar: Path? = null

    @Option(
        names = ["--variants"],
        description = ["Variant families: <dir>/<variant>.jar or <dir>/<variant>/<name>.class"],
    )
    var variants: Path? = null

    @Option(
        names = ["--extra"],
        description = ["Jar of additional ordinary classes missing from --jar; repeatable"],
    )
    var extra: List<Path> = emptyList()

    /** --deobfuscated, or its default when neither it nor --jar is given. */
    private val deobfuscatedDir: Path?
        get() = deobfuscated ?: if (jar == null) Path.of(DEFAULT_DEOBFUSCATED) else null

    /** The main jar after applying --deobfuscated. */
    val mainJar: Path
        get() = jar ?: deobfuscatedDir!!.resolve("classes.jar")

    /** The variant root after applying --deobfuscated. */
    val variantRoot: Path?
        get() = variants ?: deobfuscatedDir?.resolve("variants")

    companion object {
        const val DEFAULT_DEOBFUSCATED = "out/global/static/deobfuscate"
    }

    fun load(): Pair<ClassPool, ClassIndex> {
        val pool = ClassPool.load(mainJar, variantRoot, extra)
        return pool to ClassIndex(pool)
    }
}
