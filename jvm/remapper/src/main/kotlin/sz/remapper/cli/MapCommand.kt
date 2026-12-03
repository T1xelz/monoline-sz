package sz.remapper.cli

import org.slf4j.LoggerFactory
import picocli.CommandLine.Command
import picocli.CommandLine.Mixin
import picocli.CommandLine.Option
import sz.remapper.analysis.CodecCatalog
import sz.remapper.analysis.DetectionChecks
import sz.remapper.output.CodecTestWriter
import sz.remapper.output.ReportWriter
import sz.remapper.processor.MappingContext
import sz.remapper.processor.ProcessorManager
import sz.remapper.processor.ProcessorResult
import sz.remapper.processor.Processors
import java.nio.file.Path
import java.util.concurrent.Callable

@Command(name = "map", mixinStandardHelpOptions = true, description = ["Run all processors and write mappings.hpp / mappings.json."])
class MapCommand : Callable<Int> {
    private val log = LoggerFactory.getLogger(MapCommand::class.java)

    @Mixin
    lateinit var inputs: Inputs

    @Option(names = ["--out"], required = true, description = ["Output directory"])
    lateinit var out: Path

    @Option(
        names = ["--live"],
        description = ["Class file dumped from the live JVM, optionally <file>=<expected variant>; repeatable"],
    )
    var live: List<String> = emptyList()

    @Option(names = ["--codec-tests"], description = ["Codec methods to export with JVM test vectors (default 200)"])
    var codecTests: Int = 200

    override fun call(): Int {
        val (pool, index) = inputs.load()
        val codecs = CodecCatalog(index)
        val ctx = MappingContext(pool, index, codecs)
        val results = ProcessorManager(Processors.all()).run(ctx)
        val detection = DetectionChecks(index)
        val checks = detection.run(live)
        ReportWriter(ctx, results, detection.families, checks).write(
            out,
            mapOf("jar" to inputs.mainJar.toAbsolutePath().normalize().toString(),
                "variants" to inputs.variantRoot?.toAbsolutePath()?.normalize()?.toString(),
                "extra" to inputs.extra.joinToString(";") { it.toAbsolutePath().toString() }.ifEmpty { null }),
        )
        CodecTestWriter.write(out.resolve("codec_tests.json"), codecs, codecTests)
        val failed = results.count { it !is ProcessorResult.Done } + checks.count { !it.ok }
        log.info(
            "{} classes, {} methods, {} fields; {} processor or detection problems -> {}",
            ctx.classes.size, ctx.methods.size, ctx.fieldMappings.size, failed, out.toAbsolutePath(),
        )
        return if (failed == 0) 0 else 2
    }
}
