// Measures the protected HotSpot layout in the current process.
// Mirrors sza/jvm_layout.py step by step; keep both in sync.

#include "sz/jvm_layout.hpp"
#include "sz/jvm_metadata.hpp"
#include "emulator.hpp"
#include "memory.hpp"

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

namespace {

constexpr std::uintptr_t class_space_size = 1ULL << 30;
constexpr std::uintptr_t narrow_limit = 1ULL << 35;
constexpr std::size_t klass_scan = 0x200;
constexpr std::uint32_t max_vtable_slots = 64;
// Slots measured on the first analysed build; tried first, never trusted.
constexpr std::array<std::uint32_t, 2> slot_hints{9, 20};
constexpr std::uint32_t method_slot_hint = 21;
constexpr std::uint32_t method_scan = 0x80;       // bytes of a Method searched for members
constexpr std::size_t method_sample_classes = 60;
constexpr std::array<std::uint8_t, 25> valid_tags{
    0, 1, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 15, 16, 17, 18, 19, 20,
    100, 101, 102, 103, 104, 105, 106};

[[noreturn]] void fail(const std::string& message) {
    throw std::runtime_error("jvm layout: " + message);
}

template <typename T>
T raw_load(std::uintptr_t address) {
    T value{};
    std::memcpy(&value, reinterpret_cast<const void*>(address), sizeof(T));
    return value;
}

bool is_field_descriptor(std::string_view s) {
    std::size_t i = 0;
    while (i < s.size() && s[i] == '[' && i < 255) ++i;
    if (i >= s.size()) return false;
    const auto rest = s.substr(i);
    if (rest.size() == 1) return std::string_view("BCDFIJSZ").find(rest[0]) != std::string_view::npos;
    if (rest.size() < 3 || rest.front() != 'L' || rest.back() != ';') return false;
    const auto body = rest.substr(1, rest.size() - 2);
    return body.find_first_of(std::string_view(".;[\0", 4)) == std::string_view::npos;
}

bool is_identifier(std::string_view s) {
    return !s.empty() && s.find_first_of(std::string_view(".;[/<>\0", 7)) == std::string_view::npos;
}

bool is_method_name(std::string_view s) {
    return s == "<init>" || s == "<clinit>" || is_identifier(s);
}

bool executable(std::uintptr_t address) {
    if (address < 0x10000 || address >= (1ULL << 47)) return false;
    MEMORY_BASIC_INFORMATION info{};
    if (!VirtualQuery(reinterpret_cast<const void*>(address), &info, sizeof(info))) return false;
    return info.State == MEM_COMMIT && !(info.Protect & (PAGE_GUARD | PAGE_NOACCESS))
        && (info.Protect & (PAGE_EXECUTE | PAGE_EXECUTE_READ | PAGE_EXECUTE_READWRITE
                            | PAGE_EXECUTE_WRITECOPY));
}

bool valid_utf8_text(std::span<const std::uint8_t> bytes) {
    for (std::size_t i = 0; i < bytes.size();) {
        const auto c = bytes[i];
        std::size_t extra = 0;
        if (c < 0x20) return false;
        if (c < 0x80) extra = 0;
        else if ((c & 0xe0) == 0xc0) extra = 1;
        else if ((c & 0xf0) == 0xe0) extra = 2;
        else if ((c & 0xf8) == 0xf0) extra = 3;
        else return false;
        for (std::size_t k = 1; k <= extra; ++k) {
            if (i + k >= bytes.size() || (bytes[i + k] & 0xc0) != 0x80) return false;
        }
        i += extra + 1;
    }
    return true;
}

struct CpLayout {
    std::uint32_t tags{};
    std::uint32_t symbols{};
    std::uint32_t header{};
    std::uint32_t utf8_tag{};
};

struct FieldRecord {
    std::uint32_t stride{};
    std::uint32_t name{};
    std::uint32_t signature{};
    std::uint32_t flags{};
    std::uint32_t offset{};
    std::uint32_t initval{};
};

struct FieldEntry {
    std::string name;
    std::string signature;
    std::uint16_t flags{};
    std::uint32_t offset{};
};

class Discovery {
public:
    Discovery() {
        jvm_ = reinterpret_cast<std::uintptr_t>(GetModuleHandleW(L"jvm.dll"));
        if (!jvm_) fail("jvm.dll is not loaded in this process");
        const auto* dos = reinterpret_cast<const IMAGE_DOS_HEADER*>(jvm_);
        const auto* nt = reinterpret_cast<const IMAGE_NT_HEADERS64*>(jvm_ + dos->e_lfanew);
        if (dos->e_magic != IMAGE_DOS_SIGNATURE || nt->Signature != IMAGE_NT_SIGNATURE) {
            fail("jvm.dll has an invalid PE header");
        }
        image_end_ = jvm_ + nt->OptionalHeader.SizeOfImage;
        const auto* section = IMAGE_FIRST_SECTION(nt);
        for (unsigned i = 0; i < nt->FileHeader.NumberOfSections; ++i, ++section) {
            if (std::memcmp(section->Name, ".rdata", 6) == 0) {
                vtable_lo_ = jvm_ + section->VirtualAddress;
                vtable_hi_ = vtable_lo_ + section->Misc.VirtualSize;
            }
        }
        if (!vtable_lo_) fail("jvm.dll has no .rdata section");
    }

    sz_jvm_Layout run() {
        sz_jvm_Layout L{};
        scan_klasses();
        std::tie(L.klass_mirror, L.mirror_klass) = derive_mirror();
        keep_klasses_with_mirror(L);
        std::tie(L.narrow_shift, class_klass_) = derive_narrow_shift(L);
        L.klass_super = derive_super();
        derive_loader_lists(L);
        L.klass_array_element = derive_array_element(L);

        const auto [cp_slot, pool, holder, cp] = find_constant_pool(class_klass_);
        L.slot_constant_pool = cp_slot;
        L.cp_holder = holder;
        L.cp_tags = cp.tags;
        L.cp_symbols = cp.symbols;
        L.symbol_header = cp.header;
        L.cp_utf8_tag = cp.utf8_tag;
        cp_ = cp;
        cp_slot_ = cp_slot;

        const auto [field_slot, array] = find_field_array(class_klass_, pool, slot_order(cp_slot), true);
        L.slot_field_array = field_slot;
        field_slot_ = field_slot;
        const auto [record, class_fields] = derive_field_record(array, pool);
        record_ = record;
        L.field_stride = record.stride;
        L.field_name = record.name;
        L.field_signature = record.signature;
        L.field_flags = record.flags;
        L.field_offset = record.offset;
        L.field_initval = record.initval;
        L.klass_field_count = confirm_field_count(class_fields.size());

        const auto offset_of = [&](const std::vector<FieldEntry>& entries, std::string_view name) {
            const auto found = std::find_if(entries.begin(), entries.end(),
                                            [&](const auto& e) { return e.name == name; });
            if (found == entries.end()) fail("field " + std::string(name) + " not found");
            return found->offset;
        };
        L.mirror_name = offset_of(class_fields, "name");
        L.mirror_class_loader = offset_of(class_fields, "classLoader");

        const auto string_klass = derive_string_klass(L);
        const auto string_fields = fields_of(string_klass);
        if (!string_fields) fail("java.lang.String fields could not be read");
        L.string_value = offset_of(*string_fields, "value");
        L.string_coder = offset_of(*string_fields, "coder");

        const auto loader_fields = class_loader_fields(L);
        L.class_loader_scl = offset_of(loader_fields, "scl");
        L.class_loader_data = derive_loader_data_field(L);

        derive_methods(L, pool);
        return L;
    }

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
    CpLayout cp_{};
    std::uint32_t cp_slot_{};
    std::uint32_t field_slot_{};
    FieldRecord record_{};
    std::uint32_t shift_{};

