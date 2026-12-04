// sz_jvm_Runtime: constant pools, names, fields, methods and plain values.

#include <Windows.h>

#include <algorithm>
#include <cstring>
#include <functional>
#include <initializer_list>
#include <limits>
#include <mutex>
#include <span>
#include <stdexcept>
#include <type_traits>
#include <unordered_set>

#include "emulator.hpp"
#include "heap.hpp"
#include "sz/jvm_bridge.hpp"
#include "sz/jvm_layout.hpp"
#include "sz/jvm_metadata.hpp"

std::uintptr_t sz_jvm_Runtime::constant_pool(std::uintptr_t klass) const {
    const std::lock_guard lock(mutex_);
    if (const auto found = constant_pool_cache_.find(klass); found != constant_pool_cache_.end()) {
        return found->second;
    }
    const auto vtable = sz_jvm_load<std::uintptr_t>(klass);
    const auto accessor = sz_jvm_load<std::uintptr_t>(
            vtable + sz_jvm_active_layout().slot_constant_pool * sizeof(std::uintptr_t));
    const auto holder = sz_jvm_active_layout().cp_holder;
    const auto found = sz_jvm_emulate_until(
            accessor, klass, 0,
            [klass, holder](const sz_jvm_Registers& registers) -> std::optional<std::uintptr_t> {
                for (const auto value : registers) {
                    if (value >= sz_jvm_narrow_address_limit && !(value & 7U) && value != klass
                        && sz_jvm_is_readable(value + holder, sizeof(std::uintptr_t))
                        && sz_jvm_load<std::uintptr_t>(value + holder) == klass) {
                        return value;
                    }
                }
                return std::nullopt;
            });
    if (!found) {
        throw std::runtime_error("HotSpot constant-pool accessor returned no pool");
    }
    const auto pool = *found;
    constant_pool_cache_.emplace(klass, pool);
    return pool;
}

std::string sz_jvm_Runtime::symbol(std::uintptr_t pool, std::uint16_t index) const {
    const auto tags = sz_jvm_load<std::uintptr_t>(pool + sz_jvm_active_layout().cp_tags);
    const auto count = sz_jvm_load<std::uint32_t>(tags);
    if (index == 0 || index >= count) {
        throw std::runtime_error("field symbol index is outside the constant pool");
    }
    if (sz_jvm_load<std::uint8_t>(tags + 4 + index) != sz_jvm_active_layout().cp_utf8_tag) {
        throw std::runtime_error("field name or descriptor is not a UTF-8 symbol");
    }
    const auto symbol_address = sz_jvm_load<std::uintptr_t>(pool + sz_jvm_active_layout().cp_symbols
                                                            + index * sizeof(std::uintptr_t));
    const auto length = sz_jvm_load<std::uint16_t>(symbol_address);
    const auto* data =
            reinterpret_cast<const char*>(symbol_address + sz_jvm_active_layout().symbol_header);
    return std::string(data, data + length);
}

std::string sz_jvm_Runtime::klass_name(std::uintptr_t klass) const {
    const auto mirror = sz_jvm_load<std::uintptr_t>(klass + sz_jvm_active_layout().klass_mirror);
    const auto name_reference =
            sz_jvm_load<std::uint32_t>(mirror + sz_jvm_active_layout().mirror_name);
    if (!name_reference) {
        throw std::runtime_error("class mirror has no cached name");
    }
    auto name = sz_jvm_decode_java_string(static_cast<std::uintptr_t>(name_reference)
                                                  << sz_jvm_active_layout().narrow_shift,
                                          options_.validate_memory);
    if (name.starts_with('[')) {
        return name;
    }
    return name;
}

std::string sz_jvm_Runtime::class_name(std::uintptr_t klass) const {
    const std::lock_guard lock(mutex_);
    if (!classes_cache_) {
        (void)classes_view();
    }
    if (classes_cache_) {
        const auto found = class_index_by_address_.find(klass);
        if (found != class_index_by_address_.end()) {
            return (*classes_cache_)[found->second].name;
        }
    }
    try {
        return klass_name(klass);
    } catch (const std::runtime_error&) {
        // Boot classes (java.util.ArrayList, Object[]) are outside the system loader list and
        // their mirror caches a name only after Class.getName() ran. Fall back to structure.
        auto guessed = structural_class_name(klass);
        if (guessed.empty()) {
            throw;
        }
        return guessed;
    }
}

