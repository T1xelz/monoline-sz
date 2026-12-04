package sz.remapper.output

import sz.remapper.analysis.DetectionCheck
import sz.remapper.analysis.FamilyFingerprints
import sz.remapper.analysis.FieldKey
import sz.remapper.model.AccessOp
import sz.remapper.model.ChainMapping
import sz.remapper.model.FieldMapping
import sz.remapper.model.FieldPath
import sz.remapper.model.ops
import sz.remapper.processor.MappingContext
import sz.remapper.processor.ProcessorResult
import java.nio.file.Files
import java.nio.file.Path
import java.time.Instant

/**
 * Writes `mappings.json`, and through [CppMappingsWriter] and [CppGameWriter] the
 * C++ headers `mappings.hpp` and `game.hpp`, from a finished [MappingContext].
 *
 * Both files carry the same data with the same names. Everything a consumer needs is a
 * value, never prose: variants are integers (-1 for ordinary classes), field reads are
 * lists of [AccessOp]s, chains are lists of field keys with their ops inlined.
 */
class ReportWriter(
    private val ctx: MappingContext,
    private val results: List<ProcessorResult>,
    families: Map<String, FamilyFingerprints>,
    private val checks: List<DetectionCheck>,
) {
    /** Detection data per mapped class key (families only). */
    private val fingerprints: Map<String, FamilyFingerprints> = ctx.classes.values
        .filter { it.family }
        .associate { it.key to families.getValue(it.name) }

    fun write(outDir: Path, inputs: Map<String, String?>) {
        Files.createDirectories(outDir)
        val now = Instant.now().toString()
        Files.writeString(outDir.resolve("mappings.json"), Json.write(json(now, inputs)) + "\n")
        Files.writeString(outDir.resolve("mappings.hpp"), CppMappingsWriter(ctx, fingerprints).text(now, SCHEMA))
        val superOf = { key: String -> mappedSuper(ctx.classMapping(key).name) }
        Files.writeString(outDir.resolve("game.hpp"), CppGameWriter(ctx, superOf).text(now, SCHEMA))
    }

    private val classKeyByName: Map<String, String> = ctx.classes.values.associate { it.name to it.key }

    /** Key of the nearest mapped class up the super chain, or null. */
    private fun mappedSuper(name: String): String? =
        ctx.index.superChain(name).drop(1).firstNotNullOfOrNull { classKeyByName[it] }

    private fun chainKey(c: ChainMapping) = c.key.removePrefix("@")
    private fun variantOf(v: Int?) = v ?: -1

    // ==== JSON ============================================================================

    private fun json(now: String, inputs: Map<String, String?>): Map<String, Any?> = linkedMapOf(
        "schema" to SCHEMA,
        "generatedAt" to now,
        "inputs" to inputs,
        "processors" to results.map { r ->
            linkedMapOf(
                "id" to r.processor.id,
                "status" to when (r) {
                    is ProcessorResult.Done -> "ok"
                    is ProcessorResult.Failed -> "failed"
                    is ProcessorResult.Skipped -> "skipped"
                },
                "reason" to when (r) {
                    is ProcessorResult.Done -> null
                    is ProcessorResult.Failed -> r.reason
                    is ProcessorResult.Skipped -> "missing ${r.missing.sorted()}"
                },
            )
        },
        "classes" to ctx.classes.values.associate { c ->
            c.key to linkedMapOf(
                "name" to c.name,
                "family" to c.family,
                "present" to c.present,
                "super" to mappedSuper(c.name),
                "evidence" to c.evidence,
                "unknownSupers" to fingerprints[c.key]?.unknownSupers.orEmpty(),
                "variants" to fingerprints[c.key]?.let { ff ->
                    ff.fingerprints.map { fp ->
                        linkedMapOf(
                            "variant" to fp.variant,
                            "fields" to ff.declared.getValue(fp.variant).map(::keyJson),
                            "present" to fp.present.map(::keyJson),
                            "absent" to fp.absent.map(::keyJson),
                        )
                    }
                }.orEmpty(),
            )
        },
        "methods" to ctx.methods.values.associate { m ->
            m.key to linkedMapOf(
                "ownerKey" to m.ownerKey,
                "owner" to m.owner,
                "name" to m.name,
                "desc" to m.desc,
                "static" to m.isStatic,
                "evidence" to m.evidence,
            )
        },
        "detectionChecks" to checks.map { c ->
            linkedMapOf(
                "class" to c.family,
                "source" to c.source,
                "expected" to c.expected,
                "status" to c.result.status.name.lowercase(),
                "variant" to c.result.variant,
                "ok" to c.ok,
            )
        },
        "fields" to ctx.fieldMappings.values.associate { f -> f.key to fieldJson(f, withEvidence = true) },
        "chains" to ctx.chains.values.associate { c ->
            chainKey(c) to linkedMapOf(
                "description" to c.description,
                "resultClassKey" to c.resultClassKey,
                "resultDesc" to ctx.field(c.steps.last()).desc,
                "steps" to c.steps.map { k -> linkedMapOf<String, Any?>("field" to k) + fieldJson(ctx.field(k), withEvidence = false) },
            )
        },
        "derived" to ctx.derived.values.associate { d ->
            d.key to linkedMapOf(
                "ownerKey" to d.ownerKey,
                "owner" to ctx.className(d.ownerKey),
                "type" to d.type.toString(),
                "source" to d.sourceKey,
                "xor" to d.xorKey,
                "evidence" to d.evidence,
                "program" to CodecTestWriter.programJson(d.program),
            )
        },
    )

    private fun keyJson(k: FieldKey) = linkedMapOf("name" to k.name, "desc" to k.desc, "static" to k.isStatic)

    private fun fieldJson(f: FieldMapping, withEvidence: Boolean): Map<String, Any?> {
        val owner = ctx.classMapping(f.ownerKey)
        val m = linkedMapOf<String, Any?>(
            "ownerKey" to f.ownerKey,
            "owner" to owner.name,
            "family" to owner.family,
            "desc" to f.desc,
            "static" to f.isStatic,
        )
        if (withEvidence) m["evidence"] = f.evidence
        m["paths"] = f.paths.map { (v, p) -> pathJson(variantOf(v), p) }
        return m
    }

    private fun pathJson(variant: Int, p: FieldPath): Map<String, Any?> = linkedMapOf(
        "variant" to variant,
        "kind" to when (p) {
            is FieldPath.Direct -> "direct"
            is FieldPath.Virtual -> "holder"
        },
        "ops" to p.ops().map(::opJson),
        "holder" to (p as? FieldPath.Virtual)?.let { h ->
            linkedMapOf(
                "owner" to h.owner,
                "field" to h.holderField,
                "fieldDesc" to h.holderFieldDesc,
                "fieldStatic" to h.holderFieldStatic,
                "interface" to h.holderInterface,
                "impl" to h.implClass,
                "implField" to h.implField,
                "implFieldDesc" to h.implFieldDesc,
                "slotKey" to h.slotKey,
                "getter" to linkedMapOf("name" to h.getterName, "desc" to h.getterDesc, "keyA" to h.keyA, "keyB" to h.keyB),
                "setter" to h.setterName?.let { linkedMapOf("name" to it, "desc" to h.setterDesc) },
                "codec" to h.codec?.let { c ->
                    linkedMapOf(
                        "field" to c.field, "fieldDesc" to c.fieldDesc,
                        "decodeOwner" to c.decodeOwner, "decodeName" to c.decodeName, "decodeDesc" to c.decodeDesc,
                        "impls" to c.impls,
                    )
                },
            )
        },
    )

    private fun opJson(op: AccessOp): Map<String, Any?> = when (op) {
        is AccessOp.GetStatic -> linkedMapOf("op" to "getStatic", "owner" to op.owner, "name" to op.name, "desc" to op.desc)
        is AccessOp.GetField -> linkedMapOf("op" to "getField", "owner" to op.owner, "name" to op.name, "desc" to op.desc)
        is AccessOp.GetEncodedField -> linkedMapOf(
            "op" to "getEncodedField", "owner" to op.owner, "name" to op.name, "desc" to op.desc,
            "codecField" to op.codecField, "codecDesc" to op.codecDesc,
            "decodeOwner" to op.decodeOwner, "decodeName" to op.decodeName, "decodeDesc" to op.decodeDesc,
            "key" to op.key,
            "decoders" to op.decoders.map { (impl, prog) ->
                linkedMapOf<String, Any?>("impl" to impl) + CodecTestWriter.programJson(prog)
            },
        )
    }

    companion object {
        const val SCHEMA = 3
    }
}
