"""Generates detect_cases.hpp from mappings.json: every variant's declared fields,
plus each variant with one field removed or one foreign field added, and the result
the Kotlin algorithm expects (exact / rules / unknown, never another variant)."""
import json
import sys

d = json.load(open(sys.argv[1], encoding="utf-8"))
key = lambda f: (f["name"], f["desc"], f["static"])


def detect(variants, fields):
    own = set(fields)
    exact = [v["variant"] for v in variants if {key(f) for f in v["fields"]} == own]
    if len(exact) == 1:
        return "Exact", exact[0]
    hits = [v["variant"] for v in variants
            if all(key(f) in own for f in v["present"]) and not any(key(f) in own for f in v["absent"])]
    if len(hits) == 1:
        return "Rules", hits[0]
    return ("Unknown" if not hits else "Ambiguous"), -1


lines = ["#pragma once", "#include \"mappings.hpp\"", "namespace cases {", "using namespace sz::mappings;",
         "struct F { const char* name; const char* descriptor; bool s; bool is_static() const { return s; } };",
         "struct Case { const ClassInfo* cls; int expectVariant; DetectStatus expectStatus; const F* fields; int count; int truth; };"]
cases = []
n = 0
for ck, c in d["classes"].items():
    vs = c["variants"]
    if not vs:
        continue
    universe = sorted({key(f) for v in vs for f in v["fields"]})
    for v in vs:
        base = [key(f) for f in v["fields"]]
        sets = [base] + [base[:i] + base[i + 1:] for i in range(len(base))] + [base + [u] for u in universe if u not in base]
        for fields in sets:
            status, variant = detect(vs, fields)
            assert variant in (-1, v["variant"]), (ck, v["variant"], status, variant)
            name = f"c{n}"; n += 1
            if fields:
                items = ", ".join('{"%s", "%s", %s}' % (a, b, "true" if s else "false") for a, b, s in fields)
                lines.append(f"inline constexpr F {name}[] = {{{items}}};")
            cases.append(f"{{&classes::{ck.replace('.', '_')}, {variant}, DetectStatus::{status}, "
                         f"{name if fields else 'nullptr'}, {len(fields)}, {v['variant']}}}")
lines.append("inline constexpr Case all[] = {" + ", ".join(cases) + "};")
lines.append("} // namespace cases")
open(sys.argv[2], "w", encoding="utf-8").write("\n".join(lines) + "\n")
print(f"{n} detection cases")
