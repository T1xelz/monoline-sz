// sz_jvm_Runtime: setup and the class list.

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

// One jvm.dll per process, so one layout per process. Installed by the first
// sz_jvm_Runtime from sz_jvm_Options::layout or by sz_jvm_process_layout().
static sz_jvm_Layout sz_jvm_installed_layout{};
static std::once_flag sz_jvm_layout_once;

const sz_jvm_Layout& sz_jvm_active_layout() {
    return sz_jvm_installed_layout;
}

static void sz_jvm_install_layout(const sz_jvm_Options& options) {
    std::call_once(sz_jvm_layout_once, [&options] {
        sz_jvm_installed_layout = options.layout ? *options.layout : sz_jvm_process_layout();
    });
}

std::uintptr_t sz_jvm_narrow_oop(std::uintptr_t address, bool validate_memory) {
    const auto narrow = sz_jvm_load<std::uint32_t>(address, validate_memory);
    return static_cast<std::uintptr_t>(narrow) << sz_jvm_active_layout().narrow_shift;
}

std::string sz_jvm_decode_java_string(std::uintptr_t address, bool validate_memory) {
    if (validate_memory && !address) {
        throw std::runtime_error("cannot decode a null Java String");
    }
    const auto value =
            sz_jvm_narrow_oop(address + sz_jvm_active_layout().string_value, validate_memory);
    const auto coder = sz_jvm_load<std::uint8_t>(address + sz_jvm_active_layout().string_coder,
                                                 validate_memory);
    if (validate_memory && (!value || coder > 1)) {
        throw std::runtime_error("unsupported java.lang.String representation");
    }
    const auto length = sz_jvm_load<std::uint32_t>(value + 12, validate_memory);
    if (validate_memory && (length > 16U * 1024U * 1024U || (coder == 1 && (length & 1U)))) {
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
                              || protection == PAGE_EXECUTE_READWRITE
                              || protection == PAGE_EXECUTE_WRITECOPY;
        if (!readable) {
            return false;
        }
        const auto base = reinterpret_cast<std::uintptr_t>(region.BaseAddress);
        const auto region_end = base + region.RegionSize;
        if (region_end <= address) {
            return false;
        }
        address = std::min(end, region_end);
    }
    return true;
}

