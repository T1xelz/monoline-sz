#include "sz/jvm_bridge.hpp"
#include "sz/jvm_metadata.hpp"
#include "emulator.hpp"
#include "sz/jvm_layout.hpp"

#include <Windows.h>

#include <algorithm>
#include <initializer_list>
#include <cstring>
#include <functional>
#include <limits>
#include <mutex>
#include <span>
#include <stdexcept>
#include <type_traits>
#include <unordered_set>

static_assert(sizeof(void*) == 8, "the measured HotSpot layout is x64 only");

constexpr std::uintptr_t sz_jvm_narrow_address_limit = 1ULL << 35;

namespace {
// One jvm.dll per process, so one layout per process. Installed by the first
// sz_jvm_Runtime from sz_jvm_Options::layout or by sz_jvm_process_layout().
sz_jvm_Layout sz_jvm_installed_layout{};
std::once_flag sz_jvm_layout_once;

const sz_jvm_Layout& L() {
    return sz_jvm_installed_layout;
}

void sz_jvm_install_layout(const sz_jvm_Options& options) {
    std::call_once(sz_jvm_layout_once, [&options] {
        sz_jvm_installed_layout = options.layout ? *options.layout : sz_jvm_process_layout();
    });
}
}  // namespace

template <typename T>
T sz_jvm_load(std::uintptr_t address, bool validate_memory = true) {
    if (validate_memory && !address) {
        throw std::runtime_error("unexpected null HotSpot pointer");
    }
    T value{};
    std::memcpy(&value, reinterpret_cast<const void*>(address), sizeof(value));
    return value;
}

std::uintptr_t sz_jvm_narrow_oop(std::uintptr_t address, bool validate_memory = true) {
    const auto narrow = sz_jvm_load<std::uint32_t>(address, validate_memory);
    return static_cast<std::uintptr_t>(narrow) << L().narrow_shift;
}

std::string sz_jvm_decode_java_string(std::uintptr_t address,
                                     bool validate_memory = true) {
    if (validate_memory && !address) {
        throw std::runtime_error("cannot decode a null Java String");
    }
    const auto value = sz_jvm_narrow_oop(address + L().string_value, validate_memory);
    const auto coder = sz_jvm_load<std::uint8_t>(address + L().string_coder, validate_memory);
    if (validate_memory && (!value || coder > 1)) {
        throw std::runtime_error("unsupported java.lang.String representation");
    }
    const auto length = sz_jvm_load<std::uint32_t>(value + 12, validate_memory);
    if (validate_memory
        && (length > 16U * 1024U * 1024U || (coder == 1 && (length & 1U)))) {
        throw std::runtime_error("invalid java.lang.String byte-array length");
    }
    const auto* bytes = reinterpret_cast<const char*>(value + 16);
    if (coder == 0) {
        return sz_jvm_latin1_to_utf8(std::string_view(bytes, length));
    }

    const auto* utf16 = reinterpret_cast<const char16_t*>(bytes);
    return sz_jvm_utf16_to_utf8(std::span<const char16_t>(utf16, length / 2));
}

bool sz_jvm_is_readable(std::uintptr_t address, std::size_t size) {
    if (!address || size > std::numeric_limits<std::uintptr_t>::max() - address) {
        return false;
    }
    const auto end = address + size;
    while (address < end) {
        MEMORY_BASIC_INFORMATION region{};
        if (!VirtualQuery(reinterpret_cast<const void*>(address), &region, sizeof(region))
            || region.State != MEM_COMMIT || (region.Protect & PAGE_GUARD)) {
            return false;
        }
        const auto protection = region.Protect & 0xFF;
        const bool readable = protection == PAGE_READONLY || protection == PAGE_READWRITE
            || protection == PAGE_WRITECOPY || protection == PAGE_EXECUTE_READ
            || protection == PAGE_EXECUTE_READWRITE || protection == PAGE_EXECUTE_WRITECOPY;
        if (!readable) return false;
        const auto base = reinterpret_cast<std::uintptr_t>(region.BaseAddress);
        const auto region_end = base + region.RegionSize;
        if (region_end <= address) {
            return false;
        }
        address = std::min(end, region_end);
    }
    return true;
}