    bool in_class_space(std::uintptr_t v) const {
        return v >= class_space_ && v < class_space_ + class_space_size;
    }

    static std::vector<std::uint32_t> slot_order(std::optional<std::uint32_t> skip = std::nullopt) {
        std::vector<std::uint32_t> order(slot_hints.begin(), slot_hints.end());
        for (std::uint32_t s = 0; s < max_vtable_slots; ++s) {
            if (std::find(slot_hints.begin(), slot_hints.end(), s) == slot_hints.end()) order.push_back(s);
        }
        if (skip) order.erase(std::remove(order.begin(), order.end(), *skip), order.end());
        return order;
    }

    static std::vector<std::uint32_t> method_slot_order() {
        std::vector<std::uint32_t> order{method_slot_hint};
        for (std::uint32_t s = 0; s < max_vtable_slots; ++s) if (s != method_slot_hint) order.push_back(s);
        return order;
    }

    std::uintptr_t q(std::uintptr_t k, std::size_t o) const { return raw_load<std::uintptr_t>(k + o); }
    std::int32_t layout_helper(std::uintptr_t k) const { return raw_load<std::int32_t>(k + 8); }

    // -- class space ------------------------------------------------------------
    void scan_klasses() {
        for (std::uintptr_t cursor = 0x10000; cursor < narrow_limit;) {
            MEMORY_BASIC_INFORMATION region{};
            if (!VirtualQuery(reinterpret_cast<const void*>(cursor), &region, sizeof(region))) break;
            const auto base = reinterpret_cast<std::uintptr_t>(region.BaseAddress);
            const auto next = base + region.RegionSize;
            if (next <= cursor) break;
            const auto alloc = reinterpret_cast<std::uintptr_t>(region.AllocationBase);
            if (region.Type == MEM_PRIVATE && region.State == MEM_RESERVE && alloc
                && next - alloc == class_space_size) {
                class_space_ = alloc;
                for (std::uintptr_t address = alloc; address < base;) {
                    MEMORY_BASIC_INFORMATION part{};
                    if (!VirtualQuery(reinterpret_cast<const void*>(address), &part, sizeof(part))
                        || part.State != MEM_COMMIT || !memory_.readable(address, part.RegionSize)) {
                        break;
                    }
                    const auto end = address + part.RegionSize;
                    for (auto k = address; k + klass_scan <= end; k += 8) {
                        const auto vtable = raw_load<std::uintptr_t>(k);
                        if (vtable < vtable_lo_ || vtable >= vtable_hi_) continue;
                        const auto lh = raw_load<std::int32_t>(k + 8);
                        if (lh != 0 && lh < (1 << 20)) klasses_.push_back(k);
                    }
                    address = end;
                }
            }
            cursor = next;
        }
        if (klasses_.empty()) fail("no Klass candidates in the compressed class space");
        klass_set_.insert(klasses_.begin(), klasses_.end());
    }

    std::pair<std::uint32_t, std::uint32_t> derive_mirror() {
        std::map<std::pair<std::uint32_t, std::uint32_t>, std::size_t> votes;
        const auto step = std::max<std::size_t>(1, klasses_.size() / 400);
        std::size_t sampled = 0;
        for (std::size_t i = 0; i < klasses_.size(); i += step, ++sampled) {
            const auto k = klasses_[i];
            for (std::uint32_t o = 0x10; o < klass_scan; o += 8) {
                const auto m = q(k, o);
                if (!m || (m & 7) || m >= narrow_limit || in_class_space(m)) continue;
                if (!memory_.readable(m, 0x100)) continue;
                for (std::uint32_t mo = 8; mo < 0x100; mo += 8) {
                    if (q(m, mo) == k) ++votes[{o, mo}];
                }
            }
        }
        if (votes.empty()) fail("Klass/mirror back-pointer pair not found");
        const auto best = std::max_element(votes.begin(), votes.end(),
                                           [](const auto& a, const auto& b) { return a.second < b.second; });
        if (best->second < sampled * 95 / 100) fail("Klass/mirror pair is ambiguous");
        return best->first;
    }

    void keep_klasses_with_mirror(const sz_jvm_Layout& L) {
        std::vector<std::uintptr_t> kept;
        for (const auto k : klasses_) {
            const auto m = q(k, L.klass_mirror);
            if (!m || (m & 7) || m >= narrow_limit) continue;
            if (memory_.load<std::uintptr_t>(m + L.mirror_klass) == k) {
                kept.push_back(k);
                mirror_of_[k] = m;
            }
        }
        klasses_ = std::move(kept);
        klass_set_ = {klasses_.begin(), klasses_.end()};
    }

    std::pair<std::uint32_t, std::uintptr_t> derive_narrow_shift(const sz_jvm_Layout&) {
        for (const std::uint32_t shift : {3U, 0U, 4U}) {
            std::map<std::uintptr_t, std::size_t> seen;
            bool ok = true;
            for (std::size_t i = 0; i < klasses_.size() && i < 200; ++i) {
                const auto v = static_cast<std::uintptr_t>(raw_load<std::uint32_t>(mirror_of_[klasses_[i]] + 8)) << shift;
                if (!klass_set_.contains(v)) { ok = false; break; }
                ++seen[v];
            }
            if (ok && !seen.empty() && seen.size() <= 4) {
                shift_ = shift;
                const auto best = std::max_element(seen.begin(), seen.end(),
                                                   [](const auto& a, const auto& b) { return a.second < b.second; });
                return {shift, best->first};
            }
        }
        fail("compressed klass encoding is not zero-based with a known shift");
    }

