// Live method replacement with a separate Method: docs/live-method-swap.md.

#include <Windows.h>

#include <algorithm>
#include <atomic>
#include <cstdint>
#include <mutex>
#include <stdexcept>
#include <string>
#include <vector>

#include "heap.hpp"
#include "sz/jvm_bridge.hpp"
#include "sz/jvm_layout.hpp"

// shortcut: offsets measured live on jvm.dll 39719e60 (analysis/live_swap/measure.py), not
// discovered by sz_jvm_discover_layout; add discovery when jvm.dll changes.
static constexpr std::uint32_t sz_jvm_const_method_idnum = 0x32;       // u16 method_idnum
static constexpr std::uint32_t sz_jvm_const_method_orig_idnum = 0x34;  // u16 orig_method_idnum
static constexpr std::uint32_t sz_jvm_method_vtable_index = 0x30;      // int _vtable_index
static constexpr std::uint32_t sz_jvm_klass_vtable_length = 0xc;       // int _vtable_len
static constexpr std::uint32_t sz_jvm_klass_vtable = 0x1d8;            // first vtable entry
static constexpr std::uint32_t sz_jvm_pool_cache = 0x40;               // ConstantPoolCache*
static constexpr std::uint32_t sz_jvm_cache_entries = 0x10;  // after {int length; ConstantPool*}
static constexpr std::uint32_t sz_jvm_cache_entry_words = 4;

// One aligned 8-byte store, as the VM itself publishes these pointers.
static void sz_jvm_store_word(std::uintptr_t address, std::uintptr_t value) {
    std::atomic_ref<std::uintptr_t>(*reinterpret_cast<std::uintptr_t*>(address)).store(value);
}

// Swaps `from` for `to` unless the VM wrote the word in between.
static bool sz_jvm_exchange_word(std::uintptr_t address, std::uintptr_t from, std::uintptr_t to) {
    return std::atomic_ref<std::uintptr_t>(*reinterpret_cast<std::uintptr_t*>(address))
            .compare_exchange_strong(from, to);
}

// Copies memory of this process; false where a page is gone, so a scan never faults.
static bool sz_jvm_read_self(std::uintptr_t address, void* out, std::size_t size) {
    SIZE_T done = 0;
    return ReadProcessMemory(GetCurrentProcess(), reinterpret_cast<LPCVOID>(address), out, size,
                             &done)
           && done == size;
}

// Start of the ConstantPoolCache whose entries hold the word at `address`, or 0: a header
// {int length; ConstantPool* pool} before it whose pool points back and whose entries reach it.
static std::uintptr_t sz_jvm_cache_holding(std::uintptr_t address) {
    std::vector<std::uintptr_t> before;

    for (std::size_t window = 0x200000; window >= 0x1000; window /= 8) {
        before.resize(window / 8);

        if (sz_jvm_read_self(address - window, before.data(), window)) {
            break;
        }
        before.clear();
    }
    const auto start = address - before.size() * 8;

    for (std::size_t index = before.size(); index-- > 1;) {
        const auto cache = start + (index - 1) * 8;
        const auto pool = before[index];
        std::uintptr_t back = 0;

        if (pool < 0x10000 || (pool & 7U)
            || !sz_jvm_read_self(pool + sz_jvm_pool_cache, &back, sizeof(back)) || back != cache) {
            continue;
        }
        const auto length = static_cast<std::uint32_t>(before[index - 1]);
        const auto end =
                cache + sz_jvm_cache_entries + 8ULL * sz_jvm_cache_entry_words * (length + 1);
        return address < end ? cache : 0;
    }

    return 0;
}

// Resolved ConstantPoolCache words of every class loader: committed read-write private memory
// is scanned for `from`, and a hit is replaced only inside a cache (sz_jvm_cache_holding).
static std::size_t sz_jvm_replace_in_caches(std::uintptr_t from, std::uintptr_t to) {
    constexpr std::size_t chunk_size = 0x400000;
    std::vector<std::uintptr_t> chunk(chunk_size / 8);
    std::vector<std::uintptr_t> hits;
    MEMORY_BASIC_INFORMATION region{};

    for (std::uintptr_t cursor = 0x10000;
         VirtualQuery(reinterpret_cast<LPCVOID>(cursor), &region, sizeof(region)) != 0;
         cursor = reinterpret_cast<std::uintptr_t>(region.BaseAddress) + region.RegionSize) {
        if (region.State != MEM_COMMIT || region.Type != MEM_PRIVATE
            || region.Protect != PAGE_READWRITE) {
            continue;
        }
        const auto base = reinterpret_cast<std::uintptr_t>(region.BaseAddress);

        for (std::size_t offset = 0; offset < region.RegionSize; offset += chunk_size) {
            const auto size = std::min(chunk_size, region.RegionSize - offset);

            if (!sz_jvm_read_self(base + offset, chunk.data(), size)) {
                continue;
            }
            for (std::size_t index = 0; index < size / 8; ++index) {
                if (chunk[index] == from) {
                    hits.push_back(base + offset + index * 8);
                }
            }
        }
    }
    std::size_t replaced = 0;

    for (const auto hit : hits) {
        if (sz_jvm_cache_holding(hit) && sz_jvm_exchange_word(hit, from, to)) {
            ++replaced;
        }
    }

    return replaced;
}

