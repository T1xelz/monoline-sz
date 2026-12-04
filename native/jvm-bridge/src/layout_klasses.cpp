// Layout measuring: Klass fields from the class space (mirror, super,
// loader lists, array element).

#include "layout_discovery.hpp"

void sz_jvm_LayoutDiscovery::scan_klasses() {
    for (std::uintptr_t cursor = 0x10000; cursor < sz_jvm_narrow_address_limit;) {
        MEMORY_BASIC_INFORMATION region{};
        if (!VirtualQuery(reinterpret_cast<const void*>(cursor), &region, sizeof(region))) {
            break;
        }
        const auto base = reinterpret_cast<std::uintptr_t>(region.BaseAddress);
        const auto next = base + region.RegionSize;
        if (next <= cursor) {
            break;
        }
        const auto alloc = reinterpret_cast<std::uintptr_t>(region.AllocationBase);
        if (region.Type == MEM_PRIVATE && region.State == MEM_RESERVE && alloc
            && next - alloc == sz_jvm_class_space_size) {
            class_space_ = alloc;
            for (std::uintptr_t address = alloc; address < base;) {
                MEMORY_BASIC_INFORMATION part{};
                if (!VirtualQuery(reinterpret_cast<const void*>(address), &part, sizeof(part))
                    || part.State != MEM_COMMIT || !memory_.readable(address, part.RegionSize)) {
                    break;
                }
                const auto end = address + part.RegionSize;
                for (auto k = address; k + sz_jvm_klass_scan <= end; k += 8) {
                    const auto vtable = sz_jvm_layout_load<std::uintptr_t>(k);
                    if (vtable < vtable_lo_ || vtable >= vtable_hi_) {
                        continue;
                    }
                    const auto lh = sz_jvm_layout_load<std::int32_t>(k + 8);
                    if (lh != 0 && lh < (1 << 20)) {
                        klasses_.push_back(k);
                    }
                }
                address = end;
            }
        }
        cursor = next;
    }
    if (klasses_.empty()) {
        sz_jvm_layout_fail("no Klass candidates in the compressed class space");
    }
    klass_set_.insert(klasses_.begin(), klasses_.end());
}

std::pair<std::uint32_t, std::uint32_t> sz_jvm_LayoutDiscovery::derive_mirror() {
    std::map<std::pair<std::uint32_t, std::uint32_t>, std::size_t> votes;
    const auto step = std::max<std::size_t>(1, klasses_.size() / 400);
    std::size_t sampled = 0;
    for (std::size_t i = 0; i < klasses_.size(); i += step, ++sampled) {
        const auto k = klasses_[i];
        for (std::uint32_t o = 0x10; o < sz_jvm_klass_scan; o += 8) {
            const auto m = q(k, o);
            if (!m || (m & 7) || m >= sz_jvm_narrow_address_limit || in_class_space(m)) {
                continue;
            }
            if (!memory_.readable(m, 0x100)) {
                continue;
            }
            for (std::uint32_t mo = 8; mo < 0x100; mo += 8) {
                if (q(m, mo) == k) {
                    ++votes[{o, mo}];
                }
            }
        }
    }
    if (votes.empty()) {
        sz_jvm_layout_fail("Klass/mirror back-pointer pair not found");
    }
    const auto best =
            std::max_element(votes.begin(), votes.end(),
                             [](const auto& a, const auto& b) { return a.second < b.second; });
    if (best->second < sampled * 95 / 100) {
        sz_jvm_layout_fail("Klass/mirror pair is ambiguous");
    }
    return best->first;
}

void sz_jvm_LayoutDiscovery::keep_klasses_with_mirror(const sz_jvm_Layout& layout) {
    std::vector<std::uintptr_t> kept;
    for (const auto k : klasses_) {
        const auto m = q(k, layout.klass_mirror);
        if (!m || (m & 7) || m >= sz_jvm_narrow_address_limit) {
            continue;
        }
        if (memory_.load<std::uintptr_t>(m + layout.mirror_klass) == k) {
            kept.push_back(k);
            mirror_of_[k] = m;
        }
    }
    klasses_ = std::move(kept);
    klass_set_ = {klasses_.begin(), klasses_.end()};
}

