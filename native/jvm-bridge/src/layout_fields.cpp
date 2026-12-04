// Layout measuring: constant pool, field arrays, String and ClassLoader fields.

#include "layout_discovery.hpp"

std::optional<std::string> sz_jvm_LayoutDiscovery::symbol(std::uintptr_t pool, std::uint32_t index,
                                                          const sz_jvm_CpLayout& cp) {
    const auto tags = memory_.load<std::uintptr_t>(pool + cp.tags);
    if (!tags) {
        return std::nullopt;
    }
    const auto count = memory_.load<std::uint32_t>(*tags);
    if (!count || index == 0 || index >= *count) {
        return std::nullopt;
    }
    if (memory_.load<std::uint8_t>(*tags + 4 + index) != cp.utf8_tag) {
        return std::nullopt;
    }
    const auto entry = memory_.load<std::uintptr_t>(pool + cp.symbols + 8ULL * index);
    if (!entry) {
        return std::nullopt;
    }
    const auto address = *entry & ~std::uintptr_t{1};
    const auto length = memory_.load<std::uint16_t>(address);
    if (!length || !memory_.readable(address + cp.header, *length)) {
        return std::nullopt;
    }
    return std::string(reinterpret_cast<const char*>(address + cp.header), *length);
}

bool sz_jvm_LayoutDiscovery::symbols_ok(std::uintptr_t pool, std::uint32_t base,
                                        std::uint32_t header,
                                        const std::vector<std::uint32_t>& indexes) {
    for (const auto index : indexes) {
        const auto entry = memory_.load<std::uintptr_t>(pool + base + 8ULL * index);
        if (!entry) {
            return false;
        }
        const auto address = *entry & ~std::uintptr_t{1};
        const auto length = memory_.load<std::uint16_t>(address);
        if (!length) {
            return false;
        }
        if (!*length) {
            continue;
        }
        const auto* text =
                static_cast<const std::uint8_t*>(memory_.view(address + header, *length));
        if (!text || !sz_jvm_is_utf8_text({text, *length})) {
            return false;
        }
    }
    return true;
}

std::optional<sz_jvm_CpLayout> sz_jvm_LayoutDiscovery::cp_layout(std::uintptr_t pool) {
    if (!memory_.readable(pool, 0x100)) {
        return std::nullopt;
    }
    for (std::uint32_t t = 0; t < 0x100; t += 8) {
        const auto tags = q(pool, t);
        if (!tags || (tags & 7)) {
            continue;
        }
        const auto length = memory_.load<std::uint32_t>(tags);
        if (!length || *length < 2 || *length > 0x10000) {
            continue;
        }
        const auto* body = static_cast<const std::uint8_t*>(memory_.view(tags + 4, *length));
        if (!body || body[0] != 0) {
            continue;
        }
        std::array<std::size_t, 256> counts{};
        bool ok = true;
        for (std::uint32_t i = 0; i < *length; ++i) {
            if (std::find(sz_jvm_valid_cp_tags.begin(), sz_jvm_valid_cp_tags.end(), body[i])
                == sz_jvm_valid_cp_tags.end()) {
                ok = false;
                break;
            }
            if (i) {
                ++counts[body[i]];
            }
        }
        if (!ok) {
            continue;
        }
        // The protector permutes tag values: the Utf8 tag is the one whose
        // entries are Symbols.
        for (int pick = 0; pick < 4; ++pick) {
            const auto tag = static_cast<std::uint32_t>(
                    std::max_element(counts.begin(), counts.end()) - counts.begin());
            if (!counts[tag]) {
                break;
            }
            counts[tag] = 0;
            std::vector<std::uint32_t> utf8;
            for (std::uint32_t i = 0; i < *length && utf8.size() < 16; ++i) {
                if (body[i] == tag) {
                    utf8.push_back(i);
                }
            }
            for (std::uint32_t s = 0x28; s < 0x100; s += 8) {
                for (const std::uint32_t hs : {6U, 8U, 4U}) {
                    if (symbols_ok(pool, s, hs, utf8)) {
                        return sz_jvm_CpLayout{t, s, hs, tag};
                    }
                }
            }
        }
    }
    return std::nullopt;
}

std::uintptr_t sz_jvm_LayoutDiscovery::vtable_entry(std::uintptr_t klass, std::uint32_t slot) {
    const auto entry = memory_.load<std::uintptr_t>(q(klass, 0) + 8ULL * slot);
    return entry && *entry >= jvm_ && *entry < image_end_ ? *entry : 0;
}

