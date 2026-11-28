"""Generates codec_cases.hpp from codec_tests.json: decode programs plus JVM-checked
vectors, so check_mappings.cpp can verify sz::mappings::runCodec."""
import json
import sys

d = json.load(open(sys.argv[1], encoding="utf-8"))


def op_id(name):
    n = name.upper()
    if n in ("VALUE", "KEY"):
        return n.capitalize()
    if n in ("I2L", "L2I", "I2B", "I2C", "I2S"):
        return n
    return n[0] + n[1:].lower().capitalize()


def lit(v):
    return "INT64_MIN" if v == -2**63 else f"{v}LL"


lines = ["#pragma once", "#include \"mappings.hpp\"", "namespace codec_cases {", "using namespace sz::mappings;",
         "struct Vector { std::uint64_t value; std::int32_t key; std::uint64_t expected; };",
         "struct Case { const char* name; Decoder decoder; const Vector* vectors; int count; };"]
cases = []
for i, t in enumerate(d["tests"]):
    p = t["program"]
    insns = ", ".join(f"{{CodecOp::{op_id(x['op'])}, {lit(x.get('value', 0))}}}" for x in p["insns"])
    lines.append(f"inline constexpr CodecInsn p{i}[] = {{{insns}}};")
    vecs = ", ".join(f"{{{v % 2**64}ULL, {v2}, {r % 2**64}ULL}}" for v, v2, r in t["vectors"])
    lines.append(f"inline constexpr Vector v{i}[] = {{{vecs}}};")
    cases.append(f"{{\"{t['impl']}.{t['method']}\", {{\"{t['impl']}\", '{p['type']}', p{i}, {len(p['insns'])}, {p['maxStack']}}}, v{i}, {len(t['vectors'])}}}")
lines.append("inline constexpr Case all[] = {" + ", ".join(cases) + "};")
lines.append("} // namespace codec_cases")
open(sys.argv[2], "w", encoding="utf-8").write("\n".join(lines) + "\n")
print(f"{len(cases)} codec programs, {sum(len(t['vectors']) for t in d['tests'])} vectors")