std::string sz_jvm_Runtime::structural_class_name(std::uintptr_t klass) const {
    const auto layout = sz_jvm_load<std::int32_t>(klass + 8);
    if (layout < 0) {
        const auto tag = (static_cast<std::uint32_t>(layout) >> 30) & 3U;
        if (tag == 2U) {
            return "[Ljava/lang/Object;";
        }
        if (tag != 3U) {
            return {};
        }
        // JDK 9 layout helper: tag | header size << 16 | element BasicType << 8 | log2 size.
        switch ((static_cast<std::uint32_t>(layout) >> 8) & 0xFFU) {
        case 4:
            return "[Z";
        case 5:
            return "[C";
        case 6:
            return "[F";
        case 7:
            return "[D";
        case 8:
            return "[B";
        case 9:
            return "[S";
        case 10:
            return "[I";
        case 11:
            return "[J";
        default:
            return {};
        }
    }
    // JDK collections, recognised by their declared instance fields (own class first,
    // then superclasses, so a field-less subclass such as LinkedHashSet still matches).
    std::unordered_set<std::uintptr_t> visited;
    for (auto current = klass; current && visited.insert(current).second;
         current = sz_jvm_load<std::uintptr_t>(current + sz_jvm_active_layout().klass_super)) {
        std::unordered_set<std::string> names;
        for (const auto& field : declared_fields_view(current)) {
            if (!field.is_static()) {
                names.insert(field.name);
            }
        }
        const auto has = [&names](std::initializer_list<const char*> wanted) {
            return std::all_of(wanted.begin(), wanted.end(),
                               [&names](const char* name) { return names.contains(name); });
        };
        if (has({"elementData", "size"})) {
            return "java/util/ArrayList";
        }
        if (has({"elementData", "elementCount"})) {
            return "java/util/Vector";
        }
        if (has({"head", "tail", "elements"})) {
            return "java/util/ArrayDeque";
        }
        if (has({"first", "last", "size"})) {
            return "java/util/LinkedList";
        }
        if (has({"e0", "e1"})) {
            return "java/util/ImmutableCollections$List12";
        }
        if (has({"elements"})) {
            return "java/util/ImmutableCollections$ListN";
        }
        if (has({"map"})) {
            return "java/util/HashSet";
        }
        if (has({"c"})) {
            return "java/util/Collections$UnmodifiableCollection";
        }
        if (has({"a"})) {
            return "java/util/Arrays$ArrayList";
        }
        if (!names.empty()) {
            return {};
        }
    }
    return {};
}

std::vector<sz_jvm_Field> sz_jvm_Runtime::declared_fields(std::uintptr_t klass) const {
    return declared_fields_view(klass);
}