static std::uintptr_t sz_jvm_find_system_loader_klass(std::uintptr_t jvm_base,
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
        if (region.Type == MEM_PRIVATE && region.State == MEM_RESERVE && region.AllocationBase
            && next - reinterpret_cast<std::uintptr_t>(region.AllocationBase) == (1ULL << 30)) {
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
                const auto klass_span = std::max({sz_jvm_active_layout().klass_mirror,
                                                  sz_jvm_active_layout().klass_loader_data,
                                                  sz_jvm_active_layout().klass_next})
                                        + 8U;
                const auto usable = available > klass_span ? available - klass_span : 0;
                for (std::size_t offset = 0; offset < usable; offset += sizeof(std::uintptr_t)) {
                    const auto klass = class_space + offset;
                    const auto vtable = sz_jvm_load<std::uintptr_t>(klass);
                    if (vtable < jvm_base || vtable >= image_end
                        || sz_jvm_load<std::int32_t>(klass + 8) <= 0) {
                        continue;
                    }
                    const auto mirror = sz_jvm_load<std::uintptr_t>(
                            klass + sz_jvm_active_layout().klass_mirror);
                    if (!mirror || mirror >= sz_jvm_narrow_address_limit || (mirror & 7U)
                        || !readable(mirror, std::max({sz_jvm_active_layout().mirror_klass,
                                                       sz_jvm_active_layout().mirror_name,
                                                       sz_jvm_active_layout().class_loader_scl})
                                                     + 8U)
                        || sz_jvm_load<std::uintptr_t>(mirror + sz_jvm_active_layout().mirror_klass)
                                   != klass) {
                        continue;
                    }
                    const auto name_reference =
                            sz_jvm_load<std::uint32_t>(mirror + sz_jvm_active_layout().mirror_name);
                    if (!name_reference) {
                        continue;
                    }
                    const auto name = static_cast<std::uintptr_t>(name_reference)
                                      << sz_jvm_active_layout().narrow_shift;
                    if (name >= sz_jvm_narrow_address_limit
                        || !readable(name, std::max(sz_jvm_active_layout().string_value,
                                                    sz_jvm_active_layout().string_coder)
                                                   + 4U)) {
                        continue;
                    }
                    const auto chars =
                            sz_jvm_narrow_oop(name + sz_jvm_active_layout().string_value);
                    const auto coder =
                            sz_jvm_load<std::uint8_t>(name + sz_jvm_active_layout().string_coder);
                    if (!chars || coder > 1 || !readable(chars, 16)) {
                        continue;
                    }
                    const auto length = sz_jvm_load<std::uint32_t>(chars + 12);
                    const auto byte_length = static_cast<std::size_t>(length);
                    if (length > 0x20000 || (coder && (length & 1U)) || byte_length > 0x40000
                        || !readable(chars + 16, byte_length)) {
                        continue;
                    }
                    if (sz_jvm_decode_java_string(name, validate_memory)
                        != "java.lang.ClassLoader") {
                        continue;
                    }
                    const auto bootstrap_loader_data = sz_jvm_load<std::uintptr_t>(
                            klass + sz_jvm_active_layout().klass_loader_data);
                    if (!bootstrap_loader_data
                        || !readable(bootstrap_loader_data, sizeof(std::uintptr_t))
                        || sz_jvm_load<std::uintptr_t>(bootstrap_loader_data) != 0) {
                        continue;
                    }
                    const auto system_loader_ref = sz_jvm_load<std::uint32_t>(
                            mirror + sz_jvm_active_layout().class_loader_scl);
                    if (!system_loader_ref) {
                        continue;
                    }
                    const auto system_loader = static_cast<std::uintptr_t>(system_loader_ref)
                                               << sz_jvm_active_layout().narrow_shift;
                    if (system_loader >= sz_jvm_narrow_address_limit
                        || !readable(system_loader, sz_jvm_active_layout().class_loader_scl + 4)) {
                        continue;
                    }
                    const auto system_loader_data = sz_jvm_load<std::uintptr_t>(
                            system_loader + sz_jvm_active_layout().class_loader_data);
                    if (!system_loader_data
                        || !readable(system_loader_data,
                                     sz_jvm_active_layout().loader_data_classes + 8)
                        || sz_jvm_load<std::uintptr_t>(system_loader_data) != system_loader) {
                        continue;
                    }
                    auto system_klass = sz_jvm_load<std::uintptr_t>(
                            system_loader_data + sz_jvm_active_layout().loader_data_classes);
                    std::unordered_set<std::uintptr_t> seen;
                    while (system_klass && seen.insert(system_klass).second) {
                        if (!readable(system_klass, klass_span)
                            || sz_jvm_load<std::uintptr_t>(
                                       system_klass + sz_jvm_active_layout().klass_loader_data)
                                       != system_loader_data) {
                            break;
                        }
                        const auto candidate_mirror = sz_jvm_load<std::uintptr_t>(
                                system_klass + sz_jvm_active_layout().klass_mirror);
                        if (candidate_mirror && sz_jvm_load<std::int32_t>(system_klass + 8) >= 0
                            && readable(candidate_mirror, sz_jvm_active_layout().mirror_name + 4U)
                            && sz_jvm_load<std::uint32_t>(candidate_mirror
                                                          + sz_jvm_active_layout().mirror_name)
                                       != 0) {
                            return system_klass;
                        }
                        system_klass = sz_jvm_load<std::uintptr_t>(
                                system_klass + sz_jvm_active_layout().klass_next);
                    }
                }
            }
        }
        cursor = next;
    }
    throw std::runtime_error("system java.lang.ClassLoader Klass was not found");
}

const sz_jvm_Layout& sz_jvm_Runtime::layout() const noexcept {
    return sz_jvm_active_layout();
}

bool sz_jvm_Field::is_static() const noexcept {
    return (flags & 8U) != 0;
}

sz_jvm_ObjectRef::operator bool() const noexcept {
    return address != 0;
}

sz_jvm_Runtime::sz_jvm_Runtime() : sz_jvm_Runtime(sz_jvm_Options{}) {}

sz_jvm_Runtime::sz_jvm_Runtime(sz_jvm_Options options)
    : sz_jvm_Runtime(
              [&]() {
                  const auto jvm = reinterpret_cast<std::uintptr_t>(GetModuleHandleW(L"jvm.dll"));
                  if (!jvm) {
                      throw std::runtime_error("jvm.dll is not loaded in this process");
                  }
                  sz_jvm_install_layout(options);
                  return sz_jvm_find_system_loader_klass(jvm, options.validate_memory);
              }(),
              options) {}

