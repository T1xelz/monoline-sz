// Compile-checks mappings.hpp, runs detectVariant on generated cases and prints a
// canonical dump. check_mappings.py builds the same dump from mappings.json.
#include "mappings.hpp"
#include "detect_cases.hpp"
#include "codec_cases.hpp"
#include <cstdio>
#include <vector>

using namespace sz::mappings;

static_assert(chains::localPlayer.stepCount == 2, "localPlayer chain has two steps");
static_assert(chains::localPlayer.steps[0]->isStatic, "chain starts at a static field");
static_assert(pathFor(fields::Minecraft_player, 0) != nullptr, "variant 0 path exists");
static_assert(pathFor(fields::Minecraft_player, -1) == nullptr, "family field has no plain path");

static const char* opName(OpKind k) {
    switch (k) {
        case OpKind::GetStatic: return "getStatic";
        case OpKind::GetField: return "getField";
        case OpKind::GetEncodedField: return "getEncodedField";
    }
    return "?";
}

static void dumpField(const char* prefix, const FieldInfo& f) {
    for (int i = 0; i < f.pathCount; ++i) {
        const FieldPath& p = f.paths[i];
        std::printf("%s %s owner=%s desc=%s static=%d variant=%d kind=%s",
            prefix, f.key, f.owner->name, f.desc, f.isStatic ? 1 : 0, p.variant,
            p.kind == PathKind::Holder ? "holder" : "direct");
        for (int j = 0; j < p.opCount; ++j) {
            const Op& o = p.ops[j];
            std::printf(" | %s %s.%s:%s", opName(o.kind), o.owner, o.name, o.desc);
            if (o.kind == OpKind::GetEncodedField) {
                std::printf(" codec=%s:%s key=%d", o.codecField, o.codecDesc, o.key);
                for (int d = 0; d < o.decoderCount; ++d)
                    std::printf(" decoder=%s:%c:%d", o.decoders[d].impl, o.decoders[d].type, o.decoders[d].count);
            }
        }
        if (p.holder)
            std::printf(" | holder impl=%s slot=%d getter=%s%s(%d,%d)", p.holder->impl, p.holder->slotKey,
                p.holder->getterName, p.holder->getterDesc, p.holder->keyA, p.holder->keyB);
        std::printf("\n");
    }
}

static void dumpRefs(const char* key, int variant, const char* tag, const FieldRef* refs, int n) {
    std::printf("variant %s %d %s", key, variant, tag);
    for (int j = 0; j < n; ++j) std::printf(" %s%s:%s", refs[j].isStatic ? "static " : "", refs[j].name, refs[j].desc);
    std::printf("\n");
}

// Every generated case must give the Kotlin algorithm's answer and never a wrong variant.
static int runDetectionCases() {
    int failed = 0, n = 0;
    for (const auto& k : cases::all) {
        std::vector<cases::F> declared(k.fields, k.fields + k.count);
        const DetectResult r = detectVariant(*k.cls, declared);
        ++n;
        const bool wrongVariant = r.variant != -1 && r.variant != k.truth;
        if (r.status != k.expectStatus || r.variant != k.expectVariant || wrongVariant) {
            ++failed;
            std::fprintf(stderr, "detect mismatch: %s truth=%d got=%d/%d expected=%d/%d\n", k.cls->key, k.truth,
                static_cast<int>(r.status), r.variant, static_cast<int>(k.expectStatus), k.expectVariant);
        }
    }
    std::fprintf(stderr, "detection cases: %d run, %d failed\n", n, failed);
    return failed;
}

// runCodec must reproduce the JVM results recorded by the remapper.
static int runCodecCases() {
    int failed = 0, n = 0;
    for (const auto& c : codec_cases::all) {
        for (int i = 0; i < c.count; ++i) {
            const auto& v = c.vectors[i];
            std::uint64_t out = 0;
            const bool ok = runCodec(c.decoder, v.value, v.key, out);
            ++n;
            if (!ok || out != v.expected) {
                ++failed;
                std::fprintf(stderr, "codec mismatch: %s value=%llx key=%d got=%llx expected=%llx\n", c.name,
                    static_cast<unsigned long long>(v.value), v.key, static_cast<unsigned long long>(out),
                    static_cast<unsigned long long>(v.expected));
            }
        }
    }
    std::fprintf(stderr, "codec vectors: %d run, %d failed\n", n, failed);
    return failed;
}

int main() {
    if (runDetectionCases() != 0) return 1;
    if (runCodecCases() != 0) return 1;
    for (const ClassInfo* c : classes::all) {
        std::printf("class %s name=%s family=%d present=%d\n", c->key, c->name, c->family ? 1 : 0, c->present ? 1 : 0);
        for (int i = 0; i < c->variantCount; ++i) {
            const VariantInfo& v = c->variants[i];
            dumpRefs(c->key, v.variant, "fields", v.fields, v.fieldCount);
            dumpRefs(c->key, v.variant, "present", v.present, v.presentCount);
            dumpRefs(c->key, v.variant, "absent", v.absent, v.absentCount);
        }
    }
    for (const MethodInfo* m : methods::all)
        std::printf("method %s owner=%s %s%s static=%d\n", m->key, m->owner->name, m->name, m->desc, m->isStatic ? 1 : 0);
    for (const FieldInfo* f : fields::all) dumpField("field", *f);
    for (const ChainInfo* c : chains::all) {
        std::printf("chain %s result=%s resultDesc=%s steps=%d\n", c->key, c->result ? c->result->key : "-", c->resultDesc, c->stepCount);
        for (int i = 0; i < c->stepCount; ++i) dumpField("step", *c->steps[i]);
    }
    for (const DerivedInfo* d : derived::all)
        std::printf("derived %s owner=%s type=%c source=%s xor=%s insns=%d\n", d->key, d->owner->name, d->type,
            d->source->key, d->xorWith ? d->xorWith->key : "-", d->program->count);
    return 0;
}