std::uintptr_t sz_jvm_find_system_loader_klass(std::uintptr_t jvm_base,
                                               bool validate_memory) {
    const auto readable = [validate_memory](std::uintptr_t address, std::size_t size) {
        return !validate_memory || sz_jvm_is_readable(address, size);
    };
    const auto* dos = reinterpret_cast<const IMAGE_DOS_HEADER*>(jvm_base);
    if (dos->e_magic != IMAGE_DOS_SIGNATURE || dos->e_lfanew <= 0) {
        throw std::runtime_error("jvm.dll has an invalid PE header");
    }
    const auto* nt = reinterpret_cast<const IMAGE_NT_HEADERS64*>(jvm_base + dos->e_lfanew);
    if (nt->Signature != IMAGE_NT_SIGNATURE
        || nt->OptionalHeader.Magic != IMAGE_NT_OPTIONAL_HDR64_MAGIC) {
        throw std::runtime_error("jvm.dll is not a valid PE32+ image");
    }
    const auto image_end = jvm_base + nt->OptionalHeader.SizeOfImage;
    constexpr std::uintptr_t search_end = 1ULL << 35;
    for (std::uintptr_t cursor = 0x10000; cursor < search_end;) {
        MEMORY_BASIC_INFORMATION region{};
        if (!VirtualQuery(reinterpret_cast<const void*>(cursor), &region, sizeof(region))) {
            break;
        }
        const auto base = reinterpret_cast<std::uintptr_t>(region.BaseAddress);
        const auto next = base + region.RegionSize;
        if (next <= cursor) {
            break;
        }
        if (region.Type == MEM_PRIVATE && region.State == MEM_RESERVE
            && region.AllocationBase
            && next - reinterpret_cast<std::uintptr_t>(region.AllocationBase)
                == (1ULL << 30)) {
            const auto class_space = reinterpret_cast<std::uintptr_t>(region.AllocationBase);
            MEMORY_BASIC_INFORMATION committed{};
            if (VirtualQuery(reinterpret_cast<const void*>(class_space), &committed,
                             sizeof(committed))
                && committed.State == MEM_COMMIT
                && !(committed.Protect & (PAGE_NOACCESS | PAGE_GUARD))) {
                const auto available = std::min<std::size_t>(committed.RegionSize, 1U << 20);
                if (!sz_jvm_is_readable(class_space, available)) {
                    cursor = next;
                    continue;
                }
                const auto klass_span = std::max({L().klass_mirror, L().klass_loader_data,
                                                  L().klass_next}) + 8U;
                const auto usable = available > klass_span ? available - klass_span : 0;
                for (std::size_t offset = 0; offset < usable; offset += sizeof(std::uintptr_t)) {
                    const auto klass = class_space + offset;
                    const auto vtable = sz_jvm_load<std::uintptr_t>(klass);
                    if (vtable < jvm_base || vtable >= image_end
                        || sz_jvm_load<std::int32_t>(klass + 8) <= 0) {
                        continue;
                    }
                    const auto mirror = sz_jvm_load<std::uintptr_t>(
                        klass + L().klass_mirror);
                    if (!mirror || mirror >= sz_jvm_narrow_address_limit
                        || (mirror & 7U)
                        || !readable(mirror, std::max({L().mirror_klass, L().mirror_name,
                                                       L().class_loader_scl}) + 8U)
                        || sz_jvm_load<std::uintptr_t>(mirror + L().mirror_klass)
                            != klass) {
                        continue;
                    }
                    const auto name_reference = sz_jvm_load<std::uint32_t>(
                        mirror + L().mirror_name);
                    if (!name_reference) {
                        continue;
                    }
                    const auto name = static_cast<std::uintptr_t>(name_reference) << L().narrow_shift;
                    if (name >= sz_jvm_narrow_address_limit
                        || !readable(name, std::max(L().string_value, L().string_coder) + 4U)) {
                        continue;
                    }
                    const auto chars = sz_jvm_narrow_oop(name + L().string_value);
                    const auto coder = sz_jvm_load<std::uint8_t>(name + L().string_coder);
                    if (!chars || coder > 1 || !readable(chars, 16)) {
                        continue;
                    }
                    const auto length = sz_jvm_load<std::uint32_t>(chars + 12);
                    const auto byte_length = static_cast<std::size_t>(length);
                    if (length > 0x20000 || (coder && (length & 1U))
                        || byte_length > 0x40000
                        || !readable(chars + 16, byte_length)) {
                        continue;
                    }
                    if (sz_jvm_decode_java_string(name, validate_memory)
                        != "java.lang.ClassLoader") {
                        continue;
                    }
                    const auto bootstrap_loader_data = sz_jvm_load<std::uintptr_t>(
                        klass + L().klass_loader_data);
                    if (!bootstrap_loader_data
                        || !readable(bootstrap_loader_data, sizeof(std::uintptr_t))
                        || sz_jvm_load<std::uintptr_t>(bootstrap_loader_data) != 0) {
                        continue;
                    }
                    const auto system_loader_ref = sz_jvm_load<std::uint32_t>(
                        mirror + L().class_loader_scl);
                    if (!system_loader_ref) {
                        continue;
                    }
                    const auto system_loader = static_cast<std::uintptr_t>(system_loader_ref)
                        << L().narrow_shift;
                    if (system_loader >= sz_jvm_narrow_address_limit
                        || !readable(system_loader,
                                               L().class_loader_scl + 4)) {
                        continue;
                    }
                    const auto system_loader_data = sz_jvm_load<std::uintptr_t>(
                        system_loader + L().class_loader_data);
                    if (!system_loader_data
                        || !readable(system_loader_data,
                                               L().loader_data_classes + 8)
                        || sz_jvm_load<std::uintptr_t>(system_loader_data) != system_loader) {
                        continue;
                    }
                    auto system_klass = sz_jvm_load<std::uintptr_t>(
                        system_loader_data + L().loader_data_classes);
                    std::unordered_set<std::uintptr_t> seen;
                    while (system_klass && seen.insert(system_klass).second) {
                        if (!readable(system_klass, klass_span)
                            || sz_jvm_load<std::uintptr_t>(
                                system_klass + L().klass_loader_data) != system_loader_data) {
                            break;
                        }
                        const auto candidate_mirror = sz_jvm_load<std::uintptr_t>(
                            system_klass + L().klass_mirror);
                        if (candidate_mirror && sz_jvm_load<std::int32_t>(system_klass + 8) >= 0
                            && readable(candidate_mirror, L().mirror_name + 4U)
                            && sz_jvm_load<std::uint32_t>(
                                candidate_mirror + L().mirror_name) != 0) {
                            return system_klass;
                        }
                        system_klass = sz_jvm_load<std::uintptr_t>(
                            system_klass + L().klass_next);
                    }
                }
            }
        }
        cursor = next;
    }
    throw std::runtime_error("system java.lang.ClassLoader Klass was not found");
}

const sz_jvm_Layout& sz_jvm_Runtime::layout() const noexcept {
    return L();
}

bool sz_jvm_Field::is_static() const noexcept {
    return (flags & 8U) != 0;
}

sz_jvm_ObjectRef::operator bool() const noexcept {
    return address != 0;
}

sz_jvm_Runtime::sz_jvm_Runtime()
    : sz_jvm_Runtime(sz_jvm_Options{}) {}

sz_jvm_Runtime::sz_jvm_Runtime(sz_jvm_Options options)
    : sz_jvm_Runtime([&]() {
          const auto jvm = reinterpret_cast<std::uintptr_t>(GetModuleHandleW(L"jvm.dll"));
          if (!jvm) {
              throw std::runtime_error("jvm.dll is not loaded in this process");
          }
          sz_jvm_install_layout(options);
          return sz_jvm_find_system_loader_klass(jvm, options.validate_memory);
      }(), options) {}

sz_jvm_Runtime::sz_jvm_Runtime(std::uintptr_t seed_klass, sz_jvm_Options options)
    : jvm_base_(reinterpret_cast<std::uintptr_t>(GetModuleHandleW(L"jvm.dll"))),
      seed_klass_(seed_klass), loader_data_(0), string_klass_(0),
      byte_array_klass_(0), options_(options) {
    if (!jvm_base_ || !seed_klass_) {
        throw std::invalid_argument("jvm.dll and a live seed Klass are required");
    }
    sz_jvm_install_layout(options_);
    loader_data_ = sz_jvm_load<std::uintptr_t>(seed_klass_ + L().klass_loader_data,
                                              options_.validate_memory);
    const auto mirror = sz_jvm_load<std::uintptr_t>(seed_klass_ + L().klass_mirror);
    const auto name = sz_jvm_narrow_oop(mirror + L().mirror_name);
    string_klass_ = sz_jvm_narrow_oop(name + 8);
    const auto string_value = sz_jvm_narrow_oop(name + L().string_value);
    byte_array_klass_ = sz_jvm_narrow_oop(string_value + 8);
}

std::uintptr_t sz_jvm_Runtime::class_loader_data() const {
    return loader_data_;
}

std::vector<sz_jvm_Class> sz_jvm_Runtime::classes() const {
    const std::lock_guard lock(mutex_);
    return classes_view();
}