    // Root of every chain, or nullopt on a cycle.
    std::optional<std::unordered_map<std::uintptr_t, std::size_t>> chain_roots(std::uint32_t o) const {
        std::unordered_map<std::uintptr_t, std::uintptr_t> root;
        root.reserve(klasses_.size());
        std::vector<std::uintptr_t> path;
        std::unordered_set<std::uintptr_t> on_path;
        for (const auto k : klasses_) {
            path.clear();
            on_path.clear();
            auto current = k;
            while (!root.contains(current)) {
                if (!on_path.insert(current).second) return std::nullopt;
                path.push_back(current);
                const auto next = q(current, o);
                if (!next) { root[current] = current; break; }
                current = next;
            }
            const auto end = root[current];
            for (const auto node : path) root[node] = end;
        }
        std::unordered_map<std::uintptr_t, std::size_t> counts;
        for (const auto k : klasses_) ++counts[root[k]];
        return counts;
    }

    bool values_are_klasses(std::uint32_t o) const {
        for (const auto k : klasses_) {
            const auto v = q(k, o);
            if (v == k || (v && !klass_set_.contains(v))) return false;
        }
        return true;
    }

    std::uint32_t derive_super() {
        std::vector<std::uint32_t> found;
        for (std::uint32_t o = 0x10; o < klass_scan; o += 8) {
            if (!values_are_klasses(o)) continue;
            const auto roots = chain_roots(o);
            if (roots && roots->size() == 1) found.push_back(o);
        }
        if (found.size() != 1) fail("superclass offset is ambiguous");
        return found.front();
    }

    void derive_loader_lists(sz_jvm_Layout& L) {
        std::vector<std::uint32_t> loader_offsets;
        for (std::uint32_t o = 0x10; o < klass_scan; o += 8) {
            std::unordered_set<std::uintptr_t> values;
            bool ok = true;
            for (const auto k : klasses_) {
                const auto v = q(k, o);
                if (!v || (v & 7) || in_class_space(v) || klass_set_.contains(v)) { ok = false; break; }
                values.insert(v);
                if (values.size() > 2000) { ok = false; break; }
            }
            if (ok && values.size() != klasses_.size()) loader_offsets.push_back(o);
        }
        std::vector<std::uint32_t> link_offsets;
        for (std::uint32_t o = 0x08; o < klass_scan; o += 8) {
            if (!values_are_klasses(o)) continue;
            std::unordered_set<std::uintptr_t> targets;
            for (const auto k : klasses_) if (const auto v = q(k, o)) targets.insert(v);
            if (targets.size() * 10 >= (klasses_.size() > 50 ? klasses_.size() - 50 : 0) * 9) {
                link_offsets.push_back(o);
            }
        }
        std::vector<std::array<std::uint32_t, 3>> results;
        for (const auto lo : loader_offsets) {
            std::unordered_map<std::uintptr_t, std::unordered_set<std::uintptr_t>> members;
            for (const auto k : klasses_) members[q(k, lo)].insert(k);
            const auto largest = std::max_element(members.begin(), members.end(),
                [](const auto& a, const auto& b) { return a.second.size() < b.second.size(); })->first;
            if (!memory_.readable(largest, 0x100)) continue;
            const auto& group = members[largest];
            for (const auto no : link_offsets) {
                for (std::uint32_t co = 0; co < 0x100; co += 8) {
                    const auto head = q(largest, co);
                    if (!group.contains(head)) continue;
                    std::unordered_set<std::uintptr_t> chain;
                    for (auto c = head; c && klass_set_.contains(c) && chain.insert(c).second;) c = q(c, no);
                    if (chain == group) results.push_back({lo, no, co});
                }
            }
        }
        if (results.size() != 1) {
            std::ostringstream message;
            message << "class list layout is ambiguous (" << results.size()
                    << " candidates across " << klasses_.size() << " Klass objects)";
            for (std::size_t index = 0; index < results.size() && index < 32; ++index) {
                message << " [loader=0x" << std::hex << results[index][0]
                        << ", next=0x" << results[index][1]
                        << ", classes=0x" << results[index][2] << std::dec << "]";
            }
            message << "; loader offsets=" << loader_offsets.size() << "{";
            for (std::size_t index = 0; index < loader_offsets.size() && index < 32; ++index) {
                if (index) message << ",";
                message << "0x" << std::hex << loader_offsets[index] << std::dec;
            }
            message << "}; link offsets=" << link_offsets.size() << "{";
            for (std::size_t index = 0; index < link_offsets.size() && index < 32; ++index) {
                if (index) message << ",";
                message << "0x" << std::hex << link_offsets[index] << std::dec;
            }
            message << "}; largest loader groups={";
            for (std::size_t index = 0; index < loader_offsets.size() && index < 24; ++index) {
                std::unordered_map<std::uintptr_t, std::size_t> group_sizes;
                for (const auto klass : klasses_) ++group_sizes[q(klass, loader_offsets[index])];
                const auto largest = std::max_element(group_sizes.begin(), group_sizes.end(),
                    [](const auto& left, const auto& right) {
                        return left.second < right.second;
                    });
                if (index) message << ",";
                message << "0x" << std::hex << loader_offsets[index] << std::dec
                        << ":" << largest->second;
            }
            message << "}";
            fail(message.str());
        }
        L.klass_loader_data = results[0][0];
        L.klass_next = results[0][1];
        L.loader_data_classes = results[0][2];
    }

    std::uint32_t derive_array_element(const sz_jvm_Layout& L) {
        std::vector<std::uintptr_t> arrays;
        for (const auto k : klasses_) {
            if (((static_cast<std::uint32_t>(layout_helper(k)) >> 30) & 3U) == 2U) arrays.push_back(k);
        }
        if (arrays.empty()) fail("no object-array Klass is loaded");
        const std::unordered_set<std::uintptr_t> array_set(arrays.begin(), arrays.end());
        std::vector<std::pair<std::uint32_t, std::size_t>> candidates;
        for (std::uint32_t o = 0x10; o < klass_scan; o += 8) {
            if (o == L.klass_super || o == L.klass_next) continue;
            std::size_t nested = 0;
            bool ok = true;
            for (const auto k : arrays) {
                const auto v = q(k, o);
                if (v == k || !klass_set_.contains(v)) { ok = false; break; }
                nested += array_set.contains(v);
            }
            if (ok) candidates.emplace_back(o, nested);
        }
        // ObjArrayKlass keeps the element and the bottom class; only the
        // element can itself be an array.
        std::vector<std::uint32_t> nested;
        for (const auto& [o, n] : candidates) if (n) nested.push_back(o);
        if (nested.size() == 1) return nested.front();
        if (nested.empty() && !candidates.empty()) return candidates.front().first;
        fail("array element offset is ambiguous");
    }

