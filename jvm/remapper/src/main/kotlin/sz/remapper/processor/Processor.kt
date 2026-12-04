package sz.remapper.processor

/**
 * One recognition step.
 *
 * A processor declares the mapping keys it needs ([requires]) and the keys it promises
 * ([produces]). It must publish every promised key or throw [MatchException]; the
 * manager checks this. Matchers must rely on behaviour (strings, constants, call and
 * data flow, shapes relative to already mapped classes), never on obfuscated names,
 * member order or counts that the obfuscator randomises.
 */
abstract class Processor {
    open val id: String get() = javaClass.simpleName
    abstract val requires: Set<String>
    abstract val produces: Set<String>

    abstract fun run(ctx: MappingContext)
}
