"""Builds the same canonical dump as check_mappings.cpp from mappings.json."""
import json
import sys

d = json.load(open(sys.argv[1], encoding="utf-8"))
out = []
b = lambda v: "1" if v else "0"

def dump_field(prefix, key, f):
    for p in f["paths"]:
        s = f"{prefix} {key} owner={f['owner']} desc={f['desc']} static={b(f['static'])} variant={p['variant']} kind={p['kind']}"
        for o in p["ops"]:
            s += f" | {o['op']} {o['owner']}.{o['name']}:{o['desc']}"
            if o["op"] == "getEncodedField":
                s += f" codec={o['codecField']}:{o['codecDesc']} key={o['key']}"
                for dec in o["decoders"]:
                    s += f" decoder={dec['impl']}:{dec['type']}:{len(dec['insns'])}"
        h = p["holder"]
        if h:
            g = h["getter"]
            s += f" | holder impl={h['impl']} slot={h['slotKey']} getter={g['name']}{g['desc']}({g['keyA']},{g['keyB']})"
        out.append(s)

for k, c in d["classes"].items():
    out.append(f"class {k} name={c['name']} family={b(c['family'])} present={b(c['present'])}")
    for v in c["variants"]:
        for tag in ("fields", "present", "absent"):
            out.append(f"variant {k} {v['variant']} {tag}" + "".join(
                f" {'static ' if x['static'] else ''}{x['name']}:{x['desc']}" for x in v[tag]))
for k, m in d["methods"].items():
    out.append(f"method {k} owner={m['owner']} {m['name']}{m['desc']} static={b(m['static'])}")
for k, f in d["fields"].items():
    dump_field("field", k, f)
for k, c in d["chains"].items():
    out.append(f"chain {k} result={c['resultClassKey'] or '-'} resultDesc={c['resultDesc']} steps={len(c['steps'])}")
    for s in c["steps"]:
        dump_field("step", s["field"], s)
for k, x in d.get("derived", {}).items():
    out.append(f"derived {k} owner={x['owner']} type={x['type']} source={x['source']} xor={x['xor'] or '-'} insns={len(x['program']['insns'])}")
print("\n".join(out))