std::optional<std::tuple<std::uintptr_t, std::uint32_t, sz_jvm_CpLayout>>
sz_jvm_LayoutDiscovery::pool_in(const sz_jvm_Registers& registers, std::uintptr_t klass) {
    for (const auto v : registers) {
        if (!v || v == klass || (v & 7) || v < sz_jvm_narrow_address_limit || in_class_space(v)) {
            continue;
        }
        if (!memory_.readable(v, 0x60)) {
            continue;
        }
        for (std::uint32_t h = 0; h < 0x60; h += 8) {
            if (q(v, h) != klass) {
                continue;
            }
            if (const auto cp = cp_layout(v)) {
                return std::tuple{v, h, *cp};
            }
        }
    }
    return std::nullopt;
}

sz_jvm_LayoutDiscovery::PoolHit sz_jvm_LayoutDiscovery::find_constant_pool(std::uintptr_t klass) {
    for (const auto slot : slot_order()) {
        const auto entry = vtable_entry(klass, slot);
        if (!entry) {
            continue;
        }
        std::optional<std::tuple<std::uintptr_t, std::uint32_t, sz_jvm_CpLayout>> hit;
        const auto found = sz_jvm_emulate_until(
                entry, klass, 0,
                [&](const sz_jvm_Registers& r) -> std::optional<std::uintptr_t> {
                    if (auto h = pool_in(r, klass)) {
                        hit = h;
                        return std::get<0>(*h);
                    }
                    return std::nullopt;
                },
                slot == sz_jvm_slot_hints[0]);
        if (found && hit) {
            const auto& [pool, holder, cp] = *hit;
            return {slot, pool, holder, cp};
        }
    }
    sz_jvm_layout_fail("no Klass virtual method yields a constant pool");
}

std::optional<std::uintptr_t> sz_jvm_LayoutDiscovery::pool_of(std::uintptr_t klass) {
    const auto entry = vtable_entry(klass, cp_slot_);
    if (!entry) {
        return std::nullopt;
    }
    return sz_jvm_emulate_until(
            entry, klass, 0, [&](const sz_jvm_Registers& r) -> std::optional<std::uintptr_t> {
                for (const auto v : r) {
                    if (!v || v == klass || (v & 7) || v < sz_jvm_narrow_address_limit
                        || in_class_space(v)) {
                        continue;
                    }
                    if (memory_.load<std::uintptr_t>(v + 0) && memory_.readable(v, 0x60)) {
                        for (std::uint32_t h = 0; h < 0x60; h += 8) {
                            if (q(v, h) == klass && cp_layout(v)) {
                                return v;
                            }
                        }
                    }
                }
                return std::nullopt;
            });
}

std::pair<std::uint32_t, std::uintptr_t>
sz_jvm_LayoutDiscovery::find_field_array(std::uintptr_t klass, std::uintptr_t pool,
                                         const std::vector<std::uint32_t>& slots, bool search) {
    const auto stop = [&](const sz_jvm_Registers& registers) -> std::optional<std::uintptr_t> {
        for (const auto v : registers) {
            if (!v || (v & 1) || v < 0x10000 || in_class_space(v)) {
                continue;
            }
            if (!memory_.readable(v, 4 + 2 * 12)) {
                continue;
            }
            const auto length = sz_jvm_layout_load<std::uint32_t>(v);
            if (length < 6 || length > 0x40000) {
                continue;
            }
            bool name = false, type = false, offset = false;
            for (std::uint32_t i = 0; i < std::min<std::uint32_t>(10, length); ++i) {
                const auto w = sz_jvm_layout_load<std::uint16_t>(v + 4 + 2 * i);
                if ((w & 3U) == 1U && (w >> 2) >= 12) {
                    offset = true;
                }
                if (!w) {
                    continue;
                }
                if (const auto s = symbol(pool, w, cp_)) {
                    if (sz_jvm_is_field_descriptor(*s)) {
                        type = true;
                    } else if (sz_jvm_is_identifier(*s)) {
                        name = true;
                    }
                }
            }
            if (name && type && offset) {
                return v;
            }
        }
        return std::nullopt;
    };
    for (const auto slot : slots) {
        const auto entry = vtable_entry(klass, slot);
        if (!entry) {
            continue;
        }
        // During discovery (search) the right slot and thread are unknown,
        // so try every thread environment; the field-array helper reads
        // GS-relative state that only a real JavaThread's TEB satisfies, and
        // the TEB cached from constant-pool discovery need not be one. The
        // per-class fast path (search == false) reuses the cached TEB.
        if (const auto array = sz_jvm_emulate_until(entry, klass, 0, stop, search)) {
            return {slot, *array};
        }
    }
    sz_jvm_layout_fail("no Klass virtual method yields a field array");
}

std::vector<std::uint16_t> sz_jvm_LayoutDiscovery::array_words(std::uintptr_t array) {
    const auto length = sz_jvm_layout_load<std::uint32_t>(array);
    if (!memory_.readable(array + 4, 2ULL * length)) {
        sz_jvm_layout_fail("field array is unreadable");
    }
    std::vector<std::uint16_t> words(length);
    std::memcpy(words.data(), reinterpret_cast<const void*>(array + 4), 2ULL * length);
    return words;
}