    // -- constant pool ----------------------------------------------------------
    std::optional<std::string> symbol(std::uintptr_t pool, std::uint32_t index, const CpLayout& cp) {
        const auto tags = memory_.load<std::uintptr_t>(pool + cp.tags);
        if (!tags) return std::nullopt;
        const auto count = memory_.load<std::uint32_t>(*tags);
        if (!count || index == 0 || index >= *count) return std::nullopt;
        if (memory_.load<std::uint8_t>(*tags + 4 + index) != cp.utf8_tag) return std::nullopt;
        const auto entry = memory_.load<std::uintptr_t>(pool + cp.symbols + 8ULL * index);
        if (!entry) return std::nullopt;
        const auto address = *entry & ~std::uintptr_t{1};
        const auto length = memory_.load<std::uint16_t>(address);
        if (!length || !memory_.readable(address + cp.header, *length)) return std::nullopt;
        return std::string(reinterpret_cast<const char*>(address + cp.header), *length);
    }

    bool symbols_ok(std::uintptr_t pool, std::uint32_t base, std::uint32_t header,
                    const std::vector<std::uint32_t>& indexes) {
        for (const auto index : indexes) {
            const auto entry = memory_.load<std::uintptr_t>(pool + base + 8ULL * index);
            if (!entry) return false;
            const auto address = *entry & ~std::uintptr_t{1};
            const auto length = memory_.load<std::uint16_t>(address);
            if (!length) return false;
            if (!*length) continue;
            const auto* text = static_cast<const std::uint8_t*>(memory_.view(address + header, *length));
            if (!text || !valid_utf8_text({text, *length})) return false;
        }
        return true;
    }

    std::optional<CpLayout> cp_layout(std::uintptr_t pool) {
        if (!memory_.readable(pool, 0x100)) return std::nullopt;
        for (std::uint32_t t = 0; t < 0x100; t += 8) {
            const auto tags = q(pool, t);
            if (!tags || (tags & 7)) continue;
            const auto length = memory_.load<std::uint32_t>(tags);
            if (!length || *length < 2 || *length > 0x10000) continue;
            const auto* body = static_cast<const std::uint8_t*>(memory_.view(tags + 4, *length));
            if (!body || body[0] != 0) continue;
            std::array<std::size_t, 256> counts{};
            bool ok = true;
            for (std::uint32_t i = 0; i < *length; ++i) {
                if (std::find(valid_tags.begin(), valid_tags.end(), body[i]) == valid_tags.end()) { ok = false; break; }
                if (i) ++counts[body[i]];
            }
            if (!ok) continue;
            // The protector permutes tag values: the Utf8 tag is the one whose
            // entries are Symbols.
            for (int pick = 0; pick < 4; ++pick) {
                const auto tag = static_cast<std::uint32_t>(
                    std::max_element(counts.begin(), counts.end()) - counts.begin());
                if (!counts[tag]) break;
                counts[tag] = 0;
                std::vector<std::uint32_t> utf8;
                for (std::uint32_t i = 0; i < *length && utf8.size() < 16; ++i) {
                    if (body[i] == tag) utf8.push_back(i);
                }
                for (std::uint32_t s = 0x28; s < 0x100; s += 8) {
                    for (const std::uint32_t hs : {6U, 8U, 4U}) {
                        if (symbols_ok(pool, s, hs, utf8)) return CpLayout{t, s, hs, tag};
                    }
                }
            }
        }
        return std::nullopt;
    }

    std::uintptr_t vtable_entry(std::uintptr_t klass, std::uint32_t slot) {
        const auto entry = memory_.load<std::uintptr_t>(q(klass, 0) + 8ULL * slot);
        return entry && *entry >= jvm_ && *entry < image_end_ ? *entry : 0;
    }

    struct PoolHit {
        std::uint32_t slot;
        std::uintptr_t pool;
        std::uint32_t holder;
        CpLayout cp;
    };

    std::optional<std::tuple<std::uintptr_t, std::uint32_t, CpLayout>> pool_in(
        const sz_jvm_Registers& registers, std::uintptr_t klass) {
        for (const auto v : registers) {
            if (!v || v == klass || (v & 7) || v < narrow_limit || in_class_space(v)) continue;
            if (!memory_.readable(v, 0x60)) continue;
            for (std::uint32_t h = 0; h < 0x60; h += 8) {
                if (q(v, h) != klass) continue;
                if (const auto cp = cp_layout(v)) return std::tuple{v, h, *cp};
            }
        }
        return std::nullopt;
    }

    PoolHit find_constant_pool(std::uintptr_t klass) {
        for (const auto slot : slot_order()) {
            const auto entry = vtable_entry(klass, slot);
            if (!entry) continue;
            std::optional<std::tuple<std::uintptr_t, std::uint32_t, CpLayout>> hit;
            const auto found = sz_jvm_emulate_until(entry, klass, 0,
                [&](const sz_jvm_Registers& r) -> std::optional<std::uintptr_t> {
                    if (auto h = pool_in(r, klass)) { hit = h; return std::get<0>(*h); }
                    return std::nullopt;
                }, slot == slot_hints[0]);
            if (found && hit) {
                const auto& [pool, holder, cp] = *hit;
                return {slot, pool, holder, cp};
            }
        }
        fail("no Klass virtual method yields a constant pool");
    }

    std::optional<std::uintptr_t> pool_of(std::uintptr_t klass) {
        const auto entry = vtable_entry(klass, cp_slot_);
        if (!entry) return std::nullopt;
        return sz_jvm_emulate_until(entry, klass, 0,
            [&](const sz_jvm_Registers& r) -> std::optional<std::uintptr_t> {
                for (const auto v : r) {
                    if (!v || v == klass || (v & 7) || v < narrow_limit || in_class_space(v)) continue;
                    if (memory_.load<std::uintptr_t>(v + 0) && memory_.readable(v, 0x60)) {
                        for (std::uint32_t h = 0; h < 0x60; h += 8) {
                            if (q(v, h) == klass && cp_layout(v)) return v;
                        }
                    }
                }
                return std::nullopt;
            });
    }

    // -- field array ------------------------------------------------------------
    std::pair<std::uint32_t, std::uintptr_t> find_field_array(
        std::uintptr_t klass, std::uintptr_t pool, const std::vector<std::uint32_t>& slots,
        bool search) {
        const auto stop = [&](const sz_jvm_Registers& registers) -> std::optional<std::uintptr_t> {
            for (const auto v : registers) {
                if (!v || (v & 1) || v < 0x10000 || in_class_space(v)) continue;
                if (!memory_.readable(v, 4 + 2 * 12)) continue;
                const auto length = raw_load<std::uint32_t>(v);
                if (length < 6 || length > 0x40000) continue;
                bool name = false, type = false, offset = false;
                for (std::uint32_t i = 0; i < std::min<std::uint32_t>(10, length); ++i) {
                    const auto w = raw_load<std::uint16_t>(v + 4 + 2 * i);
                    if ((w & 3U) == 1U && (w >> 2) >= 12) offset = true;
                    if (!w) continue;
                    if (const auto s = symbol(pool, w, cp_)) {
                        if (is_field_descriptor(*s)) type = true;
                        else if (is_identifier(*s)) name = true;
                    }
                }
                if (name && type && offset) return v;
            }
            return std::nullopt;
        };
        for (const auto slot : slots) {
            const auto entry = vtable_entry(klass, slot);
            if (!entry) continue;
            // During discovery (search) the right slot and thread are unknown,
            // so try every thread environment; the field-array helper reads
            // GS-relative state that only a real JavaThread's TEB satisfies, and
            // the TEB cached from constant-pool discovery need not be one. The
            // per-class fast path (search == false) reuses the cached TEB.
            if (const auto array = sz_jvm_emulate_until(entry, klass, 0, stop, search)) {
                return {slot, *array};
            }
        }
        fail("no Klass virtual method yields a field array");
    }