const std::vector<sz_jvm_Field>& sz_jvm_Runtime::declared_fields_view(std::uintptr_t klass) const {
    const std::lock_guard lock(mutex_);
    if (const auto cached = fields_cache_.find(klass); cached != fields_cache_.end()) {
        return cached->second;
    }
    const auto layout = sz_jvm_load<std::int32_t>(klass + 8);
    if (layout < 0) {
        static const std::vector<sz_jvm_Field> empty;
        return empty;
    }
    const auto count = sz_jvm_load<std::uint16_t>(klass + sz_jvm_active_layout().klass_field_count);
    if (count == 0) {
        const auto [cached, inserted] = fields_cache_.emplace(klass, std::vector<sz_jvm_Field>{});
        (void)inserted;
        field_index_.emplace(klass, std::unordered_map<std::string, std::vector<std::size_t>>{});
        return cached->second;
    }

    const auto pool = constant_pool(klass);
    const auto& layout_info = sz_jvm_active_layout();
    const auto stride = static_cast<std::size_t>(layout_info.field_stride) * 2U;
    const auto word = [](std::uintptr_t record, std::uint32_t index) {
        return sz_jvm_load<std::uint16_t>(record + 2U * index);
    };
    // FieldInfo of this class: count Java records (VM-injected fields and
    // generic-signature indexes may follow) whose name and signature resolve
    // in this class's constant pool.
    const auto is_symbol = [&](std::uint16_t index) {
        const auto tags = sz_jvm_load<std::uintptr_t>(pool + layout_info.cp_tags);
        return index && index < sz_jvm_load<std::uint32_t>(tags)
               && sz_jvm_load<std::uint8_t>(tags + 4 + index) == layout_info.cp_utf8_tag;
    };
    const auto vtable = sz_jvm_load<std::uintptr_t>(klass);
    const auto entry = sz_jvm_load<std::uintptr_t>(
            vtable + layout_info.slot_field_array * sizeof(std::uintptr_t));
    const auto found = sz_jvm_emulate_until(
            entry, klass, 0,
            [&](const sz_jvm_Registers& registers) -> std::optional<std::uintptr_t> {
                for (const auto value : registers) {
                    if (!value || (value & 1U) || value < 0x10000
                        || !sz_jvm_is_readable(value, 4 + stride)) {
                        continue;
                    }
                    const auto length = sz_jvm_load<std::uint32_t>(value);
                    if (length < static_cast<std::uint32_t>(count) * layout_info.field_stride
                        || length > 0x40000) {
                        continue;
                    }
                    const auto record = value + 4;
                    const auto packed = word(record, layout_info.field_offset);
                    if ((packed & 3U) == 1U && (packed >> 2) >= 12
                        && is_symbol(word(record, layout_info.field_name))
                        && is_symbol(word(record, layout_info.field_signature))) {
                        return value;
                    }
                }
                return std::nullopt;
            });
    if (!found) {
        throw std::runtime_error("HotSpot field array was not produced by the Klass");
    }
    const auto array = *found;
    if (!sz_jvm_is_readable(array + 4, count * stride)) {
        throw std::runtime_error("field array is unreadable");
    }

    std::vector<sz_jvm_Field> result;
    result.reserve(count);
    for (std::size_t index = 0; index < count; ++index) {
        const auto record = array + sizeof(std::uint32_t) + index * stride;
        const auto flags = word(record, layout_info.field_flags);
        const auto descriptor_index = word(record, layout_info.field_signature);
        const auto constant_index = word(record, layout_info.field_initval);
        const auto name_index = word(record, layout_info.field_name);
        const auto packed_offset = word(record, layout_info.field_offset);
        const auto offset = static_cast<std::uint32_t>(packed_offset >> 2);
        if ((packed_offset & 3U) != 1U || offset < 12) {
            throw std::runtime_error("unsupported packed field offset");
        }
        result.push_back({klass, symbol(pool, name_index), symbol(pool, descriptor_index), flags,
                          constant_index, offset});
    }
    const auto [cached, inserted] = fields_cache_.emplace(klass, std::move(result));
    (void)inserted;
    auto& indices = field_index_[klass];
    for (std::size_t index = 0; index < cached->second.size(); ++index) {
        indices[cached->second[index].name].push_back(index);
    }
    return cached->second;
}

