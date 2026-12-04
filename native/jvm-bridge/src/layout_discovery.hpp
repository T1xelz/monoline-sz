#pragma once

// Internal to layout*.cpp: the measuring of the HotSpot layout, split by what is measured.

#include <Windows.h>

#include <algorithm>
#include <array>
#include <cstring>
#include <map>
#include <mutex>
#include <optional>
#include <span>
#include <sstream>
#include <stdexcept>
#include <string>
#include <string_view>
#include <unordered_map>
#include <unordered_set>
#include <utility>
#include <vector>

#include "emulator.hpp"
#include "heap.hpp"
#include "memory.hpp"
#include "sz/jvm_layout.hpp"
#include "sz/jvm_metadata.hpp"

constexpr std::uintptr_t sz_jvm_class_space_size = 1ULL << 30;
constexpr std::size_t sz_jvm_klass_scan = 0x200;
constexpr std::uint32_t sz_jvm_max_vtable_slots = 64;
// Slots measured on the first analysed build; tried first, never trusted.
constexpr std::array<std::uint32_t, 2> sz_jvm_slot_hints{9, 20};
constexpr std::uint32_t sz_jvm_method_slot_hint = 21;
constexpr std::uint32_t sz_jvm_method_scan = 0x80;  // bytes of a Method searched for members
constexpr std::size_t sz_jvm_method_sample_classes = 60;
constexpr std::array<std::uint8_t, 25> sz_jvm_valid_cp_tags{
        0,  1,  3,  4,  5,  6,   7,   8,   9,   10,  11,  12, 15,
        16, 17, 18, 19, 20, 100, 101, 102, 103, 104, 105, 106};

[[noreturn]] void sz_jvm_layout_fail(const std::string& message);

template <typename T>
[[nodiscard]] T sz_jvm_layout_load(std::uintptr_t address) {
    T value{};
    std::memcpy(&value, reinterpret_cast<const void*>(address), sizeof(T));
    return value;
}

[[nodiscard]] bool sz_jvm_is_field_descriptor(std::string_view s);
[[nodiscard]] bool sz_jvm_is_identifier(std::string_view s);
[[nodiscard]] bool sz_jvm_is_method_name(std::string_view s);
[[nodiscard]] bool sz_jvm_is_executable(std::uintptr_t address);
[[nodiscard]] bool sz_jvm_is_utf8_text(std::span<const std::uint8_t> bytes);

struct sz_jvm_CpLayout {
    std::uint32_t tags{};
    std::uint32_t symbols{};
    std::uint32_t header{};
    std::uint32_t utf8_tag{};
};

struct sz_jvm_FieldRecord {
    std::uint32_t stride{};
    std::uint32_t name{};
    std::uint32_t signature{};
    std::uint32_t flags{};
    std::uint32_t offset{};
    std::uint32_t initval{};
};

struct sz_jvm_FieldEntry {
    std::string name;
    std::string signature;
    std::uint16_t flags{};
    std::uint32_t offset{};
};

class sz_jvm_LayoutDiscovery {
public:
    sz_jvm_LayoutDiscovery();

    sz_jvm_Layout run();

private:
    sz_jvm_MemoryMap memory_;
    std::uintptr_t jvm_{};
    std::uintptr_t image_end_{};
    std::uintptr_t vtable_lo_{};
    std::uintptr_t vtable_hi_{};
    std::uintptr_t class_space_{};
    std::vector<std::uintptr_t> klasses_;
    std::unordered_set<std::uintptr_t> klass_set_;
    std::unordered_map<std::uintptr_t, std::uintptr_t> mirror_of_;
    std::uintptr_t class_klass_{};
    sz_jvm_CpLayout cp_{};
    std::uint32_t cp_slot_{};
    std::uint32_t field_slot_{};
    sz_jvm_FieldRecord record_{};
    std::uint32_t shift_{};

    bool in_class_space(std::uintptr_t v) const;

    static std::vector<std::uint32_t> slot_order(std::optional<std::uint32_t> skip = std::nullopt);

    static std::vector<std::uint32_t> method_slot_order();

    std::uintptr_t q(std::uintptr_t k, std::size_t o) const;
    std::int32_t layout_helper(std::uintptr_t k) const;

    // Class space
    void scan_klasses();

    std::pair<std::uint32_t, std::uint32_t> derive_mirror();

    void keep_klasses_with_mirror(const sz_jvm_Layout& layout);

    std::pair<std::uint32_t, std::uintptr_t> derive_narrow_shift(const sz_jvm_Layout&);

    // Root of every chain, or nullopt on a cycle.
    std::optional<std::unordered_map<std::uintptr_t, std::size_t>>
    chain_roots(std::uint32_t o) const;