    std::vector<std::uint16_t> array_words(std::uintptr_t array) {
        const auto length = raw_load<std::uint32_t>(array);
        if (!memory_.readable(array + 4, 2ULL * length)) fail("field array is unreadable");
        std::vector<std::uint16_t> words(length);
        std::memcpy(words.data(), reinterpret_cast<const void*>(array + 4), 2ULL * length);
        return words;
    }

    std::pair<FieldRecord, std::vector<FieldEntry>> derive_field_record(std::uintptr_t array,
                                                                        std::uintptr_t pool) {
        const auto words = array_words(array);
        const auto length = static_cast<std::uint32_t>(words.size());
        struct Expected { std::string_view name; std::uint16_t flags; };
        constexpr std::array<Expected, 2> known{{{"name", 0x0082}, {"classLoader", 0x0012}}};
        for (std::uint32_t stride = 6; stride <= 12; ++stride) {
            for (std::uint32_t np = 0; np < stride; ++np) {
                for (std::uint32_t sp = 0; sp < stride; ++sp) {
                    if (sp == np) continue;
                    std::vector<std::pair<std::uint32_t, FieldEntry>> records;
                    for (std::uint32_t start = 0; start + stride <= length; start += stride) {
                        const auto n = symbol(pool, words[start + np], cp_);
                        const auto s = symbol(pool, words[start + sp], cp_);
                        if (!n || !s || !is_identifier(*n) || !is_field_descriptor(*s)) break;
                        records.push_back({start, FieldEntry{*n, *s, 0, 0}});
                    }
                    // Java fields come first; VM-injected fields and generic
                    // signature indexes follow them in the same array.
                    if (records.size() < known.size() || records.size() * stride > length) continue;
                    const auto start_of = [&](std::string_view name) -> std::optional<std::uint32_t> {
                        for (const auto& [st, e] : records) if (e.name == name) return st;
                        return std::nullopt;
                    };
                    if (!start_of("name") || !start_of("classLoader")) continue;
                    std::vector<std::uint32_t> flag_pos, offset_pos;
                    for (std::uint32_t p = 0; p < stride; ++p) {
                        if (std::all_of(known.begin(), known.end(), [&](const auto& e) {
                                return (words[*start_of(e.name) + p] & 0xff) == (e.flags & 0xff);
                            })) {
                            flag_pos.push_back(p);
                        }
                        if (std::all_of(records.begin(), records.end(), [&](const auto& r) {
                                const auto w = words[r.first + p];
                                return (w & 3U) == 1U && (w >> 2) >= 12;
                            })) {
                            offset_pos.push_back(p);
                        }
                    }
                    if (flag_pos.size() != 1 || offset_pos.size() != 1) continue;
                    std::vector<std::uint32_t> initval;
                    for (std::uint32_t p = 0; p < stride; ++p) {
                        if (p == np || p == sp || p == flag_pos[0] || p == offset_pos[0]) continue;
                        bool any = false, ok = true;
                        for (const auto& [st, e] : records) {
                            const auto v = words[st + p];
                            const auto f = words[st + flag_pos[0]];
                            any |= v != 0;
                            if (v && (f & 0x18) != 0x18) ok = false;
                        }
                        if (any && ok) initval.push_back(p);
                    }
                    if (initval.size() != 1) fail("FieldInfo initial-value slot is ambiguous");
                    FieldRecord record{stride, np, sp, flag_pos[0], offset_pos[0], initval[0]};
                    std::vector<FieldEntry> entries;
                    for (auto& [st, e] : records) {
                        e.flags = words[st + record.flags];
                        e.offset = words[st + record.offset] >> 2;
                        entries.push_back(std::move(e));
                    }
                    return {record, std::move(entries)};
                }
            }
        }
        fail("FieldInfo layout of java.lang.Class not recognised");
    }

    std::optional<std::vector<FieldEntry>> fields_of(std::uintptr_t klass) {
        const auto pool = pool_of(klass);
        if (!pool) return std::nullopt;
        std::uintptr_t array{};
        try {
            array = find_field_array(klass, *pool, {field_slot_}, false).second;
        } catch (const std::runtime_error&) {
            return std::nullopt;
        }
        const auto words = array_words(array);
        std::vector<FieldEntry> out;
        for (std::size_t start = 0; start + record_.stride <= words.size(); start += record_.stride) {
            const auto n = symbol(*pool, words[start + record_.name], cp_);
            const auto s = symbol(*pool, words[start + record_.signature], cp_);
            if (!n || !s || !is_field_descriptor(*s)) break;
            out.push_back({*n, *s, words[start + record_.flags],
                           static_cast<std::uint32_t>(words[start + record_.offset] >> 2)});
        }
        return out;
    }

    std::uint32_t confirm_field_count(std::size_t class_count) {
        std::vector<std::uint32_t> alive;
        for (std::uint32_t o = 0; o < klass_scan; o += 2) {
            if (raw_load<std::uint16_t>(class_klass_ + o) == class_count) alive.push_back(o);
        }
        const auto step = std::max<std::size_t>(1, klasses_.size() / 60);
        std::size_t checked = 0, sampled = 0;
        for (std::size_t i = 0; i < klasses_.size() && sampled < 25; i += step) {
            const auto k = klasses_[i];
            if (layout_helper(k) <= 0) continue;
            ++sampled;
            if (alive.empty() || (alive.size() == 1 && checked >= 4)) break;
            const auto entries = fields_of(k);
            if (!entries) continue;
            ++checked;
            std::erase_if(alive, [&](std::uint32_t o) {
                return raw_load<std::uint16_t>(k + o) != entries->size();
            });
        }
        if (alive.size() != 1) fail("field count offset is ambiguous");
        return alive.front();
    }