sz_jvm_Field sz_jvm_Runtime::find_field(std::uintptr_t klass, std::string_view name,
                                        std::string_view descriptor,
                                        std::optional<bool> is_static) const {
    const std::lock_guard lock(mutex_);
    const auto start_klass = klass;
    std::string query;
    query.reserve(name.size() + descriptor.size() + 2);
    query.push_back(is_static ? (*is_static ? '\x01' : '\x00') : '\x02');
    query.append(name);
    query.push_back('\x1F');
    query.append(descriptor);
    if (const auto class_cache = field_lookup_cache_.find(start_klass);
        class_cache != field_lookup_cache_.end()) {
        if (const auto cached = class_cache->second.find(query);
            cached != class_cache->second.end()) {
            return cached->second;
        }
    }

    std::unordered_set<std::uintptr_t> visited;
    while (klass) {
        if (!visited.insert(klass).second) {
            throw std::runtime_error("cycle detected in superclass chain");
        }
        const auto& declared = declared_fields_view(klass);
        const sz_jvm_Field* match = nullptr;
        if (const auto class_indices = field_index_.find(klass);
            class_indices != field_index_.end()) {
            const auto named = class_indices->second.find(std::string(name));
            if (named != class_indices->second.end()) {
                for (const auto index : named->second) {
                    const auto& field = declared[index];
                    if (!descriptor.empty() && field.descriptor != descriptor) {
                        continue;
                    }
                    if (match) {
                        throw std::runtime_error("ambiguous field; provide a descriptor");
                    }
                    match = &field;
                }
            }
        }
        if (match) {
            if (is_static && match->is_static() != *is_static) {
                throw std::runtime_error("field static modifier disagrees with requested access");
            }
            field_lookup_cache_[start_klass].emplace(std::move(query), *match);
            return *match;
        }
        klass = sz_jvm_load<std::uintptr_t>(klass + sz_jvm_active_layout().klass_super);
    }
    throw std::out_of_range("field was not found in class hierarchy");
}

// -- methods ------------------------------------------------------------------

bool sz_jvm_Method::is_static() const noexcept {
    return (flags & 0x0008U) != 0;
}

bool sz_jvm_Method::is_native() const noexcept {
    return (flags & 0x0100U) != 0;
}

bool sz_jvm_Method::is_abstract() const noexcept {
    return (flags & 0x0400U) != 0;
}

bool sz_jvm_MethodEntries::is_compiled() const noexcept {
    return code != 0;
}

using sz_jvm_MethodDecoder = std::uint64_t (*)(std::uintptr_t);

// Calls a jvm.dll metadata decoder; no C++ objects here, so SEH is allowed.
static bool sz_jvm_call_decoder(std::uintptr_t function, std::uintptr_t method,
                                std::uint64_t* result) {
    __try {
        *result = reinterpret_cast<sz_jvm_MethodDecoder>(function)(method);
        return true;
    } __except (EXCEPTION_EXECUTE_HANDLER) {
        return false;
    }
}

std::uint16_t sz_jvm_Runtime::decode_method_index(std::uint32_t decoder_rva,
                                                  std::uintptr_t method) const {
    const std::lock_guard lock(mutex_);
    const auto function = jvm_base_ + decoder_rva;
    const auto emulated = [&]() {
        const auto rax = sz_jvm_emulate_call(function, method);
        if (!rax) {
            throw std::runtime_error("method metadata decoder emulation failed");
        }
        return static_cast<std::uint16_t>(*rax & 0xffffU);
    };
    if (!options_.native_metadata_calls || native_decoders_ok_ == false) {
        return emulated();
    }
    std::uint64_t value{};
    if (!sz_jvm_call_decoder(function, method, &value)) {
        native_decoders_ok_ = false;
        return emulated();
    }
    const auto native = static_cast<std::uint16_t>(value & 0xffffU);
    if (!native_decoders_ok_) {
        // First use: trust direct calls only if they agree with emulation.
        native_decoders_ok_ = native == emulated();
        if (!*native_decoders_ok_) {
            return emulated();
        }
    }
    return native;
}

std::vector<sz_jvm_Method> sz_jvm_Runtime::declared_methods(std::uintptr_t klass) const {
    return declared_methods_view(klass);
}

// A Method* whose ConstMethod's pool is held by `klass`.
static bool sz_jvm_method_of(std::uintptr_t method, std::uintptr_t klass) {
    const auto& layout_info = sz_jvm_active_layout();
    if (!method || (method & 7U)
        || !sz_jvm_is_readable(method + layout_info.method_const_method, 8)) {
        return false;
    }
    const auto const_method = sz_jvm_load<std::uintptr_t>(method + layout_info.method_const_method);
    if (!const_method || (const_method & 7U)
        || !sz_jvm_is_readable(const_method + layout_info.const_method_constants, 8)) {
        return false;
    }
    const auto pool =
            sz_jvm_load<std::uintptr_t>(const_method + layout_info.const_method_constants);
    return pool && !(pool & 7U) && sz_jvm_is_readable(pool + layout_info.cp_holder, 8)
           && sz_jvm_load<std::uintptr_t>(pool + layout_info.cp_holder) == klass;
}