const std::vector<sz_jvm_Class>& sz_jvm_Runtime::classes_view() const {
    const std::lock_guard lock(mutex_);
    if (classes_cache_) {
        return *classes_cache_;
    }
    const auto loader_data = class_loader_data();
    const auto loader = sz_jvm_load<std::uintptr_t>(loader_data,
                                                   options_.validate_memory);
    if (sz_jvm_load<std::uintptr_t>(loader_data) != loader) {
        throw std::runtime_error("system ClassLoader and ClassLoaderData disagree");
    }

    const auto head = sz_jvm_load<std::uintptr_t>(loader_data + L().loader_data_classes);
    std::vector<sz_jvm_Class> result;
    std::unordered_set<std::uintptr_t> visited;
    std::vector<std::pair<std::uintptr_t, std::uintptr_t>> arrays;
    const auto class_mirror_klass = sz_jvm_narrow_oop(
        sz_jvm_load<std::uintptr_t>(seed_klass_ + L().klass_mirror) + 8);
    if (loader >= sz_jvm_narrow_address_limit || (loader & 7U)) {
        throw std::runtime_error("ClassLoader pointer is outside compressed-oop range");
    }
    const auto class_loader_reference = static_cast<std::uint32_t>(loader >> L().narrow_shift);
    for (auto klass = head; klass;) {
        if (!visited.insert(klass).second) {
            throw std::runtime_error("cycle detected in the loaded Klass list");
        }
        const auto owner = sz_jvm_load<std::uintptr_t>(klass + L().klass_loader_data);
        if (owner != loader_data) {
            throw std::runtime_error("Klass belongs to a different ClassLoaderData");
        }
        const auto mirror = sz_jvm_load<std::uintptr_t>(klass + L().klass_mirror);
        if (mirror) {
            if (sz_jvm_narrow_oop(mirror + 8) != class_mirror_klass
                || sz_jvm_load<std::uint32_t>(mirror + L().mirror_class_loader)
                    != class_loader_reference
                || sz_jvm_load<std::uintptr_t>(mirror + L().mirror_klass) != klass) {
                throw std::runtime_error("invalid class mirror in system loader list");
            }
            const auto layout = sz_jvm_load<std::int32_t>(klass + 8);
            if (layout < 0) {
                const auto element = sz_jvm_load<std::uintptr_t>(
                    klass + L().klass_array_element);
                arrays.emplace_back(klass, element);
            } else {
                const auto name_reference = sz_jvm_load<std::uint32_t>(
                    mirror + L().mirror_name);
                if (name_reference) {
                    const auto name = klass_name(klass);
                    result.push_back({klass, name});
                }
            }
        }
        klass = sz_jvm_load<std::uintptr_t>(klass + L().klass_next);
    }

    for (const auto& [array_klass, element_klass] : arrays) {
        std::uintptr_t component = element_klass;
        std::size_t dimensions = 1;
        while (std::find_if(arrays.begin(), arrays.end(),
                            [component](const auto& entry) { return entry.first == component; })
               != arrays.end()) {
            const auto found = std::find_if(arrays.begin(), arrays.end(),
                                            [component](const auto& entry) {
                                                return entry.first == component;
                                            });
            component = found->second;
            if (++dimensions > 255) {
                throw std::runtime_error("invalid array class hierarchy");
            }
        }
        const auto name = std::find_if(result.begin(), result.end(),
                                       [component](const auto& item) {
                                           return item.address == component;
                                       });
        if (name != result.end()) {
            result.push_back({array_klass, std::string(dimensions, '[') + "L"
                              + name->name + ";"});
        }
    }

    const auto current_head = sz_jvm_load<std::uintptr_t>(
        loader_data + L().loader_data_classes);
    if (current_head != head) {
        throw std::runtime_error("loaded class list changed during enumeration");
    }
    if (!visited.contains(seed_klass_)) {
        throw std::runtime_error("seed Klass is not in its ClassLoaderData class list");
    }
    std::sort(result.begin(), result.end(), [](const auto& left, const auto& right) {
        if (left.name != right.name) {
            return left.name < right.name;
        }
        return left.address < right.address;
    });
    classes_cache_ = std::move(result);
    class_index_by_name_.clear();
    class_index_by_address_.clear();
    for (std::size_t index = 0; index < classes_cache_->size(); ++index) {
        class_index_by_name_.emplace((*classes_cache_)[index].name, index);
        class_index_by_address_.emplace((*classes_cache_)[index].address, index);
    }
    return *classes_cache_;
}

sz_jvm_Class sz_jvm_Runtime::find_class(std::string_view name) const {
    const std::lock_guard lock(mutex_);
    const auto normalized = sz_jvm_normalize_class_name(name);
    for (int attempt = 0; attempt < 2; ++attempt) {
        const auto& known_classes = classes_view();
        const auto found = class_index_by_name_.find(normalized);
        if (found != class_index_by_name_.end()) {
            return known_classes[found->second];
        }
        // A class loaded since the list was built: rebuild the list (not the other
        // caches, which are keyed by Klass* and stay valid), at most once a second.
        const auto now = std::chrono::steady_clock::now();
        if (attempt || now - last_class_refresh_ < std::chrono::seconds(1)) break;
        last_class_refresh_ = now;
        classes_cache_.reset();
    }
    throw std::out_of_range("class is absent from the seed class loader");
}

std::uintptr_t sz_jvm_Runtime::find_klass(std::string_view name) const {
    return find_class(name).address;
}

void sz_jvm_Runtime::refresh() {
    const std::lock_guard lock(mutex_);
    classes_cache_.reset();
    class_index_by_name_.clear();
    class_index_by_address_.clear();
    fields_cache_.clear();
    field_index_.clear();
    field_lookup_cache_.clear();
    constant_pool_cache_.clear();
    methods_cache_.clear();
    method_index_.clear();
    (void)classes_view();
}

sz_jvm_ObjectRef sz_jvm_Runtime::system_loader() const {
    return object(sz_jvm_load<std::uintptr_t>(loader_data_, options_.validate_memory));
}