std::pair<std::uint32_t, std::uintptr_t>
sz_jvm_LayoutDiscovery::derive_narrow_shift(const sz_jvm_Layout&) {
    for (const std::uint32_t shift : {3U, 0U, 4U}) {
        std::map<std::uintptr_t, std::size_t> seen;
        bool ok = true;
        for (std::size_t i = 0; i < klasses_.size() && i < 200; ++i) {
            const auto v = static_cast<std::uintptr_t>(
                                   sz_jvm_layout_load<std::uint32_t>(mirror_of_[klasses_[i]] + 8))
                           << shift;
            if (!klass_set_.contains(v)) {
                ok = false;
                break;
            }
            ++seen[v];
        }
        if (ok && !seen.empty() && seen.size() <= 4) {
            shift_ = shift;
            const auto best =
                    std::max_element(seen.begin(), seen.end(), [](const auto& a, const auto& b) {
                        return a.second < b.second;
                    });
            return {shift, best->first};
        }
    }
    sz_jvm_layout_fail("compressed klass encoding is not zero-based with a known shift");
}

std::optional<std::unordered_map<std::uintptr_t, std::size_t>>
sz_jvm_LayoutDiscovery::chain_roots(std::uint32_t o) const {
    std::unordered_map<std::uintptr_t, std::uintptr_t> root;
    root.reserve(klasses_.size());
    std::vector<std::uintptr_t> path;
    std::unordered_set<std::uintptr_t> on_path;
    for (const auto k : klasses_) {
        path.clear();
        on_path.clear();
        auto current = k;
        while (!root.contains(current)) {
            if (!on_path.insert(current).second) {
                return std::nullopt;
            }
            path.push_back(current);
            const auto next = q(current, o);
            if (!next) {
                root[current] = current;
                break;
            }
            current = next;
        }
        const auto end = root[current];
        for (const auto node : path) {
            root[node] = end;
        }
    }
    std::unordered_map<std::uintptr_t, std::size_t> counts;
    for (const auto k : klasses_) {
        ++counts[root[k]];
    }
    return counts;
}

bool sz_jvm_LayoutDiscovery::values_are_klasses(std::uint32_t o) const {
    for (const auto k : klasses_) {
        const auto v = q(k, o);
        if (v == k || (v && !klass_set_.contains(v))) {
            return false;
        }
    }
    return true;
}

std::uint32_t sz_jvm_LayoutDiscovery::derive_super() {
    std::vector<std::uint32_t> found;
    for (std::uint32_t o = 0x10; o < sz_jvm_klass_scan; o += 8) {
        if (!values_are_klasses(o)) {
            continue;
        }
        const auto roots = chain_roots(o);
        if (roots && roots->size() == 1) {
            found.push_back(o);
        }
    }
    if (found.size() != 1) {
        sz_jvm_layout_fail("superclass offset is ambiguous");
    }
    return found.front();
}

