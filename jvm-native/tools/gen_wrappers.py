"""Generates sz_game.hpp, typed wrappers over sz_jvm_Mapped, from the remapper's mappings.json.

    python gen_wrappers.py <mappings.json> <out.hpp>

One struct per mapped class (sz::game::Minecraft, ...): a static or member accessor
per field, derived value and method. All data stays in mappings.hpp; this file only
names it.
"""

import json
import re
import sys

PRIMITIVES = {
    "Z": "bool", "B": "std::int8_t", "C": "char16_t", "S": "std::int16_t",
    "I": "std::int32_t", "J": "std::int64_t", "F": "float", "D": "double",
}
KEYWORDS = {"default", "delete", "new", "class", "this", "template", "operator", "union", "register"}


def ident(key):
    """C++ name of the part after the dot in 'Class.member'."""
    name = re.sub(r"\W", "_", key.split(".", 1)[1])
    return name + "_" if name in KEYWORDS else name


def split_method(desc):
    """'(ILjava/lang/String;)F' -> (['I', 'Ljava/lang/String;'], 'F')."""
    params = re.findall(r"\[*(?:L[^;]+;|[ZBCSIJFD])", desc[1:desc.index(")")])
    return params, desc[desc.index(")") + 1:]


class Generator:
    def __init__(self, mappings):
        self.m = mappings
        self.by_name = {c["name"]: key for key, c in mappings["classes"].items()}

    def cpp_type(self, desc):
        if desc == "V":
            return "void"
        if desc in PRIMITIVES:
            return PRIMITIVES[desc]
        if desc == "Ljava/lang/String;":
            return "std::optional<std::string>"
        if desc.startswith("L") and desc[1:-1] in self.by_name:
            return self.by_name[desc[1:-1]]
        return "sz_jvm_ObjectRef"

    def convert(self, desc, expr, mapped):
        """C++ expression turning sz_jvm_Value `expr` into cpp_type(desc)."""
        t = self.cpp_type(desc)
        if desc in PRIMITIVES:
            return f"std::get<{t}>({expr})"
        if t == "std::optional<std::string>":
            return f"sz_jvm_string_of({expr})"
        if t == "sz_jvm_ObjectRef":
            return f"sz_jvm_object_of({expr})"
        return f"{t}{{{mapped}, sz_jvm_object_of({expr})}}"

    def members(self, class_key):
        """(declaration inside the struct, definition after all structs) per member."""
        out = []

        def add(static, t, name, params, body):
            out.append((f"    {'static ' if static else ''}{t} {name}({params}){'' if static else ' const'};",
                        f"inline {t} {class_key}::{name}({params}){'' if static else ' const'} {{ {body} }}"))

        for key, f in self.m["fields"].items():
            if f["ownerKey"] != class_key:
                continue
            sym = key.replace(".", "_")
            t, name = self.cpp_type(f["desc"]), ident(key)
            if f["static"]:
                add(True, t, name, "const sz_jvm_Mapped& m",
                    f"return {self.convert(f['desc'], f'm.read(sz::mappings::fields::{sym})', '&m')};")
            else:
                add(False, t, name, "",
                    f"return {self.convert(f['desc'], f'mapped->read(sz::mappings::fields::{sym}, ref)', 'mapped')};")
            # Setter: primitives as themselves, mapped classes as their wrapper, other objects
            # (Strings too) as sz_jvm_ObjectRef. Encoded fields are encoded with the inverse codec.
            arg_t = "sz_jvm_ObjectRef" if t == "std::optional<std::string>" else t
            value = "sz_jvm_Value{v.ref}" if f["desc"][1:-1] in self.by_name else "sz_jvm_Value{v}"
            if f["static"]:
                add(True, "void", f"set_{name}", f"const sz_jvm_Mapped& m, {arg_t} v",
                    f"m.write(sz::mappings::fields::{sym}, {{}}, {value});")
            else:
                add(False, "void", f"set_{name}", f"{arg_t} v",
                    f"mapped->write(sz::mappings::fields::{sym}, ref, {value});")
        for key, d in self.m["derived"].items():
            if d["ownerKey"] != class_key:
                continue
            sym = key.replace(".", "_")
            add(False, self.cpp_type(d["type"]), ident(key), "",
                f"return {self.convert(d['type'], f'mapped->derived(sz::mappings::derived::{sym}, ref)', 'mapped')};")
        for key, meth in self.m["methods"].items():
            if meth["ownerKey"] != class_key:
                continue
            sym = key.replace(".", "_")
            params, ret = split_method(meth["desc"])
            # Arguments go in as sz_jvm_Value: primitives as themselves, references as objects.
            args = ", ".join(f"{PRIMITIVES.get(p, 'sz_jvm_ObjectRef')} a{i}" for i, p in enumerate(params))
            values = ", ".join(f"sz_jvm_Value{{a{i}}}" for i in range(len(params)))
            static = meth["static"]
            m = "m" if static else "mapped"
            acc = "m." if static else "mapped->"
            receiver = "{}" if static else "ref"
            call = (f"[&] {{ const sz_jvm_Value args[] = {{{values}}}; "
                    f"return {acc}call(sz::mappings::methods::{sym}, {receiver}, args); }}()"
                    if params else f"{acc}call(sz::mappings::methods::{sym}, {receiver})")
            t = self.cpp_type(ret)
            signature = ", ".join(x for x in ["const sz_jvm_Mapped& m" if static else "", args] if x)
            body = f"(void){call};" if ret == "V" else f"return {self.convert(ret, call, '&m' if static else m)};"
            add(static, t, ident(key), signature, body)
        return out

    def base_first(self):
        """Class keys ordered so every mapped superclass comes before its subclasses."""
        order = []

        def visit(key, seen=()):
            if key in order:
                return
            if key in seen:
                sys.exit(f"gen_wrappers: superclass cycle at {key}")
            parent = self.m["classes"][key].get("super")
            if parent:
                visit(parent, seen + (key,))
            order.append(key)

        for key in self.m["classes"]:
            visit(key)
        return order

    def render(self):
        lines = [
            "#pragma once",
            "// Generated by jvm-native/tools/gen_wrappers.py from the remapper's mappings.json. Do not edit.",
            f"// mappings generated at {self.m.get('generatedAt', '?')}, schema {self.m.get('schema')}.",
            "#include <cstdint>",
            "#include <optional>",
            "#include <string>",
            "",
            "#include <sz/jvm_mapped.hpp>",
            "",
            "namespace sz::game {",
        ]
        lines += [f"struct {key};" for key in self.m["classes"]]
        definitions = []
        for key in self.base_first():
            c = self.m["classes"][key]
            members = self.members(key)
            # A mapped superclass (schema 3 "super", missing in older output) is inherited,
            # so its accessors work on the subclass; each reads with its own family's variant.
            base = c.get("super") or "sz_jvm_MappedObject"
            lines += ["", f"// {c['name']}" + (" (family, variant picked at run time)" if c.get("family") else ""),
                      f"struct {key} : {base} {{",
                      f"    using {base}::{base};"]
            lines += [decl for decl, _ in members]
            lines.append("};")
            definitions += [defn for _, defn in members]
        lines += [""] + definitions
        lines += ["", "}  // namespace sz::game", ""]
        return "\n".join(lines)


def main():
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    with open(sys.argv[1], encoding="utf-8") as f:
        mappings = json.load(f)
    if mappings.get("schema") != 3:
        sys.exit(f"gen_wrappers: expected mappings schema 3, got {mappings.get('schema')}")
    with open(sys.argv[2], "w", encoding="utf-8", newline="\n") as f:
        f.write(Generator(mappings).render())


if __name__ == "__main__":
    main()