    bool values_are_klasses(std::uint32_t o) const;

    std::uint32_t derive_super();

    void derive_loader_lists(sz_jvm_Layout& layout);

    std::uint32_t derive_array_element(const sz_jvm_Layout& layout);

    // Constant pool
    std::optional<std::string> symbol(std::uintptr_t pool, std::uint32_t index,
                                      const sz_jvm_CpLayout& cp);

    bool symbols_ok(std::uintptr_t pool, std::uint32_t base, std::uint32_t header,
                    const std::vector<std::uint32_t>& indexes);

    std::optional<sz_jvm_CpLayout> cp_layout(std::uintptr_t pool);

    std::uintptr_t vtable_entry(std::uintptr_t klass, std::uint32_t slot);

    struct PoolHit {
        std::uint32_t slot;
        std::uintptr_t pool;
        std::uint32_t holder;
        sz_jvm_CpLayout cp;
    };

    std::optional<std::tuple<std::uintptr_t, std::uint32_t, sz_jvm_CpLayout>>
    pool_in(const sz_jvm_Registers& registers, std::uintptr_t klass);

    PoolHit find_constant_pool(std::uintptr_t klass);

    std::optional<std::uintptr_t> pool_of(std::uintptr_t klass);

    // Field array
    std::pair<std::uint32_t, std::uintptr_t>
    find_field_array(std::uintptr_t klass, std::uintptr_t pool,
                     const std::vector<std::uint32_t>& slots, bool search);

    std::vector<std::uint16_t> array_words(std::uintptr_t array);

    std::pair<sz_jvm_FieldRecord, std::vector<sz_jvm_FieldEntry>>
    derive_field_record(std::uintptr_t array, std::uintptr_t pool);

    std::optional<std::vector<sz_jvm_FieldEntry>> fields_of(std::uintptr_t klass);

    std::uint32_t confirm_field_count(std::size_t class_count);

    // Strings and class loader
    std::uintptr_t derive_string_klass(const sz_jvm_Layout& layout);

    std::optional<std::string> java_string(std::uintptr_t object, const sz_jvm_Layout& layout);

    std::vector<sz_jvm_FieldEntry> class_loader_fields(const sz_jvm_Layout& layout);

    std::uint32_t derive_loader_data_field(const sz_jvm_Layout& layout);

    // Methods
    struct MethodArray {
        std::uintptr_t array{};
        std::uint32_t const_method{};
        std::uint32_t constants{};
    };

    // Array<Method*> of `pool`'s holder: u32 length, padding, then Method*.
    // Every Method shares one C++ vtable in jvm.dll and reaches `pool` through
    // Method -> ConstMethod -> ConstantPool. `known` fixes the two offsets.
    std::optional<MethodArray> method_array_in(const sz_jvm_Registers& registers,
                                               std::uintptr_t pool,
                                               std::optional<MethodArray> known);

    std::optional<std::pair<std::uint32_t, MethodArray>>
    find_method_array(std::uintptr_t klass, std::uintptr_t pool,
                      const std::vector<std::uint32_t>& slots, std::optional<MethodArray> known);

    std::vector<std::uintptr_t> methods_of(std::uintptr_t array);

    std::uintptr_t pool_symbol_address(std::uintptr_t pool, std::uint32_t index);

    // Decoded u16 constant-pool indexes of `methods` from the jvm.dll function
    // at `decoder`, or nullopt if any run fails or yields a non-Utf8 index.
    std::optional<std::vector<std::uint16_t>>
    decode_all(std::uintptr_t decoder, std::uintptr_t pool,
               const std::vector<std::uintptr_t>& methods);

    struct Decoders {
        std::uint32_t slot{};
        std::uintptr_t name{};
        std::uintptr_t signature{};
        std::vector<std::string> names;
        std::vector<std::string> signatures;
    };

    // print_value_on(outputStream*) prints a Method's name and signature; the
    // protector routes both through decoder functions that take the Method*.
    // Trace the Method's virtual methods for direct calls with RCX = Method*,
    // then keep the callees whose results decode to all method names
    // (identifiers, ordered by Symbol* as HotSpot sorts them) or all method
    // descriptors.
    Decoders find_decoders(std::uintptr_t pool, const std::vector<std::uintptr_t>& methods);

    void derive_methods(sz_jvm_Layout& layout, std::uintptr_t class_pool);

    void derive_entries(sz_jvm_Layout& layout, const std::vector<std::uintptr_t>& sampled);

    std::uint32_t derive_method_count(const sz_jvm_Layout& layout, std::size_t class_count);
};
