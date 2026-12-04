// Measures the protected HotSpot layout in the current process: the
// entry points, shared helpers and the order of the steps.

#include "layout_discovery.hpp"

[[noreturn]] void sz_jvm_layout_fail(const std::string& message) {
    throw std::runtime_error("jvm layout: " + message);
}

bool sz_jvm_is_field_descriptor(std::string_view s) {
    std::size_t i = 0;
    while (i < s.size() && s[i] == '[' && i < 255) {
        ++i;
    }
    if (i >= s.size()) {
        return false;
    }
    const auto rest = s.substr(i);
    if (rest.size() == 1) {
        return std::string_view("BCDFIJSZ").find(rest[0]) != std::string_view::npos;
    }
    if (rest.size() < 3 || rest.front() != 'L' || rest.back() != ';') {
        return false;
    }
    const auto body = rest.substr(1, rest.size() - 2);
    return body.find_first_of(std::string_view(".;[\0", 4)) == std::string_view::npos;
}

bool sz_jvm_is_identifier(std::string_view s) {
    return !s.empty() && s.find_first_of(std::string_view(".;[/<>\0", 7)) == std::string_view::npos;
}

bool sz_jvm_is_method_name(std::string_view s) {
    return s == "<init>" || s == "<clinit>" || sz_jvm_is_identifier(s);
}

bool sz_jvm_is_executable(std::uintptr_t address) {
    if (address < 0x10000 || address >= (1ULL << 47)) {
        return false;
    }
    MEMORY_BASIC_INFORMATION info{};
    if (!VirtualQuery(reinterpret_cast<const void*>(address), &info, sizeof(info))) {
        return false;
    }
    return info.State == MEM_COMMIT && !(info.Protect & (PAGE_GUARD | PAGE_NOACCESS))
           && (info.Protect
               & (PAGE_EXECUTE | PAGE_EXECUTE_READ | PAGE_EXECUTE_READWRITE
                  | PAGE_EXECUTE_WRITECOPY));
}

bool sz_jvm_is_utf8_text(std::span<const std::uint8_t> bytes) {
    for (std::size_t i = 0; i < bytes.size();) {
        const auto c = bytes[i];
        std::size_t extra = 0;
        if (c < 0x20) {
            return false;
        }
        if (c < 0x80) {
            extra = 0;
        } else if ((c & 0xe0) == 0xc0) {
            extra = 1;
        } else if ((c & 0xf0) == 0xe0) {
            extra = 2;
        } else if ((c & 0xf8) == 0xf0) {
            extra = 3;
        } else {
            return false;
        }
        for (std::size_t k = 1; k <= extra; ++k) {
            if (i + k >= bytes.size() || (bytes[i + k] & 0xc0) != 0x80) {
                return false;
            }
        }
        i += extra + 1;
    }
    return true;
}

sz_jvm_LayoutDiscovery::sz_jvm_LayoutDiscovery() {
    jvm_ = reinterpret_cast<std::uintptr_t>(GetModuleHandleW(L"jvm.dll"));
    if (!jvm_) {
        sz_jvm_layout_fail("jvm.dll is not loaded in this process");
    }
    const auto* dos = reinterpret_cast<const IMAGE_DOS_HEADER*>(jvm_);
    const auto* nt = reinterpret_cast<const IMAGE_NT_HEADERS64*>(jvm_ + dos->e_lfanew);
    if (dos->e_magic != IMAGE_DOS_SIGNATURE || nt->Signature != IMAGE_NT_SIGNATURE) {
        sz_jvm_layout_fail("jvm.dll has an invalid PE header");
    }
    image_end_ = jvm_ + nt->OptionalHeader.SizeOfImage;
    const auto* section = IMAGE_FIRST_SECTION(nt);
    for (unsigned i = 0; i < nt->FileHeader.NumberOfSections; ++i, ++section) {
        if (std::memcmp(section->Name, ".rdata", 6) == 0) {
            vtable_lo_ = jvm_ + section->VirtualAddress;
            vtable_hi_ = vtable_lo_ + section->Misc.VirtualSize;
        }
    }
    if (!vtable_lo_) {
        sz_jvm_layout_fail("jvm.dll has no .rdata section");
    }
}

sz_jvm_Layout sz_jvm_LayoutDiscovery::run() {
    sz_jvm_Layout layout{};
    scan_klasses();
    std::tie(layout.klass_mirror, layout.mirror_klass) = derive_mirror();
    keep_klasses_with_mirror(layout);
    std::tie(layout.narrow_shift, class_klass_) = derive_narrow_shift(layout);
    layout.klass_super = derive_super();
    derive_loader_lists(layout);
    layout.klass_array_element = derive_array_element(layout);

    const auto [cp_slot, pool, holder, cp] = find_constant_pool(class_klass_);
    layout.slot_constant_pool = cp_slot;
    layout.cp_holder = holder;
    layout.cp_tags = cp.tags;
    layout.cp_symbols = cp.symbols;
    layout.symbol_header = cp.header;
    layout.cp_utf8_tag = cp.utf8_tag;
    cp_ = cp;
    cp_slot_ = cp_slot;

    const auto [field_slot, array] =
            find_field_array(class_klass_, pool, slot_order(cp_slot), true);
    layout.slot_field_array = field_slot;
    field_slot_ = field_slot;
    const auto [record, class_fields] = derive_field_record(array, pool);
    record_ = record;
    layout.field_stride = record.stride;
    layout.field_name = record.name;
    layout.field_signature = record.signature;
    layout.field_flags = record.flags;
    layout.field_offset = record.offset;
    layout.field_initval = record.initval;
    layout.klass_field_count = confirm_field_count(class_fields.size());

    const auto offset_of = [&](const std::vector<sz_jvm_FieldEntry>& entries,
                               std::string_view name) {
        const auto found = std::find_if(entries.begin(), entries.end(),
                                        [&](const auto& e) { return e.name == name; });
        if (found == entries.end()) {
            sz_jvm_layout_fail("field " + std::string(name) + " not found");
        }
        return found->offset;
    };
    layout.mirror_name = offset_of(class_fields, "name");
    layout.mirror_class_loader = offset_of(class_fields, "classLoader");

    const auto string_klass = derive_string_klass(layout);
    const auto string_fields = fields_of(string_klass);
    if (!string_fields) {
        sz_jvm_layout_fail("java.lang.String fields could not be read");
    }
    layout.string_value = offset_of(*string_fields, "value");
    layout.string_coder = offset_of(*string_fields, "coder");

    const auto loader_fields = class_loader_fields(layout);
    layout.class_loader_scl = offset_of(loader_fields, "scl");
    layout.class_loader_data = derive_loader_data_field(layout);

    derive_methods(layout, pool);
    return layout;
}