    // -- strings and class loader -------------------------------------------------
    std::uintptr_t derive_string_klass(const sz_jvm_Layout& L) {
        std::map<std::uintptr_t, std::size_t> votes;
        for (std::size_t i = 0; i < klasses_.size(); i += std::max<std::size_t>(1, klasses_.size() / 300)) {
            const auto ref = memory_.load<std::uint32_t>(mirror_of_[klasses_[i]] + L.mirror_name);
            if (!ref || !*ref) continue;
            const auto object = static_cast<std::uintptr_t>(*ref) << shift_;
            if (const auto k = memory_.load<std::uint32_t>(object + 8)) {
                ++votes[static_cast<std::uintptr_t>(*k) << shift_];
            }
        }
        if (votes.empty()) fail("no class mirror has a cached name");
        const auto best = std::max_element(votes.begin(), votes.end(),
                                           [](const auto& a, const auto& b) { return a.second < b.second; });
        if (!klass_set_.contains(best->first)) fail("class names are not java.lang.String objects");
        return best->first;
    }

    std::optional<std::string> java_string(std::uintptr_t object, const sz_jvm_Layout& L) {
        const auto value = memory_.load<std::uint32_t>(object + L.string_value);
        const auto coder = memory_.load<std::uint8_t>(object + L.string_coder);
        if (!value || !*value || !coder || *coder > 1) return std::nullopt;
        const auto array = static_cast<std::uintptr_t>(*value) << shift_;
        const auto length = memory_.load<std::uint32_t>(array + 12);
        if (!length || *length > 0x1000 || !memory_.readable(array + 16, *length)) return std::nullopt;
        const auto* bytes = reinterpret_cast<const char*>(array + 16);
        if (*coder == 0) return sz_jvm_latin1_to_utf8({bytes, *length});
        return sz_jvm_utf16_to_utf8({reinterpret_cast<const char16_t*>(bytes), *length / 2});
    }

    std::vector<FieldEntry> class_loader_fields(const sz_jvm_Layout& L) {
        for (const auto k : klasses_) {
            if (layout_helper(k) <= 0) continue;
            const auto ref = memory_.load<std::uint32_t>(mirror_of_[k] + L.mirror_name);
            if (!ref || !*ref) continue;
            const auto name = java_string(static_cast<std::uintptr_t>(*ref) << shift_, L);
            if (name && *name == "java.lang.ClassLoader") {
                if (auto entries = fields_of(k)) return *entries;
                fail("java.lang.ClassLoader fields could not be read");
            }
        }
        fail("java.lang.ClassLoader has no cached mirror name");
    }

    std::uint32_t derive_loader_data_field(const sz_jvm_Layout& L) {
        std::map<std::uint32_t, std::size_t> votes;
        for (std::size_t i = 0; i < klasses_.size(); i += 50) {
            const auto k = klasses_[i];
            const auto ref = memory_.load<std::uint32_t>(mirror_of_[k] + L.mirror_class_loader);
            if (!ref || !*ref) continue;
            const auto loader = static_cast<std::uintptr_t>(*ref) << shift_;
            if (!memory_.readable(loader, 0x100)) continue;
            const auto cld = q(k, L.klass_loader_data);
            for (std::uint32_t o = 8; o < 0x100; o += 8) {
                if (q(loader, o) == cld) ++votes[o];
            }
        }
        if (votes.empty()) fail("ClassLoader.loader_data field not found");
        return std::max_element(votes.begin(), votes.end(),
                                [](const auto& a, const auto& b) { return a.second < b.second; })->first;
    }

    // -- methods --------------------------------------------------------------------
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
                                               std::optional<MethodArray> known) {
        for (const auto v : registers) {
            if (!v || (v & 7) || v < 0x10000 || !memory_.readable(v, 16)) continue;
            const auto length = raw_load<std::uint32_t>(v);
            if (!length || length > 0xffff) continue;
            const auto probe = std::min<std::uint32_t>(length, 64);
            if (!memory_.readable(v + 8, 8ULL * probe)) continue;
            std::vector<std::uintptr_t> methods(probe);
            std::memcpy(methods.data(), reinterpret_cast<const void*>(v + 8), 8ULL * probe);
            std::optional<std::uintptr_t> vtable;
            bool ok = true;
            for (const auto m : methods) {
                const auto mv = (m && !(m & 7)) ? memory_.load<std::uintptr_t>(m) : std::nullopt;
                if (!mv || *mv < vtable_lo_ || *mv >= vtable_hi_ || (vtable && *vtable != *mv)
                    || !memory_.readable(m, method_scan)) {
                    ok = false;
                    break;
                }
                vtable = *mv;
            }
            if (!ok) continue;
            const auto reaches = [&](std::uint32_t mo, std::uint32_t co) {
                return std::all_of(methods.begin(), methods.end(), [&](std::uintptr_t m) {
                    const auto cm = q(m, mo);
                    if (!cm || (cm & 7)) return false;
                    const auto cp = memory_.load<std::uintptr_t>(cm + co);
                    return cp && *cp == pool;
                });
            };
            if (known) {
                if (reaches(known->const_method, known->constants)) {
                    return MethodArray{v, known->const_method, known->constants};
                }
                continue;
            }
            for (std::uint32_t mo = 8; mo < method_scan; mo += 8) {
                for (std::uint32_t co = 8; co < 0x80; co += 8) {
                    if (reaches(mo, co)) return MethodArray{v, mo, co};
                }
            }
        }
        return std::nullopt;
    }

    std::optional<std::pair<std::uint32_t, MethodArray>> find_method_array(
        std::uintptr_t klass, std::uintptr_t pool, const std::vector<std::uint32_t>& slots,
        std::optional<MethodArray> known) {
        for (const auto slot : slots) {
            const auto entry = vtable_entry(klass, slot);
            if (!entry) continue;
            std::optional<MethodArray> hit;
            const auto found = sz_jvm_emulate_until(entry, klass, 0,
                [&](const sz_jvm_Registers& r) -> std::optional<std::uintptr_t> {
                    if (auto h = method_array_in(r, pool, known)) { hit = h; return h->array; }
                    return std::nullopt;
                }, !known || slots.size() == 1);
            if (found && hit) return std::pair{slot, *hit};
        }
        return std::nullopt;
    }

    std::vector<std::uintptr_t> methods_of(std::uintptr_t array) {
        const auto length = raw_load<std::uint32_t>(array);
        std::vector<std::uintptr_t> methods(length);
        std::memcpy(methods.data(), reinterpret_cast<const void*>(array + 8), 8ULL * length);
        return methods;
    }

    std::uintptr_t pool_symbol_address(std::uintptr_t pool, std::uint32_t index) {
        return q(pool, cp_.symbols + 8ULL * index) & ~std::uintptr_t{1};
    }

