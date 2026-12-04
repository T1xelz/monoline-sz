package sz.remapper.processor

import org.slf4j.LoggerFactory

/** Outcome of one processor. */
sealed interface ProcessorResult {
    val processor: Processor

    data class Done(override val processor: Processor) : ProcessorResult
    data class Failed(override val processor: Processor, val reason: String) : ProcessorResult
    data class Skipped(override val processor: Processor, val missing: Set<String>) : ProcessorResult
}

/**
 * Runs processors in dependency order. A failing processor does not stop the run;
 * processors that depend on its keys are skipped and reported.
 */
class ProcessorManager(processors: List<Processor>) {
    private val log = LoggerFactory.getLogger(ProcessorManager::class.java)
    val ordered: List<Processor> = sort(processors)

    fun run(ctx: MappingContext): List<ProcessorResult> = ordered.map { p ->
        val missing = p.requires.filterNot(ctx::has).toSet()
        if (missing.isNotEmpty()) {
            log.warn("skip   {}: missing {}", p.id, missing)
            return@map ProcessorResult.Skipped(p, missing)
        }
        val restore = ctx.snapshot()
        try {
            p.run(ctx)
            val notProduced = p.produces.filterNot(ctx::has)
            if (notProduced.isNotEmpty()) throw MatchException("did not produce $notProduced")
            log.info("ok     {}", p.id)
            ProcessorResult.Done(p)
        } catch (e: MatchException) {
            restore()
            log.error("FAILED {}: {}", p.id, e.message)
            ProcessorResult.Failed(p, e.message ?: e.toString())
        }
    }

    private fun sort(processors: List<Processor>): List<Processor> {
        val producer = HashMap<String, Processor>()
        for (p in processors) for (k in p.produces) {
            producer.put(k, p)?.let { error("Key $k produced by both ${it.id} and ${p.id}") }
        }
        val result = ArrayList<Processor>()
        val state = HashMap<Processor, Int>() // 1 = visiting, 2 = done
        fun visit(p: Processor, path: List<String>) {
            when (state[p]) {
                2 -> return
                1 -> error("Processor dependency cycle: ${(path + p.id).joinToString(" -> ")}")
            }
            state[p] = 1
            for (k in p.requires) {
                val dep = producer[k] ?: error("${p.id} requires $k, which no processor produces")
                visit(dep, path + p.id)
            }
            state[p] = 2
            result += p
        }
        processors.forEach { visit(it, emptyList()) }
        return result
    }
}