std::pair<sz_jvm_FieldRecord, std::vector<sz_jvm_FieldEntry>>
sz_jvm_LayoutDiscovery::derive_field_record(std::uintptr_t array, std::uintptr_t pool) {
    const auto words = array_words(array);
    const auto length = static_cast<std::uint32_t>(words.size());

    struct Expected {
        std::string_view name;
        std::uint16_t flags;
    };

    constexpr std::array<Expected, 2> known{{{"name", 0x0082}, {"classLoader", 0x0012}}};
    for (std::uint32_t stride = 6; stride <= 12; ++stride) {
        for (std::uint32_t np = 0; np < stride; ++np) {
            for (std::uint32_t sp = 0; sp < stride; ++sp) {
                if (sp == np) {
                    continue;
                }
                std::vector<std::pair<std::uint32_t, sz_jvm_FieldEntry>> records;
                for (std::uint32_t start = 0; start + stride <= length; start += stride) {
                    const auto n = symbol(pool, words[start + np], cp_);
                    const auto s = symbol(pool, words[start + sp], cp_);
                    if (!n || !s || !sz_jvm_is_identifier(*n) || !sz_jvm_is_field_descriptor(*s)) {
                        break;
                    }
                    records.push_back({start, sz_jvm_FieldEntry{*n, *s, 0, 0}});
                }
                // Java fields come first; VM-injected fields and generic
                // signature indexes follow them in the same array.
                if (records.size() < known.size() || records.size() * stride > length) {
                    continue;
                }
                const auto start_of = [&](std::string_view name) -> std::optional<std::uint32_t> {
                    for (const auto& [st, e] : records) {
                        if (e.name == name) {
                            return st;
                        }
                    }
                    return std::nullopt;
                };
                if (!start_of("name") || !start_of("classLoader")) {
                    continue;
                }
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
                if (flag_pos.size() != 1 || offset_pos.size() != 1) {
                    continue;
                }
                std::vector<std::uint32_t> initval;
                for (std::uint32_t p = 0; p < stride; ++p) {
                    if (p == np || p == sp || p == flag_pos[0] || p == offset_pos[0]) {
                        continue;
                    }
                    bool any = false, ok = true;
                    for (const auto& [st, e] : records) {
                        const auto v = words[st + p];
                        const auto f = words[st + flag_pos[0]];
                        any |= v != 0;
                        if (v && (f & 0x18) != 0x18) {
                            ok = false;
                        }
                    }
                    if (any && ok) {
                        initval.push_back(p);
                    }
                }
                if (initval.size() != 1) {
                    sz_jvm_layout_fail("FieldInfo initial-value slot is ambiguous");
                }
                sz_jvm_FieldRecord record{stride, np, sp, flag_pos[0], offset_pos[0], initval[0]};
                std::vector<sz_jvm_FieldEntry> entries;
                for (auto& [st, e] : records) {
                    e.flags = words[st + record.flags];
                    e.offset = words[st + record.offset] >> 2;
                    entries.push_back(std::move(e));
                }
                return {record, std::move(entries)};
            }
        }
    }
    sz_jvm_layout_fail("FieldInfo layout of java.lang.Class not recognised");
}

std::optional<std::vector<sz_jvm_FieldEntry>>
sz_jvm_LayoutDiscovery::fields_of(std::uintptr_t klass) {
    const auto pool = pool_of(klass);
    if (!pool) {
        return std::nullopt;
    }
    std::uintptr_t array{};
    try {
        array = find_field_array(klass, *pool, {field_slot_}, false).second;
    } catch (const std::runtime_error&) {
        return std::nullopt;
    }
    const auto words = array_words(array);
    std::vector<sz_jvm_FieldEntry> out;
    for (std::size_t start = 0; start + record_.stride <= words.size(); start += record_.stride) {
        const auto n = symbol(*pool, words[start + record_.name], cp_);
        const auto s = symbol(*pool, words[start + record_.signature], cp_);
        if (!n || !s || !sz_jvm_is_field_descriptor(*s)) {
            break;
        }
        out.push_back({*n, *s, words[start + record_.flags],
                       static_cast<std::uint32_t>(words[start + record_.offset] >> 2)});
    }
    return out;
}