sz_jvm_Runtime::sz_jvm_Runtime(std::uintptr_t seed_klass, sz_jvm_Options options)
    : jvm_base_(reinterpret_cast<std::uintptr_t>(GetModuleHandleW(L"jvm.dll"))),
      seed_klass_(seed_klass), loader_data_(0), string_klass_(0), byte_array_klass_(0),
      options_(options) {
    if (!jvm_base_ || !seed_klass_) {
        throw std::invalid_argument("jvm.dll and a live seed Klass are required");
    }
    sz_jvm_install_layout(options_);
    loader_data_ = sz_jvm_load<std::uintptr_t>(
            seed_klass_ + sz_jvm_active_layout().klass_loader_data, options_.validate_memory);
    const auto mirror =
            sz_jvm_load<std::uintptr_t>(seed_klass_ + sz_jvm_active_layout().klass_mirror);
    const auto name = sz_jvm_narrow_oop(mirror + sz_jvm_active_layout().mirror_name);
    string_klass_ = sz_jvm_narrow_oop(name + 8);
    const auto string_value = sz_jvm_narrow_oop(name + sz_jvm_active_layout().string_value);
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
    const auto loader = sz_jvm_load<std::uintptr_t>(loader_data, options_.validate_memory);
    if (sz_jvm_load<std::uintptr_t>(loader_data) != loader) {
        throw std::runtime_error("system ClassLoader and ClassLoaderData disagree");
    }

    const auto head =
            sz_jvm_load<std::uintptr_t>(loader_data + sz_jvm_active_layout().loader_data_classes);
    std::vector<sz_jvm_Class> result;
    std::unordered_set<std::uintptr_t> visited;
    std::vector<std::pair<std::uintptr_t, std::uintptr_t>> arrays;
    const auto class_mirror_klass = sz_jvm_narrow_oop(
            sz_jvm_load<std::uintptr_t>(seed_klass_ + sz_jvm_active_layout().klass_mirror) + 8);
    if (loader >= sz_jvm_narrow_address_limit || (loader & 7U)) {
        throw std::runtime_error("ClassLoader pointer is outside compressed-oop range");
    }
    const auto class_loader_reference =
            static_cast<std::uint32_t>(loader >> sz_jvm_active_layout().narrow_shift);
    for (auto klass = head; klass;) {
        if (!visited.insert(klass).second) {
            throw std::runtime_error("cycle detected in the loaded Klass list");
        }
        const auto owner =
                sz_jvm_load<std::uintptr_t>(klass + sz_jvm_active_layout().klass_loader_data);
        if (owner != loader_data) {
            throw std::runtime_error("Klass belongs to a different ClassLoaderData");
        }
        const auto mirror =
                sz_jvm_load<std::uintptr_t>(klass + sz_jvm_active_layout().klass_mirror);
        if (mirror) {
            if (sz_jvm_narrow_oop(mirror + 8) != class_mirror_klass
                || sz_jvm_load<std::uint32_t>(mirror + sz_jvm_active_layout().mirror_class_loader)
                           != class_loader_reference
                || sz_jvm_load<std::uintptr_t>(mirror + sz_jvm_active_layout().mirror_klass)
                           != klass) {
                throw std::runtime_error("invalid class mirror in system loader list");
            }
            const auto layout = sz_jvm_load<std::int32_t>(klass + 8);
            if (layout < 0) {
                const auto element = sz_jvm_load<std::uintptr_t>(
                        klass + sz_jvm_active_layout().klass_array_element);
                arrays.emplace_back(klass, element);
            } else {
                const auto name_reference =
                        sz_jvm_load<std::uint32_t>(mirror + sz_jvm_active_layout().mirror_name);
                if (name_reference) {
                    const auto name = klass_name(klass);
                    result.push_back({klass, name});
                }
            }
        }
        klass = sz_jvm_load<std::uintptr_t>(klass + sz_jvm_active_layout().klass_next);
    }

    for (const auto& [array_klass, element_klass] : arrays) {
        std::uintptr_t component = element_klass;
        std::size_t dimensions = 1;
        while (std::find_if(arrays.begin(), arrays.end(),
                            [component](const auto& entry) { return entry.first == component; })
               != arrays.end()) {
            const auto found =
                    std::find_if(arrays.begin(), arrays.end(), [component](const auto& entry) {
                        return entry.first == component;
                    });
            component = found->second;
            if (++dimensions > 255) {
                throw std::runtime_error("invalid array class hierarchy");
            }
        }
        const auto name = std::find_if(result.begin(), result.end(), [component](const auto& item) {
            return item.address == component;
        });
        if (name != result.end()) {
            result.push_back({array_klass, std::string(dimensions, '[') + "L" + name->name + ";"});
        }
    }

    const auto current_head =
            sz_jvm_load<std::uintptr_t>(loader_data + sz_jvm_active_layout().loader_data_classes);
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
        if (attempt || now - last_class_refresh_ < std::chrono::seconds(1)) {
            break;
        }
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