// Replaces every word equal to `from` among `count` words at `start`.
static std::size_t sz_jvm_replace_words(std::uintptr_t start, std::size_t count,
                                        std::uintptr_t from, std::uintptr_t to) {
    if (!count || !sz_jvm_is_readable(start, count * sizeof(std::uintptr_t))) {
        return 0;
    }
    std::size_t replaced = 0;

    for (std::size_t index = 0; index < count; ++index) {
        const auto address = start + index * sizeof(std::uintptr_t);

        if (sz_jvm_load<std::uintptr_t>(address) == from
            && sz_jvm_exchange_word(address, from, to)) {
            ++replaced;
        }
    }

    return replaced;
}

static bool sz_jvm_derives_from(std::uintptr_t klass, std::uintptr_t ancestor) {
    const auto super = sz_jvm_active_layout().klass_super;

    for (int depth = 0; klass && depth < 64; ++depth) {
        if (klass == ancestor) {
            return true;
        }
        klass = sz_jvm_load<std::uintptr_t>(klass + super);
    }

    return false;
}

// itable after the vtable: {Klass* interface, int offset} entries up to a null interface,
// each offset (from the Klass) leading to one Method* per method of that interface.
static std::size_t sz_jvm_replace_in_itable(std::uintptr_t klass, std::uintptr_t from,
                                            std::uintptr_t to) {
    const auto vtable_length = sz_jvm_load<std::int32_t>(klass + sz_jvm_klass_vtable_length);
    auto entry = klass + sz_jvm_klass_vtable + 8ULL * vtable_length;
    std::size_t replaced = 0;

    for (int index = 0; index < 256 && sz_jvm_is_readable(entry, 16); ++index, entry += 16) {
        const auto interface = sz_jvm_load<std::uintptr_t>(entry);
        const auto method_count = sz_jvm_active_layout().klass_method_count;

        if (!interface || !sz_jvm_is_readable(interface + method_count, 2)) {
            break;
        }
        const auto offset = sz_jvm_load<std::int32_t>(entry + 8);
        replaced += sz_jvm_replace_words(
                klass + offset, sz_jvm_load<std::uint16_t>(interface + method_count), from, to);
    }

    return replaced;
}

std::uintptr_t sz_jvm_Runtime::method_name_symbol(std::uintptr_t method) const {
    const auto& layout_info = sz_jvm_active_layout();
    const auto const_method = sz_jvm_load<std::uintptr_t>(method + layout_info.method_const_method);
    const auto pool =
            sz_jvm_load<std::uintptr_t>(const_method + layout_info.const_method_constants);
    const auto index = decode_method_index(layout_info.method_name_decoder, method);
    return sz_jvm_load<std::uintptr_t>(pool + layout_info.cp_symbols
                                       + index * sizeof(std::uintptr_t));
}

sz_jvm_MethodReplacement sz_jvm_Runtime::replace_method(const sz_jvm_Method& old_method,
                                                        const sz_jvm_Method& replacement) const {
    const std::lock_guard lock(mutex_);
    const auto& layout_info = sz_jvm_active_layout();
    const auto holder = old_method.declaring_class;
    const auto from = old_method.address;
    const auto to = replacement.address;
    const auto label = class_name(holder) + "." + old_method.name + old_method.descriptor;

    if (old_method.descriptor != replacement.descriptor || old_method.flags != replacement.flags
        || old_method.parameter_slots != replacement.parameter_slots) {
        throw std::runtime_error("replacement does not match " + label);
    }
    // The method array is binary-searched by name Symbol*: both must share it.
    const auto name = method_name_symbol(from);

    if (method_name_symbol(to) != name) {
        throw std::runtime_error("replacement of " + label + " has another name Symbol");
    }
    const auto count = sz_jvm_load<std::uint16_t>(holder + layout_info.klass_method_count);
    const auto array = method_array(holder, count);
    const auto old_const = sz_jvm_load<std::uintptr_t>(from + layout_info.method_const_method);
    const auto new_const = sz_jvm_load<std::uintptr_t>(to + layout_info.method_const_method);
    const auto new_pool =
            sz_jvm_load<std::uintptr_t>(new_const + layout_info.const_method_constants);

    // Nothing reaches the replacement yet: make it a method of the holder first.
    sz_jvm_store_word(new_pool + layout_info.cp_holder, holder);
    *reinterpret_cast<std::uint16_t*>(new_const + sz_jvm_const_method_idnum) =
            sz_jvm_load<std::uint16_t>(old_const + sz_jvm_const_method_idnum);
    *reinterpret_cast<std::uint16_t*>(new_const + sz_jvm_const_method_orig_idnum) =
            sz_jvm_load<std::uint16_t>(old_const + sz_jvm_const_method_orig_idnum);
    *reinterpret_cast<std::int32_t*>(to + sz_jvm_method_vtable_index) =
            sz_jvm_load<std::int32_t>(from + sz_jvm_method_vtable_index);

    if (method_name_symbol(to) != name) {
        throw std::runtime_error("the name of " + label + " changed with its idnum");
    }
    if (sz_jvm_replace_words(array + 8, count, from, to) != 1) {
        throw std::runtime_error(label + " is not once in its method array");
    }
    sz_jvm_MethodReplacement result;

    for (const auto& klass : classes_view()) {
        const auto length = sz_jvm_load<std::int32_t>(klass.address + sz_jvm_klass_vtable_length);

        if (length >= 0 && length < 0x10000 && sz_jvm_derives_from(klass.address, holder)) {
            result.vtable_slots +=
                    sz_jvm_replace_words(klass.address + sz_jvm_klass_vtable, length, from, to);
            result.itable_slots += sz_jvm_replace_in_itable(klass.address, from, to);
        }
    }
    result.cache_entries = sz_jvm_replace_in_caches(from, to);
    methods_cache_.erase(holder);
    method_index_.erase(holder);
    return result;
}