std::uint32_t sz_jvm_LayoutDiscovery::confirm_field_count(std::size_t class_count) {
    std::vector<std::uint32_t> alive;
    for (std::uint32_t o = 0; o < sz_jvm_klass_scan; o += 2) {
        if (sz_jvm_layout_load<std::uint16_t>(class_klass_ + o) == class_count) {
            alive.push_back(o);
        }
    }
    const auto step = std::max<std::size_t>(1, klasses_.size() / 60);
    std::size_t checked = 0, sampled = 0;
    for (std::size_t i = 0; i < klasses_.size() && sampled < 25; i += step) {
        const auto k = klasses_[i];
        if (layout_helper(k) <= 0) {
            continue;
        }
        ++sampled;
        if (alive.empty() || (alive.size() == 1 && checked >= 4)) {
            break;
        }
        const auto entries = fields_of(k);
        if (!entries) {
            continue;
        }
        ++checked;
        std::erase_if(alive, [&](std::uint32_t o) {
            return sz_jvm_layout_load<std::uint16_t>(k + o) != entries->size();
        });
    }
    if (alive.size() != 1) {
        sz_jvm_layout_fail("field count offset is ambiguous");
    }
    return alive.front();
}

std::uintptr_t sz_jvm_LayoutDiscovery::derive_string_klass(const sz_jvm_Layout& layout) {
    std::map<std::uintptr_t, std::size_t> votes;
    for (std::size_t i = 0; i < klasses_.size();
         i += std::max<std::size_t>(1, klasses_.size() / 300)) {
        const auto ref = memory_.load<std::uint32_t>(mirror_of_[klasses_[i]] + layout.mirror_name);
        if (!ref || !*ref) {
            continue;
        }
        const auto object = static_cast<std::uintptr_t>(*ref) << shift_;
        if (const auto k = memory_.load<std::uint32_t>(object + 8)) {
            ++votes[static_cast<std::uintptr_t>(*k) << shift_];
        }
    }
    if (votes.empty()) {
        sz_jvm_layout_fail("no class mirror has a cached name");
    }
    const auto best =
            std::max_element(votes.begin(), votes.end(),
                             [](const auto& a, const auto& b) { return a.second < b.second; });
    if (!klass_set_.contains(best->first)) {
        sz_jvm_layout_fail("class names are not java.lang.String objects");
    }
    return best->first;
}

std::optional<std::string> sz_jvm_LayoutDiscovery::java_string(std::uintptr_t object,
                                                               const sz_jvm_Layout& layout) {
    const auto value = memory_.load<std::uint32_t>(object + layout.string_value);
    const auto coder = memory_.load<std::uint8_t>(object + layout.string_coder);
    if (!value || !*value || !coder || *coder > 1) {
        return std::nullopt;
    }
    const auto array = static_cast<std::uintptr_t>(*value) << shift_;
    const auto length = memory_.load<std::uint32_t>(array + 12);
    if (!length || *length > 0x1000 || !memory_.readable(array + 16, *length)) {
        return std::nullopt;
    }
    const auto* bytes = reinterpret_cast<const char*>(array + 16);
    if (*coder == 0) {
        return sz_jvm_latin1_to_utf8({bytes, *length});
    }
    return sz_jvm_utf16_to_utf8({reinterpret_cast<const char16_t*>(bytes), *length / 2});
}

std::vector<sz_jvm_FieldEntry>
sz_jvm_LayoutDiscovery::class_loader_fields(const sz_jvm_Layout& layout) {
    for (const auto k : klasses_) {
        if (layout_helper(k) <= 0) {
            continue;
        }
        const auto ref = memory_.load<std::uint32_t>(mirror_of_[k] + layout.mirror_name);
        if (!ref || !*ref) {
            continue;
        }
        const auto name = java_string(static_cast<std::uintptr_t>(*ref) << shift_, layout);
        if (name && *name == "java.lang.ClassLoader") {
            if (auto entries = fields_of(k)) {
                return *entries;
            }
            sz_jvm_layout_fail("java.lang.ClassLoader fields could not be read");
        }
    }
    sz_jvm_layout_fail("java.lang.ClassLoader has no cached mirror name");
}

std::uint32_t sz_jvm_LayoutDiscovery::derive_loader_data_field(const sz_jvm_Layout& layout) {
    std::map<std::uint32_t, std::size_t> votes;
    for (std::size_t i = 0; i < klasses_.size(); i += 50) {
        const auto k = klasses_[i];
        const auto ref = memory_.load<std::uint32_t>(mirror_of_[k] + layout.mirror_class_loader);
        if (!ref || !*ref) {
            continue;
        }
        const auto loader = static_cast<std::uintptr_t>(*ref) << shift_;
        if (!memory_.readable(loader, 0x100)) {
            continue;
        }
        const auto cld = q(k, layout.klass_loader_data);
        for (std::uint32_t o = 8; o < 0x100; o += 8) {
            if (q(loader, o) == cld) {
                ++votes[o];
            }
        }
    }
    if (votes.empty()) {
        sz_jvm_layout_fail("ClassLoader.loader_data field not found");
    }
    return std::max_element(votes.begin(), votes.end(),
                            [](const auto& a, const auto& b) { return a.second < b.second; })
            ->first;
}