bool sz_jvm_LayoutDiscovery::in_class_space(std::uintptr_t v) const {
    return v >= class_space_ && v < class_space_ + sz_jvm_class_space_size;
}

std::vector<std::uint32_t> sz_jvm_LayoutDiscovery::slot_order(std::optional<std::uint32_t> skip) {
    std::vector<std::uint32_t> order(sz_jvm_slot_hints.begin(), sz_jvm_slot_hints.end());
    for (std::uint32_t s = 0; s < sz_jvm_max_vtable_slots; ++s) {
        if (std::find(sz_jvm_slot_hints.begin(), sz_jvm_slot_hints.end(), s)
            == sz_jvm_slot_hints.end()) {
            order.push_back(s);
        }
    }
    if (skip) {
        order.erase(std::remove(order.begin(), order.end(), *skip), order.end());
    }
    return order;
}

std::vector<std::uint32_t> sz_jvm_LayoutDiscovery::method_slot_order() {
    std::vector<std::uint32_t> order{sz_jvm_method_slot_hint};
    for (std::uint32_t s = 0; s < sz_jvm_max_vtable_slots; ++s) {
        if (s != sz_jvm_method_slot_hint) {
            order.push_back(s);
        }
    }
    return order;
}

std::uintptr_t sz_jvm_LayoutDiscovery::q(std::uintptr_t k, std::size_t o) const {
    return sz_jvm_layout_load<std::uintptr_t>(k + o);
}

std::int32_t sz_jvm_LayoutDiscovery::layout_helper(std::uintptr_t k) const {
    return sz_jvm_layout_load<std::int32_t>(k + 8);
}

sz_jvm_Layout sz_jvm_discover_layout() {
    return sz_jvm_LayoutDiscovery{}.run();
}

const sz_jvm_Layout& sz_jvm_process_layout() {
    static std::once_flag once;
    static sz_jvm_Layout layout;
    std::call_once(once, [] { layout = sz_jvm_discover_layout(); });
    return layout;
}

std::string sz_jvm_layout_to_string(const sz_jvm_Layout& layout) {
    std::ostringstream out;
    const auto hex = [&](const char* name, std::uint32_t value) {
        out << name << "=0x" << std::hex << value << std::dec << '\n';
    };
    const auto dec = [&](const char* name, std::uint32_t value) {
        out << name << '=' << value << '\n';
    };
    hex("class_loader_data", layout.class_loader_data);
    hex("class_loader_scl", layout.class_loader_scl);
    hex("cp_holder", layout.cp_holder);
    hex("cp_symbols", layout.cp_symbols);
    hex("cp_tags", layout.cp_tags);
    dec("cp_utf8_tag", layout.cp_utf8_tag);
    dec("field_flags", layout.field_flags);
    dec("field_initval", layout.field_initval);
    dec("field_name", layout.field_name);
    dec("field_offset", layout.field_offset);
    dec("field_signature", layout.field_signature);
    dec("field_stride", layout.field_stride);
    hex("klass_array_element", layout.klass_array_element);
    hex("klass_field_count", layout.klass_field_count);
    hex("klass_loader_data", layout.klass_loader_data);
    hex("klass_mirror", layout.klass_mirror);
    hex("klass_next", layout.klass_next);
    hex("klass_super", layout.klass_super);
    hex("loader_data_classes", layout.loader_data_classes);
    hex("mirror_class_loader", layout.mirror_class_loader);
    hex("mirror_klass", layout.mirror_klass);
    hex("mirror_name", layout.mirror_name);
    dec("narrow_shift", layout.narrow_shift);
    dec("slot_constant_pool", layout.slot_constant_pool);
    dec("slot_field_array", layout.slot_field_array);
    hex("string_coder", layout.string_coder);
    hex("string_value", layout.string_value);
    dec("symbol_header", layout.symbol_header);
    // Method members; the Python twin does not measure these yet.
    hex("const_method_constants", layout.const_method_constants);
    hex("const_method_size_of_parameters", layout.const_method_size_of_parameters);
    hex("klass_method_count", layout.klass_method_count);
    hex("method_code", layout.method_code);
    hex("method_const_method", layout.method_const_method);
    hex("method_flags", layout.method_flags);
    hex("method_from_compiled_entry", layout.method_from_compiled_entry);
    hex("method_from_interpreted_entry", layout.method_from_interpreted_entry);
    hex("method_i2i_entry", layout.method_i2i_entry);
    hex("method_name_decoder", layout.method_name_decoder);
    hex("method_native_function", layout.method_native_function);
    hex("method_signature_decoder", layout.method_signature_decoder);
    dec("slot_method_array", layout.slot_method_array);
    dec("slot_method_print", layout.slot_method_print);
    return out.str();
}