std::uintptr_t sz_jvm_Runtime::method_array(std::uintptr_t klass, std::uint16_t count) const {
    const std::lock_guard lock(mutex_);
    const auto& layout_info = sz_jvm_active_layout();
    const auto vtable = sz_jvm_load<std::uintptr_t>(klass);
    const auto entry = sz_jvm_load<std::uintptr_t>(
            vtable + layout_info.slot_method_array * sizeof(std::uintptr_t));
    const auto found = sz_jvm_emulate_until(
            entry, klass, 0,
            [&](const sz_jvm_Registers& registers) -> std::optional<std::uintptr_t> {
                for (const auto value : registers) {
                    if (!value || (value & 7U) || value < 0x10000
                        || !sz_jvm_is_readable(value, 8 + 8ULL * count)
                        || sz_jvm_load<std::uint32_t>(value) != count) {
                        continue;
                    }
                    if (sz_jvm_method_of(sz_jvm_load<std::uintptr_t>(value + 8), klass)
                        && sz_jvm_method_of(sz_jvm_load<std::uintptr_t>(value + 8ULL * count),
                                            klass)) {
                        return value;
                    }
                }
                return std::nullopt;
            });
    if (!found) {
        throw std::runtime_error("HotSpot method array was not produced by the Klass");
    }
    return *found;
}

const std::vector<sz_jvm_Method>&
sz_jvm_Runtime::declared_methods_view(std::uintptr_t klass) const {
    const std::lock_guard lock(mutex_);
    if (const auto cached = methods_cache_.find(klass); cached != methods_cache_.end()) {
        return cached->second;
    }
    const auto& layout_info = sz_jvm_active_layout();
    const auto store =
            [&](std::vector<sz_jvm_Method> methods) -> const std::vector<sz_jvm_Method>& {
        const auto [cached, inserted] = methods_cache_.emplace(klass, std::move(methods));
        (void)inserted;
        auto& indices = method_index_[klass];
        for (std::size_t index = 0; index < cached->second.size(); ++index) {
            indices[cached->second[index].name].push_back(index);
        }
        return cached->second;
    };
    if (sz_jvm_load<std::int32_t>(klass + 8) < 0) {
        return store({});
    }
    const auto count = sz_jvm_load<std::uint16_t>(klass + layout_info.klass_method_count);
    if (count == 0) {
        return store({});
    }

    const auto array = method_array(klass, count);

    std::vector<sz_jvm_Method> result;
    result.reserve(count);
    for (std::size_t index = 0; index < count; ++index) {
        const auto method = sz_jvm_load<std::uintptr_t>(array + 8 + 8 * index);
        if (!sz_jvm_method_of(method, klass)) {
            throw std::runtime_error("method does not belong to the class constant pool");
        }
        const auto const_method =
                sz_jvm_load<std::uintptr_t>(method + layout_info.method_const_method);
        // A method installed by replace_method keeps its own pool, whose holder is this class.
        const auto pool =
                sz_jvm_load<std::uintptr_t>(const_method + layout_info.const_method_constants);
        sz_jvm_Method item;
        item.address = method;
        item.declaring_class = klass;
        item.name = symbol(pool, decode_method_index(layout_info.method_name_decoder, method));
        item.descriptor =
                symbol(pool, decode_method_index(layout_info.method_signature_decoder, method));
        item.flags = sz_jvm_load<std::uint16_t>(method + layout_info.method_flags);
        item.parameter_slots = sz_jvm_load<std::uint16_t>(
                const_method + layout_info.const_method_size_of_parameters);
        // shortcut: ConstMethod flags at +0x10 (overpass bit 0x40) as measured by sza for
        // the current jvm.dll, not discovered by layout; add discovery if jvm.dll changes.
        item.overpass = (sz_jvm_load<std::uint16_t>(const_method + 0x10) & 0x40U) != 0;
        if (item.descriptor.empty() || item.descriptor.front() != '(') {
            throw std::runtime_error("decoded method signature is not a method descriptor");
        }
        result.push_back(std::move(item));
    }
    return store(std::move(result));
}

