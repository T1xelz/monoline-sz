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
 * Writes `mappings.json` and `mappings.hpp` from a finished [MappingContext].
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
        Files.writeString(outDir.resolve("mappings.hpp"), hpp(now))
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

    // ==== C++ header ======================================================================

    private fun hpp(now: String): String = buildString {
        appendLine("#pragma once")
        appendLine("// Generated by remapper at $now. Do not edit. Schema $SCHEMA, same data as mappings.json.")
        appendLine("// Names are JVM internal names and descriptors (JNI FindClass / GetFieldID / GetMethodID).")
        appendLine("#include <cstdint>")
        appendLine("#include <string_view>")
        appendLine()
        appendLine("namespace sz::mappings {")
        appendLine(TYPES)
        appendLine()

        // Variant field sets and rules, then classes (they point at them).
        appendLine("namespace variants {")
        fingerprints.forEach { (key, ff) ->
            val cid = id(key)
            ff.fingerprints.forEach { fp ->
                val v = fp.variant
                refArray("${cid}_v${v}_fields", ff.declared.getValue(v))
                refArray("${cid}_v${v}_present", fp.present)
                refArray("${cid}_v${v}_absent", fp.absent)
            }
            val items = ff.fingerprints.joinToString(", ") { fp ->
                val v = fp.variant
                "{$v, ${ref("${cid}_v${v}_fields", ff.declared.getValue(v))}, ${ref("${cid}_v${v}_present", fp.present)}, " +
                    ref("${cid}_v${v}_absent", fp.absent) + "}"
            }
            appendLine("    inline constexpr VariantInfo $cid[] = {$items};")
        }
        appendLine("} // namespace variants")
        appendLine()
        appendLine("namespace classes {")
        ctx.classes.values.forEach { c ->
            val fp = fingerprints[c.key]
            val fpRef = if (fp == null) "nullptr, 0" else "variants::${id(c.key)}, ${fp.fingerprints.size}"
            appendLine("    inline constexpr ClassInfo ${id(c.key)}{${q(c.key)}, ${q(c.name)}, ${c.family}, ${c.present}, $fpRef};")
        }
        if (ctx.classes.isNotEmpty()) {
            appendLine("    inline constexpr const ClassInfo* all[] = {${ctx.classes.values.joinToString(", ") { "&${id(it.key)}" }}};")
        }
        appendLine("} // namespace classes")
        appendLine()

        appendLine("namespace methods {")
        ctx.methods.values.forEach { m ->
            appendLine("    inline constexpr MethodInfo ${id(m.key)}{${q(m.key)}, &classes::${id(m.ownerKey)}, ${q(m.name)}, ${q(m.desc)}, ${m.isStatic}};")
        }
        if (ctx.methods.isNotEmpty()) {
            appendLine("    inline constexpr const MethodInfo* all[] = {${ctx.methods.values.joinToString(", ") { "&${id(it.key)}" }}};")
        }
        appendLine("} // namespace methods")
        appendLine()

        // Per field: ops and holder data per variant, then the path table, then FieldInfo.
        appendLine("namespace fields {")
        ctx.fieldMappings.values.forEach { f ->
            val fid = id(f.key)
            f.paths.forEach { (v, p) ->
                val tag = "${fid}_${variantTag(v)}"
                p.ops().forEachIndexed { i, op -> if (op is AccessOp.GetEncodedField) decodersHpp("${tag}_op$i", op) }
                appendLine("    inline constexpr Op ${tag}_ops[] = {${p.ops().mapIndexed { i, op -> opHpp(op, "${tag}_op$i") }.joinToString(", ")}};")
                if (p is FieldPath.Virtual) appendLine("    inline constexpr HolderInfo ${tag}_holder${holderHpp(p)};")
            }
            appendLine("    inline constexpr FieldPath ${fid}_paths[] = {")
            f.paths.forEach { (v, p) ->
                val tag = "${fid}_${variantTag(v)}"
                val kind = if (p is FieldPath.Virtual) "PathKind::Holder" else "PathKind::Direct"
                val holder = if (p is FieldPath.Virtual) "&${tag}_holder" else "nullptr"
                appendLine("        {${variantOf(v)}, $kind, ${tag}_ops, ${p.ops().size}, $holder},")
            }
            appendLine("    };")
            appendLine(
                "    inline constexpr FieldInfo $fid{${q(f.key)}, &classes::${id(f.ownerKey)}, ${q(f.desc)}, ${f.isStatic}, " +
                    "${fid}_paths, ${f.paths.size}};",
            )
        }
        if (ctx.fieldMappings.isNotEmpty()) {
            appendLine("    inline constexpr const FieldInfo* all[] = {${ctx.fieldMappings.values.joinToString(", ") { "&${id(it.key)}" }}};")
        }
        appendLine("} // namespace fields")
        appendLine()

        appendLine("namespace chains {")
        ctx.chains.values.forEach { c ->
            val cid = id(chainKey(c))
            val result = c.resultClassKey?.let { "&classes::${id(it)}" } ?: "nullptr"
            appendLine("    inline constexpr const FieldInfo* ${cid}_steps[] = {${c.steps.joinToString(", ") { "&fields::${id(it)}" }}};")
            appendLine(
                "    inline constexpr ChainInfo $cid{${q(chainKey(c))}, ${q(c.description)}, $result, " +
                    "${q(ctx.field(c.steps.last()).desc)}, ${cid}_steps, ${c.steps.size}};",
            )
        }
        if (ctx.chains.isNotEmpty()) {
            appendLine("    inline constexpr const ChainInfo* all[] = {${ctx.chains.values.joinToString(", ") { "&${id(chainKey(it))}" }}};")
        }
        appendLine("} // namespace chains")
        appendLine()

        appendLine("namespace derived {")
        ctx.derived.values.forEach { d ->
            val did = id(d.key)
            val p = d.program
            appendLine("    inline constexpr CodecInsn ${did}_insns[] = {${p.insns.joinToString(", ") { "{CodecOp::${opId(it.op.name)}, ${long(it.operand)}}" }}};")
            appendLine("    inline constexpr Decoder ${did}_program{nullptr, '${p.type}', ${did}_insns, ${p.insns.size}, ${CodecTestWriter.maxStack(p)}};")
            val xor = d.xorKey?.let { "&fields::${id(it)}" } ?: "nullptr"
            appendLine(
                "    inline constexpr DerivedInfo $did{${q(d.key)}, &classes::${id(d.ownerKey)}, '${d.type}', " +
                    "&fields::${id(d.sourceKey)}, $xor, &${did}_program};",
            )
        }
        if (ctx.derived.isNotEmpty()) {
            appendLine("    inline constexpr const DerivedInfo* all[] = {${ctx.derived.values.joinToString(", ") { "&${id(it.key)}" }}};")
        }
        appendLine("} // namespace derived")
        appendLine("} // namespace sz::mappings")
    }

    private fun StringBuilder.refArray(name: String, keys: List<FieldKey>) {
        if (keys.isEmpty()) return
        appendLine("    inline constexpr FieldRef $name[] = {${keys.joinToString(", ") { "{${q(it.name)}, ${q(it.desc)}, ${it.isStatic}}" }}};")
    }

    private fun ref(name: String, keys: List<FieldKey>) = if (keys.isEmpty()) "nullptr, 0" else "$name, ${keys.size}"

    /** Kotlin enum name to C++ enumerator: VALUE -> Value, ICONST -> IConst, LUSHR -> LUshr, I2L -> I2L. */
    private fun opId(name: String) = when (name) {
        "VALUE", "KEY" -> name.lowercase().replaceFirstChar { it.uppercase() }
        "I2L", "L2I", "I2B", "I2C", "I2S" -> name
        else -> name[0] + name.substring(1).lowercase().replaceFirstChar { it.uppercase() }
    }

    private fun variantTag(v: Int?) = if (v == null) "plain" else "v$v"

    private fun opHpp(op: AccessOp, tag: String): String = when (op) {
        is AccessOp.GetStatic -> "{OpKind::GetStatic, ${q(op.owner)}, ${q(op.name)}, ${q(op.desc)}, nullptr, nullptr, 0, nullptr, 0}"
        is AccessOp.GetField -> "{OpKind::GetField, ${q(op.owner)}, ${q(op.name)}, ${q(op.desc)}, nullptr, nullptr, 0, nullptr, 0}"
        is AccessOp.GetEncodedField ->
            "{OpKind::GetEncodedField, ${q(op.owner)}, ${q(op.name)}, ${q(op.desc)}, ${q(op.codecField)}, ${q(op.codecDesc)}, " +
                "${int(op.key)}, ${tag}_decoders, ${op.decoders.size}}"
    }

    private fun StringBuilder.decodersHpp(tag: String, op: AccessOp.GetEncodedField) {
        op.decoders.entries.forEachIndexed { i, (_, prog) ->
            appendLine("    inline constexpr CodecInsn ${tag}_d${i}[] = {${prog.insns.joinToString(", ") { "{CodecOp::${opId(it.op.name)}, ${long(it.operand)}}" }}};")
        }
        val items = op.decoders.entries.mapIndexed { i, (impl, prog) ->
            "{${q(impl)}, \'${prog.type}\', ${tag}_d$i, ${prog.insns.size}, ${CodecTestWriter.maxStack(prog)}}"
        }
        appendLine("    inline constexpr Decoder ${tag}_decoders[] = {${items.joinToString(", ")}};")
    }

    private fun holderHpp(h: FieldPath.Virtual): String =
        "{${q(h.owner)}, ${q(h.holderField)}, ${q(h.holderFieldDesc)}, ${h.holderFieldStatic}, ${q(h.holderInterface)}, " +
            "${q(h.implClass)}, ${q(h.implField)}, ${q(h.implFieldDesc)}, ${h.slotKey != null}, ${int(h.slotKey ?: 0)}, " +
            "${q(h.getterName)}, ${q(h.getterDesc)}, ${int(h.keyA)}, ${int(h.keyB)}, ${q(h.setterName)}, ${q(h.setterDesc)}}"

    private fun long(v: Long) = if (v == Long.MIN_VALUE) "INT64_MIN" else "${v}LL"

    private fun int(v: Int) = if (v == Int.MIN_VALUE) "INT32_MIN" else v.toString()

    private fun id(key: String) = key.removePrefix("@").replace(Regex("[^A-Za-z0-9_]"), "_")

    private fun q(s: String?): String = if (s == null) "nullptr" else buildString {
        append('"')
        var hexBefore = false
        for (b in s.toByteArray(Charsets.UTF_8)) {
            val c = b.toInt() and 0xff
            when {
                c == '"'.code || c == '\\'.code -> { append('\\').append(c.toChar()); hexBefore = false }
                c in 0x20..0x7e -> {
                    // A hex escape would swallow a following hex digit; split the literal.
                    if (hexBefore && c.toChar().isLetterOrDigit()) append("\"\"")
                    append(c.toChar()); hexBefore = false
                }
                else -> { append("\\x%02x".format(c)); hexBefore = true }
            }
        }
        append('"')
    }

    companion object {
        const val SCHEMA = 3

        private val TYPES = """
            |// ---- types -------------------------------------------------------------------
            |struct FieldRef { const char* name; const char* desc; bool isStatic; };
            |// One variant of a family. fields = full declared field set (exact match).
            |// present/absent = fallback rule: all present exist and no absent exists.
            |struct VariantInfo {
            |    int variant;
            |    const FieldRef* fields; int fieldCount;
            |    const FieldRef* present; int presentCount;
            |    const FieldRef* absent; int absentCount;
            |};
            |struct ClassInfo {
            |    const char* key; const char* name; bool family; bool present;
            |    const VariantInfo* variants; int variantCount; // nullptr / 0 for ordinary classes
            |};
            |struct MethodInfo { const char* key; const ClassInfo* owner; const char* name; const char* desc; bool isStatic; };
            |
            |// Reading a value = applying ops in order. Each op reads from the object the
            |// previous op produced (GetStatic needs none). owner = declaring class of the field.
            |enum class OpKind : std::uint8_t {
            |    GetStatic,       // value = owner.name
            |    GetField,        // value = current.name
            |    GetEncodedField, // value = decode(current.name, key); decoder chosen by class of current.codecField
            |};
            |// ---- number codecs ------------------------------------------------------------
            |// A decode program is postfix code over 64-bit slots. Ints are sign-extended, floats and
            |// doubles travel as raw IEEE bits. JVM semantics: wrapping arithmetic, shifts masked.
            |enum class CodecOp : std::uint8_t {
            |    Value, Key, IConst, LConst,
            |    IAdd, ISub, IMul, IAnd, IOr, IXor, IShl, IShr, IUshr, INeg,
            |    LAdd, LSub, LMul, LAnd, LOr, LXor, LShl, LShr, LUshr, LNeg,
            |    I2L, L2I, I2B, I2C, I2S,
            |};
            |struct CodecInsn { CodecOp op; std::int64_t operand; };
            |// impl = class name of the codec object found in Op::codecField; type = I, J, F or D.
            |struct Decoder { const char* impl; char type; const CodecInsn* insns; int count; int maxStack; };
            |
            |// Runs a decoder. valueBits: stored value as bits (int/float in the low 32 bits).
            |// Returns result bits in the same form. Returns false on a malformed program.
            |inline bool runCodec(const Decoder& d, std::uint64_t valueBits, std::int32_t key, std::uint64_t& out) {
            |    constexpr int kMaxStack = 64;
            |    if (d.maxStack > kMaxStack) return false;
            |    std::uint64_t st[kMaxStack];
            |    int sp = 0;
            |    const bool narrow = d.type == 'I' || d.type == 'F';
            |    auto i32 = [](std::uint64_t v) { return static_cast<std::uint32_t>(v); };
            |    auto sx = [](std::uint32_t v) { return static_cast<std::uint64_t>(static_cast<std::int64_t>(static_cast<std::int32_t>(v))); };
            |    for (int n = 0; n < d.count; ++n) {
            |        const CodecInsn& in = d.insns[n];
            |        switch (in.op) {
            |            case CodecOp::Value: if (sp >= kMaxStack) return false; st[sp++] = narrow ? sx(i32(valueBits)) : valueBits; continue;
            |            case CodecOp::Key: if (sp >= kMaxStack) return false; st[sp++] = sx(static_cast<std::uint32_t>(key)); continue;
            |            case CodecOp::IConst: case CodecOp::LConst: if (sp >= kMaxStack) return false; st[sp++] = static_cast<std::uint64_t>(in.operand); continue;
            |            case CodecOp::INeg: if (sp < 1) return false; st[sp - 1] = sx(0u - i32(st[sp - 1])); continue;
            |            case CodecOp::LNeg: if (sp < 1) return false; st[sp - 1] = 0ull - st[sp - 1]; continue;
            |            case CodecOp::I2L: if (sp < 1) return false; continue;
            |            case CodecOp::L2I: if (sp < 1) return false; st[sp - 1] = sx(i32(st[sp - 1])); continue;
            |            case CodecOp::I2B: if (sp < 1) return false; st[sp - 1] = static_cast<std::uint64_t>(static_cast<std::int64_t>(static_cast<std::int8_t>(st[sp - 1] & 0xffu))); continue;
            |            case CodecOp::I2C: if (sp < 1) return false; st[sp - 1] = st[sp - 1] & 0xffffu; continue;
            |            case CodecOp::I2S: if (sp < 1) return false; st[sp - 1] = static_cast<std::uint64_t>(static_cast<std::int64_t>(static_cast<std::int16_t>(st[sp - 1] & 0xffffu))); continue;
            |            default: break;
            |        }
            |        if (sp < 2) return false;
            |        const std::uint64_t b = st[--sp], a = st[sp - 1];
            |        const std::uint32_t ia = i32(a), ib = i32(b);
            |        std::uint64_t r = 0;
            |        switch (in.op) {
            |            case CodecOp::IAdd: r = sx(ia + ib); break;
            |            case CodecOp::ISub: r = sx(ia - ib); break;
            |            case CodecOp::IMul: r = sx(ia * ib); break;
            |            case CodecOp::IAnd: r = sx(ia & ib); break;
            |            case CodecOp::IOr: r = sx(ia | ib); break;
            |            case CodecOp::IXor: r = sx(ia ^ ib); break;
            |            case CodecOp::IShl: r = sx(ia << (ib & 31u)); break;
            |            case CodecOp::IShr: r = sx(static_cast<std::uint32_t>(static_cast<std::int32_t>(ia) >> (ib & 31u))); break;
            |            case CodecOp::IUshr: r = sx(ia >> (ib & 31u)); break;
            |            case CodecOp::LAdd: r = a + b; break;
            |            case CodecOp::LSub: r = a - b; break;
            |            case CodecOp::LMul: r = a * b; break;
            |            case CodecOp::LAnd: r = a & b; break;
            |            case CodecOp::LOr: r = a | b; break;
            |            case CodecOp::LXor: r = a ^ b; break;
            |            case CodecOp::LShl: r = a << (ib & 63u); break;
            |            case CodecOp::LShr: r = static_cast<std::uint64_t>(static_cast<std::int64_t>(a) >> (ib & 63u)); break;
            |            case CodecOp::LUshr: r = a >> (ib & 63u); break;
            |            default: return false;
            |        }
            |        st[sp - 1] = r;
            |    }
            |    if (sp != 1) return false;
            |    out = narrow ? sx(i32(st[0])) : st[0];
            |    return true;
            |}
            |
            |struct Op {
            |    OpKind kind;
            |    const char* owner; const char* name; const char* desc;
            |    // GetEncodedField only: read codecField (codecDesc) of the same object, take the codec
            |    // object's class name, run the Decoder with that impl on the stored value and key.
            |    const char* codecField; const char* codecDesc;
            |    std::int32_t key;
            |    const Decoder* decoders; int decoderCount;
            |};
            |// Extra data for holder paths (ops already cover reading; this allows calling the getter instead).
            |struct HolderInfo {
            |    const char* owner; const char* field; const char* fieldDesc; bool fieldStatic;
            |    const char* interfaceName; const char* impl; const char* implField; const char* implFieldDesc;
            |    bool hasSlotKey; std::int32_t slotKey;
            |    const char* getterName; const char* getterDesc; std::int32_t keyA; std::int32_t keyB;
            |    const char* setterName; const char* setterDesc; // nullptr if none
            |};
            |enum class PathKind : std::uint8_t { Direct, Holder };
            |struct FieldPath { int variant; PathKind kind; const Op* ops; int opCount; const HolderInfo* holder; };
            |struct FieldInfo {
            |    const char* key; const ClassInfo* owner; const char* desc; bool isStatic;
            |    const FieldPath* paths; int pathCount; // one per variant, or one with variant -1
            |};
            |// Chain: steps[0] is static; each next step reads from the previous step's value.
            |// Every step picks its path by the variant of its own owner class.
            |struct ChainInfo {
            |    const char* key; const char* description; const ClassInfo* result; const char* resultDesc;
            |    const FieldInfo* const* steps; int stepCount;
            |};
            |// Derived value of one object: bits = bits(source) ^ bits(xorWith) (xorWith may be nullptr),
            |// value = runCodec(*program, bits, 0). Source and xorWith are read from the same object.
            |struct DerivedInfo {
            |    const char* key; const ClassInfo* owner; char type;
            |    const FieldInfo* source; const FieldInfo* xorWith; const Decoder* program;
            |};
            |
            |// ---- variant detection --------------------------------------------------------
            |// Exact: declared fields equal one known variant (the only fully trusted result).
            |// Rules: no exact match, one fallback rule matches (layout drifted; treat as suspect).
            |// Unknown / Ambiguous: no usable answer. Plain: not a family, variant -1.
            |enum class DetectStatus : std::uint8_t { Plain, Exact, Rules, Unknown, Ambiguous };
            |struct DetectResult { DetectStatus status; int variant; };
            |
            |// declared: the class's own fields, e.g. sz_jvm_Runtime::declared_fields_view(klass).
            |// Elements need .name, .descriptor (string-like) and .is_static().
            |template <class Fields>
            |DetectResult detectVariant(const ClassInfo& c, const Fields& declared) {
            |    if (!c.family) return {DetectStatus::Plain, -1};
            |    auto has = [&](const FieldRef& r) {
            |        for (const auto& f : declared)
            |            if (f.is_static() == r.isStatic && std::string_view(f.name) == r.name &&
            |                std::string_view(f.descriptor) == r.desc)
            |                return true;
            |        return false;
            |    };
            |    auto all = [&](const FieldRef* refs, int n) {
            |        for (int i = 0; i < n; ++i) if (!has(refs[i])) return false;
            |        return true;
            |    };
            |    auto none = [&](const FieldRef* refs, int n) {
            |        for (int i = 0; i < n; ++i) if (has(refs[i])) return false;
            |        return true;
            |    };
            |    int count = 0;
            |    for (const auto& f : declared) { (void)f; ++count; }
            |    int exact = -1, exactHits = 0, rule = -1, ruleHits = 0;
            |    for (int i = 0; i < c.variantCount; ++i) {
            |        const VariantInfo& v = c.variants[i];
            |        if (v.fieldCount == count && all(v.fields, v.fieldCount)) { exact = v.variant; ++exactHits; }
            |        if (all(v.present, v.presentCount) && none(v.absent, v.absentCount)) { rule = v.variant; ++ruleHits; }
            |    }
            |    if (exactHits == 1) return {DetectStatus::Exact, exact};
            |    if (ruleHits == 1) return {DetectStatus::Rules, rule};
            |    return {ruleHits == 0 ? DetectStatus::Unknown : DetectStatus::Ambiguous, -1};
            |}
            |
            |// Path of a field for the detected variant of its owner (-1 for ordinary classes).
            |constexpr const FieldPath* pathFor(const FieldInfo& f, int variant) {
            |    for (int i = 0; i < f.pathCount; ++i)
            |        if (f.paths[i].variant == variant) return &f.paths[i];
            |    return nullptr;
            |}
        """.trimMargin()
    }
}