    // Decoded u16 constant-pool indexes of `methods` from the jvm.dll function
    // at `decoder`, or nullopt if any run fails or yields a non-Utf8 index.
    std::optional<std::vector<std::uint16_t>> decode_all(std::uintptr_t decoder,
                                                          std::uintptr_t pool,
                                                          const std::vector<std::uintptr_t>& methods) {
        std::vector<std::uint16_t> out;
        for (const auto m : methods) {
            const auto rax = sz_jvm_emulate_call(decoder, m);
            if (!rax) return std::nullopt;
            const auto index = static_cast<std::uint16_t>(*rax & 0xffff);
            if (!symbol(pool, index, cp_)) return std::nullopt;
            out.push_back(index);
        }
        return out;
    }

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
    Decoders find_decoders(std::uintptr_t pool, const std::vector<std::uintptr_t>& methods) {
        const auto m0 = methods.front();
        const auto vtable = q(m0, 0);
        std::unordered_set<std::uintptr_t> virtuals;
        for (std::uint32_t s = 0; s < max_vtable_slots; ++s) {
            const auto e = q(vtable, 8ULL * s);
            if (e < jvm_ || e >= image_end_) break;
            virtuals.insert(e);
        }
        for (std::uint32_t s = 0; s < max_vtable_slots; ++s) {
            const auto entry = q(vtable, 8ULL * s);
            if (entry < jvm_ || entry >= image_end_) break;
            std::vector<std::uintptr_t> targets;
            for (const auto& call : sz_jvm_trace_calls(entry, m0)) {
                if (call.rcx == m0 && call.target >= jvm_ && call.target < image_end_
                    && !virtuals.contains(call.target)
                    && std::find(targets.begin(), targets.end(), call.target) == targets.end()) {
                    targets.push_back(call.target);
                }
            }
            if (targets.size() < 2) continue;
            Decoders d{};
            for (const auto target : targets) {
                const auto indexes = decode_all(target, pool, methods);
                if (!indexes) continue;
                std::vector<std::string> texts;
                for (const auto i : *indexes) texts.push_back(*symbol(pool, i, cp_));
                const bool descriptors = std::all_of(texts.begin(), texts.end(),
                    [](const auto& t) { return sz_jvm_method_parameter_slots(t).has_value(); });
                bool names = std::all_of(texts.begin(), texts.end(),
                    [](const auto& t) { return is_method_name(t); });
                for (std::size_t i = 1; names && i < indexes->size(); ++i) {
                    names = pool_symbol_address(pool, (*indexes)[i - 1])
                        <= pool_symbol_address(pool, (*indexes)[i]);
                }
                if (descriptors && !d.signature) { d.signature = target; d.signatures = texts; }
                else if (names && !descriptors && !d.name) { d.name = target; d.names = texts; }
            }
            if (d.name && d.signature) {
                d.slot = s;
                return d;
            }
        }
        fail("no Method virtual method calls name and signature decoders");
    }

    void derive_methods(sz_jvm_Layout& L, std::uintptr_t class_pool) {
        const auto found = find_method_array(class_klass_, class_pool, method_slot_order(),
                                             std::nullopt);
        if (!found) fail("no Klass virtual method yields a method array");
        const auto [slot, hit] = *found;
        L.slot_method_array = slot;
        L.method_const_method = hit.const_method;
        L.const_method_constants = hit.constants;
        const auto class_methods = methods_of(hit.array);

        const auto decoders = find_decoders(class_pool, class_methods);
        L.slot_method_print = decoders.slot;
        L.method_name_decoder = static_cast<std::uint32_t>(decoders.name - jvm_);
        L.method_signature_decoder = static_cast<std::uint32_t>(decoders.signature - jvm_);

        // Access flags and ConstMethod parameter size: the only pair for which
        // slots(descriptor) + (static ? 0 : 1) equals the stored size, with
        // <clinit> static, <init> not, and no bits outside the method modifiers.
        std::vector<std::pair<std::uint32_t, std::uint32_t>> pairs;
        for (std::uint32_t fo = 8; fo < method_scan; fo += 2) {
            bool flags_ok = true;
            for (std::size_t i = 0; i < class_methods.size() && flags_ok; ++i) {
                const auto f = raw_load<std::uint16_t>(class_methods[i] + fo);
                const auto& n = decoders.names[i];
                flags_ok = !(f & ~0x1dffU) && (n != "<clinit>" || (f & 8)) && (n != "<init>" || !(f & 8));
            }
            if (!flags_ok) continue;
            for (std::uint32_t po = 0; po < 0x48; po += 2) {
                bool ok = true;
                for (std::size_t i = 0; i < class_methods.size() && ok; ++i) {
                    const auto m = class_methods[i];
                    const auto cm = q(m, hit.const_method);
                    const auto slots = *sz_jvm_method_parameter_slots(decoders.signatures[i]);
                    const auto receiver = (raw_load<std::uint16_t>(m + fo) & 8) ? 0U : 1U;
                    ok = raw_load<std::uint16_t>(cm + po) == slots + receiver;
                }
                if (ok) pairs.emplace_back(fo, po);
            }
        }
        if (pairs.size() != 1) fail("method flags / parameter size offsets are ambiguous");
        L.method_flags = pairs[0].first;
        L.const_method_size_of_parameters = pairs[0].second;

        // Sample of methods from other classes for the entry points.
        std::vector<std::uintptr_t> sample = class_methods;
        const auto step = std::max<std::size_t>(1, klasses_.size() / method_sample_classes);
        for (std::size_t i = 0; i < klasses_.size(); i += step) {
            const auto k = klasses_[i];
            if (k == class_klass_ || layout_helper(k) <= 0) continue;
            const auto pool = pool_of(k);
            if (!pool) continue;
            const auto other = find_method_array(k, *pool, {slot}, hit);
            if (!other) continue;
            const auto more = methods_of(other->second.array);
            sample.insert(sample.end(), more.begin(), more.end());
        }
        derive_entries(L, sample);
        L.klass_method_count = derive_method_count(L, class_methods.size());
    }