sz_jvm_Method sz_jvm_Runtime::find_method(std::uintptr_t klass, std::string_view name,
                                          std::string_view descriptor,
                                          std::optional<bool> is_static) const {
    const std::lock_guard lock(mutex_);
    std::unordered_set<std::uintptr_t> visited;
    while (klass) {
        if (!visited.insert(klass).second) {
            throw std::runtime_error("cycle detected in superclass chain");
        }
        const auto& declared = declared_methods_view(klass);
        const sz_jvm_Method* match = nullptr;
        const auto& class_indices = method_index_[klass];
        if (const auto named = class_indices.find(std::string(name));
            named != class_indices.end()) {
            for (const auto index : named->second) {
                const auto& method = declared[index];
                if (!descriptor.empty() && method.descriptor != descriptor) {
                    continue;
                }
                if (is_static && method.is_static() != *is_static) {
                    continue;
                }
                if (match) {
                    throw std::runtime_error("ambiguous method; provide a descriptor");
                }
                match = &method;
            }
        }
        if (match) {
            return *match;
        }
        klass = sz_jvm_load<std::uintptr_t>(klass + sz_jvm_active_layout().klass_super);
    }
    throw std::out_of_range("method was not found in class hierarchy");
}

sz_jvm_MethodEntries sz_jvm_Runtime::method_entries(const sz_jvm_Method& method) const {
    const auto& layout_info = sz_jvm_active_layout();
    const auto word = [&](std::uint32_t offset) {
        return sz_jvm_load<std::uintptr_t>(method.address + offset, options_.validate_memory);
    };
    sz_jvm_MethodEntries entries;
    entries.i2i = word(layout_info.method_i2i_entry);
    entries.from_interpreted = word(layout_info.method_from_interpreted_entry);
    entries.from_compiled = word(layout_info.method_from_compiled_entry);
    entries.code = word(layout_info.method_code);
    if (method.is_native()) {
        entries.native_function = word(layout_info.method_native_function);
    }
    return entries;
}

sz_jvm_ObjectRef sz_jvm_Runtime::object(std::uintptr_t address) const {
    if (!address) {
        return {};
    }
    return {address, sz_jvm_narrow_oop(address + 8, options_.validate_memory)};
}

std::optional<std::string> sz_jvm_Runtime::read_string(sz_jvm_ObjectRef value) const {
    if (!value) {
        return std::nullopt;
    }
    if (value.klass != string_klass_
        || (options_.validate_memory
            && sz_jvm_narrow_oop(value.address + 8, true) != value.klass)) {
        throw std::runtime_error("object is not a live java.lang.String");
    }
    const auto array = sz_jvm_narrow_oop(value.address + sz_jvm_active_layout().string_value,
                                         options_.validate_memory);
    if (options_.validate_memory
        && (!array || sz_jvm_narrow_oop(array + 8, true) != byte_array_klass_)) {
        throw std::runtime_error("String value is not a byte array");
    }
    return sz_jvm_decode_java_string(value.address, options_.validate_memory);
}