std::uintptr_t sz_jvm_Runtime::constant_pool(std::uintptr_t klass) const {
    const std::lock_guard lock(mutex_);
    if (const auto found = constant_pool_cache_.find(klass);
        found != constant_pool_cache_.end()) {
        return found->second;
    }
    const auto vtable = sz_jvm_load<std::uintptr_t>(klass);
    const auto accessor = sz_jvm_load<std::uintptr_t>(
        vtable + L().slot_constant_pool * sizeof(std::uintptr_t));
    const auto holder = L().cp_holder;
    const auto found = sz_jvm_emulate_until(accessor, klass, 0,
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
    const auto tags = sz_jvm_load<std::uintptr_t>(pool + L().cp_tags);
    const auto count = sz_jvm_load<std::uint32_t>(tags);
    if (index == 0 || index >= count) {
        throw std::runtime_error("field symbol index is outside the constant pool");
    }
    if (sz_jvm_load<std::uint8_t>(tags + 4 + index) != L().cp_utf8_tag) {
        throw std::runtime_error("field name or descriptor is not a UTF-8 symbol");
    }
    const auto symbol_address = sz_jvm_load<std::uintptr_t>(
        pool + L().cp_symbols + index * sizeof(std::uintptr_t));
    const auto length = sz_jvm_load<std::uint16_t>(symbol_address);
    const auto* data = reinterpret_cast<const char*>(symbol_address + L().symbol_header);
    return std::string(data, data + length);
}

std::string sz_jvm_Runtime::klass_name(std::uintptr_t klass) const {
    const auto mirror = sz_jvm_load<std::uintptr_t>(klass + L().klass_mirror);
    const auto name_reference = sz_jvm_load<std::uint32_t>(mirror + L().mirror_name);
    if (!name_reference) {
        throw std::runtime_error("class mirror has no cached name");
    }
    auto name = sz_jvm_decode_java_string(
        static_cast<std::uintptr_t>(name_reference) << L().narrow_shift, options_.validate_memory);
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
        if (guessed.empty()) throw;
        return guessed;
    }
}

std::string sz_jvm_Runtime::structural_class_name(std::uintptr_t klass) const {
    const auto layout = sz_jvm_load<std::int32_t>(klass + 8);
    if (layout < 0) {
        const auto tag = (static_cast<std::uint32_t>(layout) >> 30) & 3U;
        if (tag == 2U) return "[Ljava/lang/Object;";
        if (tag != 3U) return {};
        // JDK 9 layout helper: tag | header size << 16 | element BasicType << 8 | log2 size.
        switch ((static_cast<std::uint32_t>(layout) >> 8) & 0xFFU) {
            case 4: return "[Z";
            case 5: return "[C";
            case 6: return "[F";
            case 7: return "[D";
            case 8: return "[B";
            case 9: return "[S";
            case 10: return "[I";
            case 11: return "[J";
            default: return {};
        }
    }
    // JDK collections, recognised by their declared instance fields (own class first,
    // then superclasses, so a field-less subclass such as LinkedHashSet still matches).
    std::unordered_set<std::uintptr_t> visited;
    for (auto current = klass; current && visited.insert(current).second;
         current = sz_jvm_load<std::uintptr_t>(current + L().klass_super)) {
        std::unordered_set<std::string> names;
        for (const auto& field : declared_fields_view(current)) {
            if (!field.is_static()) names.insert(field.name);
        }
        const auto has = [&names](std::initializer_list<const char*> wanted) {
            return std::all_of(wanted.begin(), wanted.end(),
                               [&names](const char* name) { return names.contains(name); });
        };
        if (has({"elementData", "size"})) return "java/util/ArrayList";
        if (has({"elementData", "elementCount"})) return "java/util/Vector";
        if (has({"head", "tail", "elements"})) return "java/util/ArrayDeque";
        if (has({"first", "last", "size"})) return "java/util/LinkedList";
        if (has({"e0", "e1"})) return "java/util/ImmutableCollections$List12";
        if (has({"elements"})) return "java/util/ImmutableCollections$ListN";
        if (has({"map"})) return "java/util/HashSet";
        if (has({"c"})) return "java/util/Collections$UnmodifiableCollection";
        if (has({"a"})) return "java/util/Arrays$ArrayList";
        if (!names.empty()) return {};
    }
    return {};
}

std::vector<sz_jvm_Field> sz_jvm_Runtime::declared_fields(std::uintptr_t klass) const {
    return declared_fields_view(klass);
}

const std::vector<sz_jvm_Field>& sz_jvm_Runtime::declared_fields_view(
    std::uintptr_t klass) const {
    const std::lock_guard lock(mutex_);
    if (const auto cached = fields_cache_.find(klass); cached != fields_cache_.end()) {
        return cached->second;
    }
    const auto layout = sz_jvm_load<std::int32_t>(klass + 8);
    if (layout < 0) {
        static const std::vector<sz_jvm_Field> empty;
        return empty;
    }
    const auto count = sz_jvm_load<std::uint16_t>(klass + L().klass_field_count);
    if (count == 0) {
        const auto [cached, inserted] = fields_cache_.emplace(
            klass, std::vector<sz_jvm_Field>{});
        (void)inserted;
        field_index_.emplace(klass,
            std::unordered_map<std::string, std::vector<std::size_t>>{});
        return cached->second;
    }

    const auto pool = constant_pool(klass);
    const auto& layout_info = L();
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
    const auto found = sz_jvm_emulate_until(entry, klass, 0,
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
        result.push_back({klass, symbol(pool, name_index), symbol(pool, descriptor_index),
                          flags, constant_index, offset});
    }
    const auto [cached, inserted] = fields_cache_.emplace(klass, std::move(result));
    (void)inserted;
    auto& indices = field_index_[klass];
    for (std::size_t index = 0; index < cached->second.size(); ++index) {
        indices[cached->second[index].name].push_back(index);
    }
    return cached->second;
}

sz_jvm_Field sz_jvm_Runtime::find_field(std::uintptr_t klass,
                                       std::string_view name,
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
        klass = sz_jvm_load<std::uintptr_t>(klass + L().klass_super);
    }
    throw std::out_of_range("field was not found in class hierarchy");
}

// -- methods ------------------------------------------------------------------

bool sz_jvm_Method::is_static() const noexcept { return (flags & 0x0008U) != 0; }
bool sz_jvm_Method::is_native() const noexcept { return (flags & 0x0100U) != 0; }
bool sz_jvm_Method::is_abstract() const noexcept { return (flags & 0x0400U) != 0; }
bool sz_jvm_MethodEntries::is_compiled() const noexcept { return code != 0; }

namespace {
using sz_jvm_MethodDecoder = std::uint64_t (*)(std::uintptr_t);

// Calls a jvm.dll metadata decoder; no C++ objects here, so SEH is allowed.
bool sz_jvm_call_decoder(std::uintptr_t function, std::uintptr_t method,
                         std::uint64_t* result) {
    __try {
        *result = reinterpret_cast<sz_jvm_MethodDecoder>(function)(method);
        return true;
    } __except (EXCEPTION_EXECUTE_HANDLER) {
        return false;
    }
}
}  // namespace

std::uint16_t sz_jvm_Runtime::decode_method_index(std::uint32_t decoder_rva,
                                                  std::uintptr_t method) const {
    const std::lock_guard lock(mutex_);
    const auto function = jvm_base_ + decoder_rva;
    const auto emulated = [&]() {
        const auto rax = sz_jvm_emulate_call(function, method);
        if (!rax) throw std::runtime_error("method metadata decoder emulation failed");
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
        if (!*native_decoders_ok_) return emulated();
    }
    return native;
}