    void derive_entries(sz_jvm_Layout& L, const std::vector<std::uintptr_t>& sampled) {
        // Methods of classes that are loaded but not linked have no entry
        // points yet (all zero); measure on linked methods only.
        std::vector<std::uintptr_t> methods;
        for (const auto m : sampled) {
            std::size_t code_words = 0;
            for (std::uint32_t o = 8; o < method_scan; o += 8) code_words += executable(q(m, o));
            if (code_words >= 3) methods.push_back(m);
        }
        if (methods.size() < 50) fail("too few linked methods to measure entry points");
        std::vector<std::uint32_t> code_offsets;
        std::map<std::uint32_t, std::size_t> distinct;
        for (std::uint32_t o = 8; o < method_scan; o += 8) {
            if (o == L.method_const_method || o == (L.method_flags & ~7U)) continue;
            std::unordered_set<std::uintptr_t> values;
            bool all = true;
            for (const auto m : methods) {
                const auto v = q(m, o);
                if (!executable(v)) { all = false; break; }
                values.insert(v);
            }
            if (all) { code_offsets.push_back(o); distinct[o] = values.size(); }
        }
        if (code_offsets.size() < 3) fail("Method entry points not found");
        // i2i: one interpreter entry per method kind, so the fewest values.
        const auto i2i = std::min_element(distinct.begin(), distinct.end(),
            [](const auto& a, const auto& b) { return a.second < b.second; })->first;
        if (distinct[i2i] > 64) fail("Method i2i entry is ambiguous");
        const auto same_as_i2i = [&](std::uint32_t o) {
            return std::count_if(methods.begin(), methods.end(),
                                 [&](std::uintptr_t m) { return q(m, o) == q(m, i2i); });
        };
        std::vector<std::uint32_t> interpreted, compiled;
        for (const auto o : code_offsets) {
            if (o == i2i) continue;
            const auto same = static_cast<std::size_t>(same_as_i2i(o));
            if (same * 2 >= methods.size()) interpreted.push_back(o);
            else if (same == 0) compiled.push_back(o);
        }
        if (interpreted.size() != 1) fail("Method from_interpreted entry is ambiguous");
        if (compiled.size() != 1) fail("Method from_compiled entry is ambiguous");
        L.method_i2i_entry = i2i;
        L.method_from_interpreted_entry = interpreted[0];
        L.method_from_compiled_entry = compiled[0];

        // nmethod*: zero or the start of the code blob holding from_compiled.
        std::vector<std::uint32_t> code;
        for (std::uint32_t o = 8; o < method_scan; o += 8) {
            if (o == L.method_const_method || o == i2i || o == interpreted[0] || o == compiled[0]) continue;
            std::size_t set = 0;
            bool ok = true;
            for (const auto m : methods) {
                const auto v = q(m, o);
                if (!v) continue;
                const auto entry = q(m, compiled[0]);
                ok = v < entry && entry - v < 0x10000 && q(m, interpreted[0]) != q(m, i2i);
                if (!ok) break;
                ++set;
            }
            if (ok && set) code.push_back(o);
        }
        if (code.size() != 1) fail("Method nmethod offset is ambiguous (no compiled method sampled?)");
        L.method_code = code[0];

        // Native methods carry their implementation right after the Method.
        std::vector<std::uintptr_t> natives;
        for (const auto m : methods) {
            if (raw_load<std::uint16_t>(m + L.method_flags) & 0x100) natives.push_back(m);
        }
        if (natives.empty()) fail("no native method sampled");
        const auto last = std::max({L.method_const_method, L.method_flags & ~7U, i2i,
                                    interpreted[0], compiled[0], code[0]});
        for (std::uint32_t o = last + 8; o < 0x100; o += 8) {
            if (std::all_of(natives.begin(), natives.end(),
                            [&](std::uintptr_t m) { return executable(q(m, o)); })) {
                L.method_native_function = o;
                return;
            }
        }
        fail("Method native function offset not found");
    }

    std::uint32_t derive_method_count(const sz_jvm_Layout& L, std::size_t class_count) {
        std::vector<std::uint32_t> alive;
        for (std::uint32_t o = 0; o < klass_scan; o += 2) {
            if (raw_load<std::uint16_t>(class_klass_ + o) == class_count) alive.push_back(o);
        }
        const auto step = std::max<std::size_t>(1, klasses_.size() / 60);
        std::size_t checked = 0;
        for (std::size_t i = 0; i < klasses_.size() && checked < 25 && !alive.empty(); i += step) {
            const auto k = klasses_[i];
            if (k == class_klass_ || layout_helper(k) <= 0) continue;
            const auto pool = pool_of(k);
            if (!pool) continue;
            const auto found = find_method_array(k, *pool, {L.slot_method_array},
                MethodArray{0, L.method_const_method, L.const_method_constants});
            if (!found) continue;
            ++checked;
            const auto length = raw_load<std::uint32_t>(found->second.array);
            std::erase_if(alive, [&](std::uint32_t o) { return raw_load<std::uint16_t>(k + o) != length; });
            if (alive.size() == 1 && checked >= 4) break;
        }
        if (alive.size() != 1) fail("method count offset is ambiguous");
        return alive.front();
    }
};

}  // namespace

sz_jvm_Layout sz_jvm_discover_layout() {
    return Discovery{}.run();
}

const sz_jvm_Layout& sz_jvm_process_layout() {
    static std::once_flag once;
    static sz_jvm_Layout layout;
    std::call_once(once, [] { layout = sz_jvm_discover_layout(); });
    return layout;
}

std::string sz_jvm_layout_to_string(const sz_jvm_Layout& L) {
    std::ostringstream out;
    const auto hex = [&](const char* name, std::uint32_t value) {
        out << name << "=0x" << std::hex << value << std::dec << '\n';
    };
    const auto dec = [&](const char* name, std::uint32_t value) {
        out << name << '=' << value << '\n';
    };
    hex("class_loader_data", L.class_loader_data);
    hex("class_loader_scl", L.class_loader_scl);
    hex("cp_holder", L.cp_holder);
    hex("cp_symbols", L.cp_symbols);
    hex("cp_tags", L.cp_tags);
    dec("cp_utf8_tag", L.cp_utf8_tag);
    dec("field_flags", L.field_flags);
    dec("field_initval", L.field_initval);
    dec("field_name", L.field_name);
    dec("field_offset", L.field_offset);
    dec("field_signature", L.field_signature);
    dec("field_stride", L.field_stride);
    hex("klass_array_element", L.klass_array_element);
    hex("klass_field_count", L.klass_field_count);
    hex("klass_loader_data", L.klass_loader_data);
    hex("klass_mirror", L.klass_mirror);
    hex("klass_next", L.klass_next);
    hex("klass_super", L.klass_super);
    hex("loader_data_classes", L.loader_data_classes);
    hex("mirror_class_loader", L.mirror_class_loader);
    hex("mirror_klass", L.mirror_klass);
    hex("mirror_name", L.mirror_name);
    dec("narrow_shift", L.narrow_shift);
    dec("slot_constant_pool", L.slot_constant_pool);
    dec("slot_field_array", L.slot_field_array);
    hex("string_coder", L.string_coder);
    hex("string_value", L.string_value);
    dec("symbol_header", L.symbol_header);
    // Method members; the Python twin does not measure these yet.
    hex("const_method_constants", L.const_method_constants);
    hex("const_method_size_of_parameters", L.const_method_size_of_parameters);
    hex("klass_method_count", L.klass_method_count);
    hex("method_code", L.method_code);
    hex("method_const_method", L.method_const_method);
    hex("method_flags", L.method_flags);
    hex("method_from_compiled_entry", L.method_from_compiled_entry);
    hex("method_from_interpreted_entry", L.method_from_interpreted_entry);
    hex("method_i2i_entry", L.method_i2i_entry);
    hex("method_name_decoder", L.method_name_decoder);
    hex("method_native_function", L.method_native_function);
    hex("method_signature_decoder", L.method_signature_decoder);
    dec("slot_method_array", L.slot_method_array);
    dec("slot_method_print", L.slot_method_print);
    return out.str();
}