sz_jvm_Value sz_jvm_Runtime::value_at(std::uintptr_t address, std::string_view descriptor) const {
    if (descriptor == "Z") {
        return sz_jvm_load<std::uint8_t>(address, options_.validate_memory) != 0;
    }
    if (descriptor == "B") {
        return sz_jvm_load<std::int8_t>(address, options_.validate_memory);
    }
    if (descriptor == "C") {
        return static_cast<char16_t>(sz_jvm_load<std::uint16_t>(address, options_.validate_memory));
    }
    if (descriptor == "S") {
        return sz_jvm_load<std::int16_t>(address, options_.validate_memory);
    }
    if (descriptor == "I") {
        return sz_jvm_load<std::int32_t>(address, options_.validate_memory);
    }
    if (descriptor == "J") {
        return sz_jvm_load<std::int64_t>(address, options_.validate_memory);
    }
    if (descriptor == "F") {
        return sz_jvm_load<float>(address, options_.validate_memory);
    }
    if (descriptor == "D") {
        return sz_jvm_load<double>(address, options_.validate_memory);
    }
    if (descriptor.starts_with('L') || descriptor.starts_with('[')) {
        const auto reference = object(sz_jvm_narrow_oop(address, options_.validate_memory));
        if (descriptor == "Ljava/lang/String;") {
            const auto string = read_string(reference);
            if (!string) {
                return std::monostate{};
            }
            return *string;
        }
        if (!reference) {
            return std::monostate{};
        }
        return reference;
    }
    throw std::runtime_error("unsupported Java field descriptor");
}

sz_jvm_Value sz_jvm_Runtime::read_static(std::string_view class_name, std::string_view field_name,
                                         std::string_view descriptor) const {
    const auto klass = find_class(class_name);
    const auto field = find_field(klass.address, field_name, descriptor, true);
    return read_static(field);
}

sz_jvm_Value sz_jvm_Runtime::read_static(const sz_jvm_Field& field) const {
    if (!field.is_static()) {
        throw std::invalid_argument("field is not static");
    }
    const auto mirror = sz_jvm_load<std::uintptr_t>(field.declaring_class
                                                    + sz_jvm_active_layout().klass_mirror);
    if (!mirror) {
        throw std::runtime_error("declaring class has no mirror");
    }
    return value_at(mirror + field.offset, field.descriptor);
}

sz_jvm_Value sz_jvm_Runtime::read_field(sz_jvm_ObjectRef value, std::string_view field_name,
                                        std::string_view descriptor) const {
    if (!value) {
        throw std::invalid_argument("cannot read a field of null");
    }
    const auto field = find_field(value.klass, field_name, descriptor, false);
    return read_field(value, field);
}

sz_jvm_Value sz_jvm_Runtime::read_field(std::uintptr_t object_address, std::string_view field_name,
                                        std::string_view descriptor) const {
    return read_field(object(object_address), field_name, descriptor);
}

sz_jvm_Value sz_jvm_Runtime::read_field(sz_jvm_ObjectRef value, const sz_jvm_Field& field) const {
    if (!value) {
        throw std::invalid_argument("cannot read a field of null");
    }
    if (field.is_static()) {
        throw std::invalid_argument("field is static");
    }
    if (options_.validate_memory && sz_jvm_narrow_oop(value.address + 8, true) != value.klass) {
        throw std::runtime_error("object header changed; obtain a fresh reference");
    }
    return value_at(value.address + field.offset, field.descriptor);
}

std::vector<sz_jvm_NamedValue> sz_jvm_Runtime::read_all_fields(sz_jvm_ObjectRef value,
                                                               bool include_inherited) const {
    if (!value) {
        throw std::invalid_argument("cannot read fields of null");
    }
    if (options_.validate_memory && sz_jvm_narrow_oop(value.address + 8, true) != value.klass) {
        throw std::runtime_error("object header changed; obtain a fresh reference");
    }

    std::vector<sz_jvm_NamedValue> result;
    std::unordered_set<std::uintptr_t> visited;
    auto klass = value.klass;
    while (klass) {
        if (!visited.insert(klass).second) {
            throw std::runtime_error("cycle detected in superclass chain");
        }
        for (const auto& field : declared_fields_view(klass)) {
            if (!field.is_static()) {
                result.push_back({field.name, field.descriptor,
                                  value_at(value.address + field.offset, field.descriptor)});
            }
        }
        if (!include_inherited) {
            break;
        }
        klass = sz_jvm_load<std::uintptr_t>(klass + sz_jvm_active_layout().klass_super);
    }
    return result;
}