std::vector<sz_jvm_Method> sz_jvm_Runtime::declared_methods(std::uintptr_t klass) const {
    return declared_methods_view(klass);
}

const std::vector<sz_jvm_Method>& sz_jvm_Runtime::declared_methods_view(
    std::uintptr_t klass) const {
    const std::lock_guard lock(mutex_);
    if (const auto cached = methods_cache_.find(klass); cached != methods_cache_.end()) {
        return cached->second;
    }
    const auto& layout_info = L();
    const auto store = [&](std::vector<sz_jvm_Method> methods) -> const std::vector<sz_jvm_Method>& {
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

    const auto pool = constant_pool(klass);
    const auto belongs = [&](std::uintptr_t method) {
        if (!method || (method & 7U) || !sz_jvm_is_readable(method + layout_info.method_const_method, 8)) {
            return false;
        }
        const auto const_method = sz_jvm_load<std::uintptr_t>(method + layout_info.method_const_method);
        return const_method && !(const_method & 7U)
            && sz_jvm_is_readable(const_method + layout_info.const_method_constants, 8)
            && sz_jvm_load<std::uintptr_t>(const_method + layout_info.const_method_constants) == pool;
    };
    const auto vtable = sz_jvm_load<std::uintptr_t>(klass);
    const auto entry = sz_jvm_load<std::uintptr_t>(
        vtable + layout_info.slot_method_array * sizeof(std::uintptr_t));
    const auto found = sz_jvm_emulate_until(entry, klass, 0,
        [&](const sz_jvm_Registers& registers) -> std::optional<std::uintptr_t> {
            for (const auto value : registers) {
                if (!value || (value & 7U) || value < 0x10000
                    || !sz_jvm_is_readable(value, 8 + 8ULL * count)
                    || sz_jvm_load<std::uint32_t>(value) != count) {
                    continue;
                }
                if (belongs(sz_jvm_load<std::uintptr_t>(value + 8))
                    && belongs(sz_jvm_load<std::uintptr_t>(value + 8ULL * count))) {
                    return value;
                }
            }
            return std::nullopt;
        });
    if (!found) {
        throw std::runtime_error("HotSpot method array was not produced by the Klass");
    }

    std::vector<sz_jvm_Method> result;
    result.reserve(count);
    for (std::size_t index = 0; index < count; ++index) {
        const auto method = sz_jvm_load<std::uintptr_t>(*found + 8 + 8 * index);
        if (!belongs(method)) {
            throw std::runtime_error("method does not belong to the class constant pool");
        }
        const auto const_method = sz_jvm_load<std::uintptr_t>(method + layout_info.method_const_method);
        sz_jvm_Method item;
        item.address = method;
        item.declaring_class = klass;
        item.name = symbol(pool, decode_method_index(layout_info.method_name_decoder, method));
        item.descriptor = symbol(pool, decode_method_index(layout_info.method_signature_decoder, method));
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

sz_jvm_Method sz_jvm_Runtime::find_method(std::uintptr_t klass,
                                         std::string_view name,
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
        if (const auto named = class_indices.find(std::string(name)); named != class_indices.end()) {
            for (const auto index : named->second) {
                const auto& method = declared[index];
                if (!descriptor.empty() && method.descriptor != descriptor) continue;
                if (is_static && method.is_static() != *is_static) continue;
                if (match) {
                    throw std::runtime_error("ambiguous method; provide a descriptor");
                }
                match = &method;
            }
        }
        if (match) {
            return *match;
        }
        klass = sz_jvm_load<std::uintptr_t>(klass + L().klass_super);
    }
    throw std::out_of_range("method was not found in class hierarchy");
}

sz_jvm_MethodEntries sz_jvm_Runtime::method_entries(const sz_jvm_Method& method) const {
    const auto& layout_info = L();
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
    const auto array = sz_jvm_narrow_oop(value.address + L().string_value,
                                         options_.validate_memory);
    if (options_.validate_memory
        && (!array || sz_jvm_narrow_oop(array + 8, true) != byte_array_klass_)) {
        throw std::runtime_error("String value is not a byte array");
    }
    return sz_jvm_decode_java_string(value.address, options_.validate_memory);
}

sz_jvm_Value sz_jvm_Runtime::value_at(std::uintptr_t address,
                                     std::string_view descriptor) const {
    if (descriptor == "Z") return sz_jvm_load<std::uint8_t>(address, options_.validate_memory) != 0;
    if (descriptor == "B") return sz_jvm_load<std::int8_t>(address, options_.validate_memory);
    if (descriptor == "C") return static_cast<char16_t>(
        sz_jvm_load<std::uint16_t>(address, options_.validate_memory));
    if (descriptor == "S") return sz_jvm_load<std::int16_t>(address, options_.validate_memory);
    if (descriptor == "I") return sz_jvm_load<std::int32_t>(address, options_.validate_memory);
    if (descriptor == "J") return sz_jvm_load<std::int64_t>(address, options_.validate_memory);
    if (descriptor == "F") return sz_jvm_load<float>(address, options_.validate_memory);
    if (descriptor == "D") return sz_jvm_load<double>(address, options_.validate_memory);
    if (descriptor.starts_with('L') || descriptor.starts_with('[')) {
        const auto reference = object(sz_jvm_narrow_oop(address, options_.validate_memory));
        if (descriptor == "Ljava/lang/String;") {
            const auto string = read_string(reference);
            if (!string) return std::monostate{};
            return *string;
        }
        if (!reference) return std::monostate{};
        return reference;
    }
    throw std::runtime_error("unsupported Java field descriptor");
}

sz_jvm_Value sz_jvm_Runtime::read_static(std::string_view class_name,
                                         std::string_view field_name,
                                         std::string_view descriptor) const {
    const auto klass = find_class(class_name);
    const auto field = find_field(klass.address, field_name, descriptor, true);
    return read_static(field);
}

sz_jvm_Value sz_jvm_Runtime::read_static(const sz_jvm_Field& field) const {
    if (!field.is_static()) {
        throw std::invalid_argument("field is not static");
    }
    const auto mirror = sz_jvm_load<std::uintptr_t>(
        field.declaring_class + L().klass_mirror);
    if (!mirror) {
        throw std::runtime_error("declaring class has no mirror");
    }
    return value_at(mirror + field.offset, field.descriptor);
}

sz_jvm_Value sz_jvm_Runtime::read_field(sz_jvm_ObjectRef value,
                                        std::string_view field_name,
                                        std::string_view descriptor) const {
    if (!value) {
        throw std::invalid_argument("cannot read a field of null");
    }
    const auto field = find_field(value.klass, field_name, descriptor, false);
    return read_field(value, field);
}

sz_jvm_Value sz_jvm_Runtime::read_field(std::uintptr_t object_address,
                                        std::string_view field_name,
                                        std::string_view descriptor) const {
    return read_field(object(object_address), field_name, descriptor);
}

sz_jvm_Value sz_jvm_Runtime::read_field(sz_jvm_ObjectRef value,
                                        const sz_jvm_Field& field) const {
    if (!value) {
        throw std::invalid_argument("cannot read a field of null");
    }
    if (field.is_static()) {
        throw std::invalid_argument("field is static");
    }
    if (options_.validate_memory
        && sz_jvm_narrow_oop(value.address + 8, true) != value.klass) {
        throw std::runtime_error("object header changed; obtain a fresh reference");
    }
    return value_at(value.address + field.offset, field.descriptor);
}

std::vector<sz_jvm_NamedValue> sz_jvm_Runtime::read_all_fields(
    sz_jvm_ObjectRef value, bool include_inherited) const {
    if (!value) {
        throw std::invalid_argument("cannot read fields of null");
    }
    if (options_.validate_memory
        && sz_jvm_narrow_oop(value.address + 8, true) != value.klass) {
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
        klass = sz_jvm_load<std::uintptr_t>(klass + L().klass_super);
    }
    return result;
}

std::vector<sz_jvm_Value> sz_jvm_Runtime::read_array(sz_jvm_ObjectRef array) const {
    const std::lock_guard lock(mutex_);
    if (!array) {
        throw std::invalid_argument("cannot read a null array");
    }
    if (options_.validate_memory
        && (sz_jvm_narrow_oop(array.address + 8, true) != array.klass
            || sz_jvm_load<std::int32_t>(array.klass + 8, true) >= 0)) {
        throw std::invalid_argument("object is not a live Java array");
    }

    const auto& known_classes = classes_view();
    std::string descriptor;
    if (const auto found = class_index_by_address_.find(array.klass);
        found != class_index_by_address_.end()) {
        descriptor = known_classes[found->second].name;
    }
    if (descriptor.empty()) {
        const auto mirror_name = class_name(array.klass);
        if (mirror_name.starts_with('[')) {
            descriptor = mirror_name;
        }
    }
    if (descriptor.size() < 2 || descriptor[0] != '[') {
        throw std::runtime_error("array class descriptor is unavailable");
    }

    const auto length = sz_jvm_load<std::uint32_t>(array.address + 12,
                                                   options_.validate_memory);
    if (length > 16U * 1024U * 1024U) {
        throw std::runtime_error("array length exceeds the supported safety limit");
    }
    const auto element_descriptor = std::string_view(descriptor).substr(1);
    const auto element_size = sz_jvm_array_element_size(descriptor);

    std::vector<sz_jvm_Value> result;
    result.reserve(length);
    const auto data = array.address + 16;
    for (std::uint32_t index = 0; index < length; ++index) {
        result.push_back(value_at(data + index * element_size, element_descriptor));
    }
    return result;
}

std::vector<sz_jvm_Value> sz_jvm_Runtime::read_collection(
    sz_jvm_ObjectRef collection) const {
    if (!collection) {
        throw std::invalid_argument("cannot read a null collection");
    }

    std::function<std::vector<sz_jvm_Value>(sz_jvm_ObjectRef,
                                            std::unordered_set<std::uintptr_t>&)> read;
    read = [this, &read](sz_jvm_ObjectRef current,
                                            std::unordered_set<std::uintptr_t>& visited) {
        if (!current) {
            throw std::runtime_error("collection backing object is null");
        }
        if (!visited.insert(current.address).second) {
            throw std::runtime_error("cycle detected in collection backing objects");
        }
        const auto name = class_name(current.klass);

        auto field_value_from = [this](sz_jvm_ObjectRef object,
                                       std::string_view field_name) {
            return read_field(object, field_name);
        };
        auto object_field_from = [&field_value_from](sz_jvm_ObjectRef object,
                                                     std::string_view field_name) {
            auto value = field_value_from(object, field_name);
            if (const auto* object_value = std::get_if<sz_jvm_ObjectRef>(&value)) {
                return *object_value;
            }
            return sz_jvm_ObjectRef{};
        };
        auto object_field = [&object_field_from, current](std::string_view field_name) {
            return object_field_from(current, field_name);
        };
        auto integer_field = [this, current](std::string_view field_name) {
            auto value = read_field(current, field_name);
            const auto* integer = std::get_if<std::int32_t>(&value);
            if (!integer || *integer < 0) {
                throw std::runtime_error("collection size field is invalid");
            }
            return static_cast<std::size_t>(*integer);
        };
        auto checked_size = [](std::size_t size) {
            if (size > 16U * 1024U * 1024U) {
                throw std::runtime_error("collection exceeds the supported safety limit");
            }
            return size;
        };

        if (name.find("Unmodifiable") != std::string::npos
            || name.find("Synchronized") != std::string::npos
            || name.find("Checked") != std::string::npos) {
            auto backing = object_field("c");
            if (!backing) backing = object_field("list");
            if (!backing) backing = object_field("s");
            return read(backing, visited);
        }

        if (name.find("ArrayList") != std::string::npos
            || name.find("Vector") != std::string::npos
            || name.find("ListN") != std::string::npos) {
            auto storage = object_field("elementData");
            if (!storage) storage = object_field("elements");
            if (!storage) storage = object_field("a");
            auto values = read_array(storage);
            std::size_t size = values.size();
            if (name.find("Vector") != std::string::npos) {
                size = checked_size(integer_field("elementCount"));
            } else {
                try {
                    size = checked_size(integer_field("size"));
                } catch (const std::out_of_range&) {
                    if (name.find("Arrays$ArrayList") == std::string::npos) {
                        throw;
                    }
                }
            }
            if (size > values.size()) {
                throw std::runtime_error("list size exceeds its backing array");
            }
            values.resize(size);
            return values;
        }

        if (name.find("List12") != std::string::npos) {
            std::vector<sz_jvm_Value> values;
            const auto first = object_field("e0");
            const auto second = object_field("e1");
            if (first) values.push_back(first);
            if (second) values.push_back(second);
            return values;
        }

        if (name.find("EmptyList") != std::string::npos
            || name.find("EmptySet") != std::string::npos) {
            return std::vector<sz_jvm_Value>{};
        }
        if (name.find("SingletonList") != std::string::npos
            || name.find("SingletonSet") != std::string::npos) {
            const auto element = object_field("element");
            return element ? std::vector<sz_jvm_Value>{element}
                           : std::vector<sz_jvm_Value>{};
        }

        if (name.find("ArrayDeque") != std::string::npos) {
            const auto storage = object_field("elements");
            const auto values = read_array(storage);
            const auto head = integer_field("head");
            const auto tail = integer_field("tail");
            if (head >= values.size() || tail >= values.size()) {
                throw std::runtime_error("ArrayDeque cursor is outside its backing array");
            }
            std::vector<sz_jvm_Value> result;
            auto index = head;
            while (index != tail) {
                result.push_back(values[index]);
                index = (index + 1) % values.size();
                if (result.size() > values.size()) {
                    throw std::runtime_error("ArrayDeque cursor cycle is invalid");
                }
            }
            return result;
        }

        if (name.find("PriorityQueue") != std::string::npos) {
            const auto storage = object_field("queue");
            auto values = read_array(storage);
            const auto size = checked_size(integer_field("size"));
            if (size > values.size()) {
                throw std::runtime_error("PriorityQueue size exceeds its backing array");
            }
            values.resize(size);
            return values;
        }

        if (name.find("LinkedList") != std::string::npos) {
            const auto size = checked_size(integer_field("size"));
            auto node = object_field("first");
            std::vector<sz_jvm_Value> values;
            values.reserve(size);
            while (node) {
                values.push_back(field_value_from(node, "item"));
                node = object_field_from(node, "next");
                if (values.size() > size) {
                    throw std::runtime_error("LinkedList node chain exceeds its size");
                }
            }
            if (values.size() != size) {
                throw std::runtime_error("LinkedList node count disagrees with its size");
            }
            return values;
        }

        if (name.find("LinkedHashSet") != std::string::npos) {
            const auto map = object_field("map");
            auto node = read_field(map, "head");
            auto* node_ref = std::get_if<sz_jvm_ObjectRef>(&node);
            if (!node_ref) {
                throw std::runtime_error("LinkedHashMap head is invalid");
            }
            std::vector<sz_jvm_Value> values;
            while (*node_ref) {
                values.push_back(read_field(*node_ref, "key"));
                node = read_field(*node_ref, "after");
                node_ref = std::get_if<sz_jvm_ObjectRef>(&node);
                if (!node_ref) {
                    throw std::runtime_error("LinkedHashMap link is invalid");
                }
                if (values.size() > 16U * 1024U * 1024U) {
                    throw std::runtime_error("set exceeds the supported safety limit");
                }
            }
            return values;
        }

        if (name.find("HashSet") != std::string::npos) {
            const auto map = object_field("map");
            if (!map) throw std::runtime_error("HashSet has no backing map");
            const auto table_value = read_field(map, "table");
            const auto* table = std::get_if<sz_jvm_ObjectRef>(&table_value);
            if (!table || !*table) return std::vector<sz_jvm_Value>{};
            const auto buckets = read_array(*table);
            std::vector<sz_jvm_Value> values;
            std::unordered_set<std::uintptr_t> visited_nodes;
            for (const auto& bucket : buckets) {
                const auto* node = std::get_if<sz_jvm_ObjectRef>(&bucket);
                auto current_node = node ? *node : sz_jvm_ObjectRef{};
                while (current_node) {
                    if (!visited_nodes.insert(current_node.address).second) {
                        throw std::runtime_error("cycle or duplicate node detected in HashSet");
                    }
                    values.push_back(read_field(current_node, "key"));
                    const auto next = read_field(current_node, "next");
                    const auto* next_node = std::get_if<sz_jvm_ObjectRef>(&next);
                    current_node = next_node ? *next_node : sz_jvm_ObjectRef{};
                    if (values.size() > 16U * 1024U * 1024U) {
                        throw std::runtime_error("set exceeds the supported safety limit");
                    }
                }
            }
            return values;
        }

        if (name.find("SetN") != std::string::npos) {
            const auto storage = object_field("elements");
            const auto size = checked_size(integer_field("size"));
            const auto slots = read_array(storage);
            std::vector<sz_jvm_Value> values;
            values.reserve(size);
            for (const auto& slot : slots) {
                if (!std::holds_alternative<std::monostate>(slot)) {
                    values.push_back(slot);
                }
            }
            if (values.size() != size) {
                throw std::runtime_error("immutable set size disagrees with its elements");
            }
            return values;
        }

        if (name.find("TreeSet") != std::string::npos) {
            const auto tree = object_field("m");
            auto root = read_field(tree, "root");
            const auto* root_ref = std::get_if<sz_jvm_ObjectRef>(&root);
            std::vector<sz_jvm_Value> values;
            std::vector<sz_jvm_ObjectRef> stack;
            std::unordered_set<std::uintptr_t> visited_nodes;
            auto node = root_ref ? *root_ref : sz_jvm_ObjectRef{};
            while (node || !stack.empty()) {
                while (node) {
                    if (!visited_nodes.insert(node.address).second) {
                        throw std::runtime_error("cycle detected in TreeSet nodes");
                    }
                    stack.push_back(node);
                    const auto left = read_field(node, "left");
                    const auto* left_ref = std::get_if<sz_jvm_ObjectRef>(&left);
                    node = left_ref ? *left_ref : sz_jvm_ObjectRef{};
                }
                node = stack.back();
                stack.pop_back();
                values.push_back(read_field(node, "key"));
                const auto right = read_field(node, "right");
                const auto* right_ref = std::get_if<sz_jvm_ObjectRef>(&right);
                node = right_ref ? *right_ref : sz_jvm_ObjectRef{};
                if (values.size() > 16U * 1024U * 1024U) {
                    throw std::runtime_error("set exceeds the supported safety limit");
                }
            }
            return values;
        }

        throw std::runtime_error("unsupported collection implementation: " + name);
    };

    std::unordered_set<std::uintptr_t> visited;
    return read(collection, visited);
}

std::vector<sz_jvm_Value> sz_jvm_Runtime::read_list(sz_jvm_ObjectRef list) const {
    if (!list) throw std::invalid_argument("cannot read a null list");
    const auto name = class_name(list.klass);
    if (name.find("List") == std::string::npos
        && name.find("Vector") == std::string::npos
        && name.find("Queue") == std::string::npos
        && name.find("Deque") == std::string::npos) {
        throw std::invalid_argument("object is not a recognized List or Queue implementation");
    }
    return read_collection(list);
}

std::vector<sz_jvm_Value> sz_jvm_Runtime::read_set(sz_jvm_ObjectRef set) const {
    if (!set) throw std::invalid_argument("cannot read a null set");
    const auto name = class_name(set.klass);
    if (name.find("Set") == std::string::npos) {
        throw std::invalid_argument("object is not a recognized Set implementation");
    }
    return read_collection(set);
}

std::vector<sz_jvm_MapEntry> sz_jvm_Runtime::read_map(sz_jvm_ObjectRef map) const {
    if (!map) {
        throw std::invalid_argument("cannot read a null map");
    }
    if (options_.validate_memory && sz_jvm_narrow_oop(map.address + 8) != map.klass) {
        throw std::runtime_error("map object header changed; obtain a fresh reference");
    }

    const auto name = class_name(map.klass);

    if (name.find("Unmodifiable") != std::string::npos
        || name.find("Synchronized") != std::string::npos) {
        auto backing = read_field(map, "m");
        if (const auto* reference = std::get_if<sz_jvm_ObjectRef>(&backing)) {
            return read_map(*reference);
        }
        throw std::runtime_error("map wrapper has no backing map");
    }

    if (name.find("TreeMap") != std::string::npos) {
        const auto root_value = read_field(map, "root");
        const auto* root = std::get_if<sz_jvm_ObjectRef>(&root_value);
        std::vector<sz_jvm_MapEntry> result;
        std::vector<sz_jvm_ObjectRef> stack;
        std::unordered_set<std::uintptr_t> visited;
        auto node = root ? *root : sz_jvm_ObjectRef{};
        while (node || !stack.empty()) {
            while (node) {
                if (!visited.insert(node.address).second) {
                    throw std::runtime_error("cycle detected in TreeMap nodes");
                }
                stack.push_back(node);
                const auto left = read_field(node, "left");
                const auto* left_ref = std::get_if<sz_jvm_ObjectRef>(&left);
                node = left_ref ? *left_ref : sz_jvm_ObjectRef{};
            }
            node = stack.back();
            stack.pop_back();
            result.push_back({read_field(node, "key"), read_field(node, "value")});
            const auto right = read_field(node, "right");
            const auto* right_ref = std::get_if<sz_jvm_ObjectRef>(&right);
            node = right_ref ? *right_ref : sz_jvm_ObjectRef{};
            if (result.size() > 16U * 1024U * 1024U) {
                throw std::runtime_error("map exceeds the supported safety limit");
            }
        }
        return result;
    }

    if (name.find("HashMap") == std::string::npos
        && name.find("LinkedHashMap") == std::string::npos) {
        throw std::runtime_error("unsupported map implementation: " + name);
    }

    if (name.find("LinkedHashMap") != std::string::npos) {
        const auto head_value = read_field(map, "head");
        const auto* head = std::get_if<sz_jvm_ObjectRef>(&head_value);
        auto node = head ? *head : sz_jvm_ObjectRef{};
        std::vector<sz_jvm_MapEntry> result;
        std::unordered_set<std::uintptr_t> visited;
        while (node) {
            if (!visited.insert(node.address).second) {
                throw std::runtime_error("cycle detected in LinkedHashMap entries");
            }
            result.push_back({read_field(node, "key"), read_field(node, "value")});
            const auto after = read_field(node, "after");
            const auto* next = std::get_if<sz_jvm_ObjectRef>(&after);
            node = next ? *next : sz_jvm_ObjectRef{};
            if (result.size() > 16U * 1024U * 1024U) {
                throw std::runtime_error("map exceeds the supported safety limit");
            }
        }
        return result;
    }

    const auto table_value = read_field(map, "table");
    const auto* table = std::get_if<sz_jvm_ObjectRef>(&table_value);
    if (!table || !*table) return {};
    const auto buckets = read_array(*table);
    std::vector<sz_jvm_MapEntry> result;
    std::unordered_set<std::uintptr_t> visited;
    for (const auto& bucket : buckets) {
        const auto* bucket_node = std::get_if<sz_jvm_ObjectRef>(&bucket);
        auto node = bucket_node ? *bucket_node : sz_jvm_ObjectRef{};
        while (node) {
            if (!visited.insert(node.address).second) {
                throw std::runtime_error("cycle or duplicate node detected in HashMap");
            }
            result.push_back({read_field(node, "key"), read_field(node, "value")});
            const auto next_value = read_field(node, "next");
            const auto* next = std::get_if<sz_jvm_ObjectRef>(&next_value);
            node = next ? *next : sz_jvm_ObjectRef{};
            if (result.size() > 16U * 1024U * 1024U) {
                throw std::runtime_error("map exceeds the supported safety limit");
            }
        }
    }
    return result;
}

sz_jvm_GraphValue sz_jvm_Runtime::read_graph(sz_jvm_Value value,
                                             std::size_t max_depth,
                                             std::size_t max_nodes) const {
    std::unordered_set<std::uintptr_t> visited;
    std::size_t nodes_read = 0;
    std::function<sz_jvm_GraphValue(const sz_jvm_Value&, std::size_t)> expand;
    expand = [this, &visited, &nodes_read, &expand, max_depth, max_nodes](
                 const sz_jvm_Value& current, std::size_t depth) -> sz_jvm_GraphValue {
        return std::visit([&](const auto& item) -> sz_jvm_GraphValue {
            using Item = std::decay_t<decltype(item)>;
            if constexpr (!std::is_same_v<Item, sz_jvm_ObjectRef>) {
                return sz_jvm_GraphValue{item};
            } else {
                if (!item) {
                    return std::monostate{};
                }
                if (options_.validate_memory
                    && sz_jvm_narrow_oop(item.address + 8, true) != item.klass) {
                    throw std::runtime_error("object moved during graph read; obtain a fresh reference");
                }
                if (item.klass == string_klass_) {
                    const auto string = read_string(item);
                    if (!string) return std::monostate{};
                    return *string;
                }

                auto node = std::make_shared<sz_jvm_GraphNode>();
                node->address = item.address;
                node->type = class_name(item.klass);
                if (!visited.insert(item.address).second) {
                    node->reference_only = true;
                    return node;
                }
                if (nodes_read >= max_nodes || depth >= max_depth) {
                    node->truncated = true;
                    return node;
                }
                ++nodes_read;

                if (sz_jvm_load<std::int32_t>(item.klass + 8) < 0) {
                    node->is_array = true;
                    for (const auto& element : read_array(item)) {
                        node->elements.push_back(expand(element, depth + 1));
                    }
                    return node;
                }

                const bool collection_like = node->type.find("List") != std::string::npos
                    || node->type.find("Set") != std::string::npos
                    || node->type.find("Vector") != std::string::npos
                    || node->type.find("Collection") != std::string::npos;
                if (collection_like) {
                    node->is_collection = true;
                    try {
                        for (const auto& element : read_collection(item)) {
                            node->elements.push_back(expand(element, depth + 1));
                        }
                        return node;
                    } catch (const std::runtime_error& error) {
                        if (std::string_view(error.what()).starts_with(
                                "unsupported collection implementation:")) {
                            node->is_collection = false;
                        } else {
                            throw;
                        }
                    }
                }

                for (const auto& field : read_all_fields(item)) {
                    node->fields.push_back({field.name, field.descriptor,
                                            expand(field.value, depth + 1)});
                }
                return node;
            }
        }, current);
    };

    return expand(value, 0);
}