void sz_jvm_LayoutDiscovery::derive_loader_lists(sz_jvm_Layout& layout) {
    std::vector<std::uint32_t> loader_offsets;
    for (std::uint32_t o = 0x10; o < sz_jvm_klass_scan; o += 8) {
        std::unordered_set<std::uintptr_t> values;
        bool ok = true;
        for (const auto k : klasses_) {
            const auto v = q(k, o);
            if (!v || (v & 7) || in_class_space(v) || klass_set_.contains(v)) {
                ok = false;
                break;
            }
            values.insert(v);
            if (values.size() > 2000) {
                ok = false;
                break;
            }
        }
        if (ok && values.size() != klasses_.size()) {
            loader_offsets.push_back(o);
        }
    }
    std::vector<std::uint32_t> link_offsets;
    for (std::uint32_t o = 0x08; o < sz_jvm_klass_scan; o += 8) {
        if (!values_are_klasses(o)) {
            continue;
        }
        std::unordered_set<std::uintptr_t> targets;
        for (const auto k : klasses_) {
            if (const auto v = q(k, o)) {
                targets.insert(v);
            }
        }
        if (targets.size() * 10 >= (klasses_.size() > 50 ? klasses_.size() - 50 : 0) * 9) {
            link_offsets.push_back(o);
        }
    }
    std::vector<std::array<std::uint32_t, 3>> results;
    for (const auto lo : loader_offsets) {
        std::unordered_map<std::uintptr_t, std::unordered_set<std::uintptr_t>> members;
        for (const auto k : klasses_) {
            members[q(k, lo)].insert(k);
        }
        const auto largest =
                std::max_element(members.begin(), members.end(), [](const auto& a, const auto& b) {
                    return a.second.size() < b.second.size();
                })->first;
        if (!memory_.readable(largest, 0x100)) {
            continue;
        }
        const auto& group = members[largest];
        for (const auto no : link_offsets) {
            for (std::uint32_t co = 0; co < 0x100; co += 8) {
                const auto head = q(largest, co);
                if (!group.contains(head)) {
                    continue;
                }
                std::unordered_set<std::uintptr_t> chain;
                for (auto c = head; c && klass_set_.contains(c) && chain.insert(c).second;) {
                    c = q(c, no);
                }
                if (chain == group) {
                    results.push_back({lo, no, co});
                }
            }
        }
    }
    if (results.size() != 1) {
        std::ostringstream message;
        message << "class list layout is ambiguous (" << results.size() << " candidates across "
                << klasses_.size() << " Klass objects)";
        for (std::size_t index = 0; index < results.size() && index < 32; ++index) {
            message << " [loader=0x" << std::hex << results[index][0] << ", next=0x"
                    << results[index][1] << ", classes=0x" << results[index][2] << std::dec << "]";
        }
        message << "; loader offsets=" << loader_offsets.size() << "{";
        for (std::size_t index = 0; index < loader_offsets.size() && index < 32; ++index) {
            if (index) {
                message << ",";
            }
            message << "0x" << std::hex << loader_offsets[index] << std::dec;
        }
        message << "}; link offsets=" << link_offsets.size() << "{";
        for (std::size_t index = 0; index < link_offsets.size() && index < 32; ++index) {
            if (index) {
                message << ",";
            }
            message << "0x" << std::hex << link_offsets[index] << std::dec;
        }
        message << "}; largest loader groups={";
        for (std::size_t index = 0; index < loader_offsets.size() && index < 24; ++index) {
            std::unordered_map<std::uintptr_t, std::size_t> group_sizes;
            for (const auto klass : klasses_) {
                ++group_sizes[q(klass, loader_offsets[index])];
            }
            const auto largest = std::max_element(
                    group_sizes.begin(), group_sizes.end(),
                    [](const auto& left, const auto& right) { return left.second < right.second; });
            if (index) {
                message << ",";
            }
            message << "0x" << std::hex << loader_offsets[index] << std::dec << ":"
                    << largest->second;
        }
        message << "}";
        sz_jvm_layout_fail(message.str());
    }
    layout.klass_loader_data = results[0][0];
    layout.klass_next = results[0][1];
    layout.loader_data_classes = results[0][2];
}

std::uint32_t sz_jvm_LayoutDiscovery::derive_array_element(const sz_jvm_Layout& layout) {
    std::vector<std::uintptr_t> arrays;
    for (const auto k : klasses_) {
        if (((static_cast<std::uint32_t>(layout_helper(k)) >> 30) & 3U) == 2U) {
            arrays.push_back(k);
        }
    }
    if (arrays.empty()) {
        sz_jvm_layout_fail("no object-array Klass is loaded");
    }
    const std::unordered_set<std::uintptr_t> array_set(arrays.begin(), arrays.end());
    std::vector<std::pair<std::uint32_t, std::size_t>> candidates;
    for (std::uint32_t o = 0x10; o < sz_jvm_klass_scan; o += 8) {
        if (o == layout.klass_super || o == layout.klass_next) {
            continue;
        }
        std::size_t nested = 0;
        bool ok = true;
        for (const auto k : arrays) {
            const auto v = q(k, o);
            if (v == k || !klass_set_.contains(v)) {
                ok = false;
                break;
            }
            nested += array_set.contains(v);
        }
        if (ok) {
            candidates.emplace_back(o, nested);
        }
    }
    // ObjArrayKlass keeps the element and the bottom class; only the
    // element can itself be an array.
    std::vector<std::uint32_t> nested;
    for (const auto& [o, n] : candidates) {
        if (n) {
            nested.push_back(o);
        }
    }
    if (nested.size() == 1) {
        return nested.front();
    }
    if (nested.empty() && !candidates.empty()) {
        return candidates.front().first;
    }
    sz_jvm_layout_fail("array element offset is ambiguous");
}
