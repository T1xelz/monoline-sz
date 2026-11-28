package remapper.cli

import picocli.CommandLine.Option
import remapper.pool.ClassIndex
import remapper.pool.ClassPool
import java.nio.file.Path

/** Input options shared by every command. */
class Inputs {
    @Option(
        names = ["--szdeob"],
        description = ["Output directory of `python -m szdeob build` in class-repairing: uses <dir>/final.jar " +
            "and every variant in <dir>/variants/<n>/final.jar. Default without --jar: $DEFAULT_SZDEOB " +
            "(run from SZ/remapper); RU: ../class-repairing/out-ru"],
    )
    var szdeob: Path? = null

    @Option(names = ["--jar"], description = ["Decoded archive jar (e.g. ../class-repairing/out/final.jar)"])
    var jar: Path? = null

    @Option(
        names = ["--variants"],
        description = ["Variant families: <dir>/<variant>/final.jar or <dir>/<variant>/<name>.class"],
    )
    var variants: Path? = null

    @Option(
        names = ["--extra"],
        description = ["Jar of additional ordinary classes missing from --jar; repeatable"],
    )
    var extra: List<Path> = emptyList()

    /** --szdeob, or class-repairing's output next to this project when neither it nor --jar is given. */
    private val szdeobDir: Path?
        get() = szdeob ?: if (jar == null) Path.of(DEFAULT_SZDEOB) else null

    /** The main jar after applying --szdeob. */
    val mainJar: Path
        get() = jar ?: szdeobDir!!.resolve("final.jar")

    /** The variant root after applying --szdeob. */
    val variantRoot: Path?
        get() = variants ?: szdeobDir?.resolve("variants")

    companion object {
        const val DEFAULT_SZDEOB = "../class-repairing/out"
    }

    fun load(): Pair<ClassPool, ClassIndex> {
        val pool = ClassPool.load(mainJar, variantRoot, extra)
        return pool to ClassIndex(pool)
    }
}
