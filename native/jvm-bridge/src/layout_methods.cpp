// Layout measuring: Method arrays, the name and signature decoders, entry points.

#include "layout_discovery.hpp"

std::optional<sz_jvm_LayoutDiscovery::MethodArray>
sz_jvm_LayoutDiscovery::method_array_in(const sz_jvm_Registers& registers, std::uintptr_t pool,
                                        std::optional<MethodArray> known) {
    for (const auto v : registers) {
        if (!v || (v & 7) || v < 0x10000 || !memory_.readable(v, 16)) {
            continue;
        }
        const auto length = sz_jvm_layout_load<std::uint32_t>(v);
        if (!length || length > 0xffff) {
            continue;
        }
        const auto probe = std::min<std::uint32_t>(length, 64);
        if (!memory_.readable(v + 8, 8ULL * probe)) {
            continue;
        }
        std::vector<std::uintptr_t> methods(probe);
        std::memcpy(methods.data(), reinterpret_cast<const void*>(v + 8), 8ULL * probe);
        std::optional<std::uintptr_t> vtable;
        bool ok = true;
        for (const auto m : methods) {
            const auto mv = (m && !(m & 7)) ? memory_.load<std::uintptr_t>(m) : std::nullopt;
            if (!mv || *mv < vtable_lo_ || *mv >= vtable_hi_ || (vtable && *vtable != *mv)
                || !memory_.readable(m, sz_jvm_method_scan)) {
                ok = false;
                break;
            }
            vtable = *mv;
        }
        if (!ok) {
            continue;
        }
        const auto reaches = [&](std::uint32_t mo, std::uint32_t co) {
            return std::all_of(methods.begin(), methods.end(), [&](std::uintptr_t m) {
                const auto cm = q(m, mo);
                if (!cm || (cm & 7)) {
                    return false;
                }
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
        for (std::uint32_t mo = 8; mo < sz_jvm_method_scan; mo += 8) {
            for (std::uint32_t co = 8; co < 0x80; co += 8) {
                if (reaches(mo, co)) {
                    return MethodArray{v, mo, co};
                }
            }
        }
    }
    return std::nullopt;
}

std::optional<std::pair<std::uint32_t, sz_jvm_LayoutDiscovery::MethodArray>>
sz_jvm_LayoutDiscovery::find_method_array(std::uintptr_t klass, std::uintptr_t pool,
                                          const std::vector<std::uint32_t>& slots,
                                          std::optional<MethodArray> known) {
    for (const auto slot : slots) {
        const auto entry = vtable_entry(klass, slot);
        if (!entry) {
            continue;
        }
        std::optional<MethodArray> hit;
        const auto found = sz_jvm_emulate_until(
                entry, klass, 0,
                [&](const sz_jvm_Registers& r) -> std::optional<std::uintptr_t> {
                    if (auto h = method_array_in(r, pool, known)) {
                        hit = h;
                        return h->array;
                    }
                    return std::nullopt;
                },
                !known || slots.size() == 1);
        if (found && hit) {
            return std::pair{slot, *hit};
        }
    }
    return std::nullopt;
}

std::vector<std::uintptr_t> sz_jvm_LayoutDiscovery::methods_of(std::uintptr_t array) {
    const auto length = sz_jvm_layout_load<std::uint32_t>(array);
    std::vector<std::uintptr_t> methods(length);
    std::memcpy(methods.data(), reinterpret_cast<const void*>(array + 8), 8ULL * length);
    return methods;
}

std::uintptr_t sz_jvm_LayoutDiscovery::pool_symbol_address(std::uintptr_t pool,
                                                           std::uint32_t index) {
    return q(pool, cp_.symbols + 8ULL * index) & ~std::uintptr_t{1};
}

std::optional<std::vector<std::uint16_t>>
sz_jvm_LayoutDiscovery::decode_all(std::uintptr_t decoder, std::uintptr_t pool,
                                   const std::vector<std::uintptr_t>& methods) {
    std::vector<std::uint16_t> out;
    for (const auto m : methods) {
        const auto rax = sz_jvm_emulate_call(decoder, m);
        if (!rax) {
            return std::nullopt;
        }
        const auto index = static_cast<std::uint16_t>(*rax & 0xffff);
        if (!symbol(pool, index, cp_)) {
            return std::nullopt;
        }
        out.push_back(index);
    }
    return out;
}

sz_jvm_LayoutDiscovery::Decoders
sz_jvm_LayoutDiscovery::find_decoders(std::uintptr_t pool,
                                      const std::vector<std::uintptr_t>& methods) {
    const auto m0 = methods.front();
    const auto vtable = q(m0, 0);
    std::unordered_set<std::uintptr_t> virtuals;
    for (std::uint32_t s = 0; s < sz_jvm_max_vtable_slots; ++s) {
        const auto e = q(vtable, 8ULL * s);
        if (e < jvm_ || e >= image_end_) {
            break;
        }
        virtuals.insert(e);
    }
    for (std::uint32_t s = 0; s < sz_jvm_max_vtable_slots; ++s) {
        const auto entry = q(vtable, 8ULL * s);
        if (entry < jvm_ || entry >= image_end_) {
            break;
        }
        std::vector<std::uintptr_t> targets;
        for (const auto& call : sz_jvm_trace_calls(entry, m0)) {
            if (call.rcx == m0 && call.target >= jvm_ && call.target < image_end_
                && !virtuals.contains(call.target)
                && std::find(targets.begin(), targets.end(), call.target) == targets.end()) {
                targets.push_back(call.target);
            }
        }
        if (targets.size() < 2) {
            continue;
        }
        Decoders d{};
        for (const auto target : targets) {
            const auto indexes = decode_all(target, pool, methods);
            if (!indexes) {
                continue;
            }
            std::vector<std::string> texts;
            for (const auto i : *indexes) {
                texts.push_back(*symbol(pool, i, cp_));
            }
            const bool descriptors = std::all_of(texts.begin(), texts.end(), [](const auto& t) {
                return sz_jvm_method_parameter_slots(t).has_value();
            });
            bool names = std::all_of(texts.begin(), texts.end(),
                                     [](const auto& t) { return sz_jvm_is_method_name(t); });
            for (std::size_t i = 1; names && i < indexes->size(); ++i) {
                names = pool_symbol_address(pool, (*indexes)[i - 1])
                        <= pool_symbol_address(pool, (*indexes)[i]);
            }
            if (descriptors && !d.signature) {
                d.signature = target;
                d.signatures = texts;
            } else if (names && !descriptors && !d.name) {
                d.name = target;
                d.names = texts;
            }
        }
        if (d.name && d.signature) {
            d.slot = s;
            return d;
        }
    }
    sz_jvm_layout_fail("no Method virtual method calls name and signature decoders");
}

void sz_jvm_LayoutDiscovery::derive_methods(sz_jvm_Layout& layout, std::uintptr_t class_pool) {
    const auto found =
            find_method_array(class_klass_, class_pool, method_slot_order(), std::nullopt);
    if (!found) {
        sz_jvm_layout_fail("no Klass virtual method yields a method array");
    }
    const auto [slot, hit] = *found;
    layout.slot_method_array = slot;
    layout.method_const_method = hit.const_method;
    layout.const_method_constants = hit.constants;
    const auto class_methods = methods_of(hit.array);

    const auto decoders = find_decoders(class_pool, class_methods);
    layout.slot_method_print = decoders.slot;
    layout.method_name_decoder = static_cast<std::uint32_t>(decoders.name - jvm_);
    layout.method_signature_decoder = static_cast<std::uint32_t>(decoders.signature - jvm_);

    // Access flags and ConstMethod parameter size: the only pair for which
    // slots(descriptor) + (static ? 0 : 1) equals the stored size, with
    // <clinit> static, <init> not, and no bits outside the method modifiers.
    std::vector<std::pair<std::uint32_t, std::uint32_t>> pairs;
    for (std::uint32_t fo = 8; fo < sz_jvm_method_scan; fo += 2) {
        bool flags_ok = true;
        for (std::size_t i = 0; i < class_methods.size() && flags_ok; ++i) {
            const auto f = sz_jvm_layout_load<std::uint16_t>(class_methods[i] + fo);
            const auto& n = decoders.names[i];
            flags_ok =
                    !(f & ~0x1dffU) && (n != "<clinit>" || (f & 8)) && (n != "<init>" || !(f & 8));
        }
        if (!flags_ok) {
            continue;
        }
        for (std::uint32_t po = 0; po < 0x48; po += 2) {
            bool ok = true;
            for (std::size_t i = 0; i < class_methods.size() && ok; ++i) {
                const auto m = class_methods[i];
                const auto cm = q(m, hit.const_method);
                const auto slots = *sz_jvm_method_parameter_slots(decoders.signatures[i]);
                const auto receiver = (sz_jvm_layout_load<std::uint16_t>(m + fo) & 8) ? 0U : 1U;
                ok = sz_jvm_layout_load<std::uint16_t>(cm + po) == slots + receiver;
            }
            if (ok) {
                pairs.emplace_back(fo, po);
            }
        }
    }
    if (pairs.size() != 1) {
        sz_jvm_layout_fail("method flags / parameter size offsets are ambiguous");
    }
    layout.method_flags = pairs[0].first;
    layout.const_method_size_of_parameters = pairs[0].second;

    // Sample of methods from other classes for the entry points.
    std::vector<std::uintptr_t> sample = class_methods;
    const auto step = std::max<std::size_t>(1, klasses_.size() / sz_jvm_method_sample_classes);
    for (std::size_t i = 0; i < klasses_.size(); i += step) {
        const auto k = klasses_[i];
        if (k == class_klass_ || layout_helper(k) <= 0) {
            continue;
        }
        const auto pool = pool_of(k);
        if (!pool) {
            continue;
        }
        const auto other = find_method_array(k, *pool, {slot}, hit);
        if (!other) {
            continue;
        }
        const auto more = methods_of(other->second.array);
        sample.insert(sample.end(), more.begin(), more.end());
    }
    derive_entries(layout, sample);
    layout.klass_method_count = derive_method_count(layout, class_methods.size());
}

void sz_jvm_LayoutDiscovery::derive_entries(sz_jvm_Layout& layout,
                                            const std::vector<std::uintptr_t>& sampled) {
    // Methods of classes that are loaded but not linked have no entry
    // points yet (all zero); measure on linked methods only.
    std::vector<std::uintptr_t> methods;
    for (const auto m : sampled) {
        std::size_t code_words = 0;
        for (std::uint32_t o = 8; o < sz_jvm_method_scan; o += 8) {
            code_words += sz_jvm_is_executable(q(m, o));
        }
        if (code_words >= 3) {
            methods.push_back(m);
        }
    }
    if (methods.size() < 50) {
        sz_jvm_layout_fail("too few linked methods to measure entry points");
    }
    std::vector<std::uint32_t> code_offsets;
    std::map<std::uint32_t, std::size_t> distinct;
    for (std::uint32_t o = 8; o < sz_jvm_method_scan; o += 8) {
        if (o == layout.method_const_method || o == (layout.method_flags & ~7U)) {
            continue;
        }
        std::unordered_set<std::uintptr_t> values;
        bool all = true;
        for (const auto m : methods) {
            const auto v = q(m, o);
            if (!sz_jvm_is_executable(v)) {
                all = false;
                break;
            }
            values.insert(v);
        }
        if (all) {
            code_offsets.push_back(o);
            distinct[o] = values.size();
        }
    }
    if (code_offsets.size() < 3) {
        sz_jvm_layout_fail("Method entry points not found");
    }
    // i2i: one interpreter entry per method kind, so the fewest values.
    const auto i2i =
            std::min_element(distinct.begin(), distinct.end(), [](const auto& a, const auto& b) {
                return a.second < b.second;
            })->first;
    if (distinct[i2i] > 64) {
        sz_jvm_layout_fail("Method i2i entry is ambiguous");
    }
    const auto same_as_i2i = [&](std::uint32_t o) {
        return std::count_if(methods.begin(), methods.end(),
                             [&](std::uintptr_t m) { return q(m, o) == q(m, i2i); });
    };
    std::vector<std::uint32_t> interpreted, compiled;
    for (const auto o : code_offsets) {
        if (o == i2i) {
            continue;
        }
        const auto same = static_cast<std::size_t>(same_as_i2i(o));
        if (same * 2 >= methods.size()) {
            interpreted.push_back(o);
        } else if (same == 0) {
            compiled.push_back(o);
        }
    }
    if (interpreted.size() != 1) {
        sz_jvm_layout_fail("Method from_interpreted entry is ambiguous");
    }
    if (compiled.size() != 1) {
        sz_jvm_layout_fail("Method from_compiled entry is ambiguous");
    }
    layout.method_i2i_entry = i2i;
    layout.method_from_interpreted_entry = interpreted[0];
    layout.method_from_compiled_entry = compiled[0];

    // nmethod*: zero or the start of the code blob holding from_compiled.
    std::vector<std::uint32_t> code;
    for (std::uint32_t o = 8; o < sz_jvm_method_scan; o += 8) {
        if (o == layout.method_const_method || o == i2i || o == interpreted[0]
            || o == compiled[0]) {
            continue;
        }
        std::size_t set = 0;
        bool ok = true;
        for (const auto m : methods) {
            const auto v = q(m, o);
            if (!v) {
                continue;
            }
            const auto entry = q(m, compiled[0]);
            ok = v < entry && entry - v < 0x10000 && q(m, interpreted[0]) != q(m, i2i);
            if (!ok) {
                break;
            }
            ++set;
        }
        if (ok && set) {
            code.push_back(o);
        }
    }
    if (code.size() != 1) {
        sz_jvm_layout_fail("Method nmethod offset is ambiguous (no compiled method sampled?)");
    }
    layout.method_code = code[0];

    // Native methods carry their implementation right after the Method.
    std::vector<std::uintptr_t> natives;
    for (const auto m : methods) {
        if (sz_jvm_layout_load<std::uint16_t>(m + layout.method_flags) & 0x100) {
            natives.push_back(m);
        }
    }
    if (natives.empty()) {
        sz_jvm_layout_fail("no native method sampled");
    }
    const auto last = std::max({layout.method_const_method, layout.method_flags & ~7U, i2i,
                                interpreted[0], compiled[0], code[0]});
    for (std::uint32_t o = last + 8; o < 0x100; o += 8) {
        if (std::all_of(natives.begin(), natives.end(),
                        [&](std::uintptr_t m) { return sz_jvm_is_executable(q(m, o)); })) {
            layout.method_native_function = o;
            return;
        }
    }
    sz_jvm_layout_fail("Method native function offset not found");
}

std::uint32_t sz_jvm_LayoutDiscovery::derive_method_count(const sz_jvm_Layout& layout,
                                                          std::size_t class_count) {
    std::vector<std::uint32_t> alive;
    for (std::uint32_t o = 0; o < sz_jvm_klass_scan; o += 2) {
        if (sz_jvm_layout_load<std::uint16_t>(class_klass_ + o) == class_count) {
            alive.push_back(o);
        }
    }
    const auto step = std::max<std::size_t>(1, klasses_.size() / 60);
    std::size_t checked = 0;
    for (std::size_t i = 0; i < klasses_.size() && checked < 25 && !alive.empty(); i += step) {
        const auto k = klasses_[i];
        if (k == class_klass_ || layout_helper(k) <= 0) {
            continue;
        }
        const auto pool = pool_of(k);
        if (!pool) {
            continue;
        }
        const auto found = find_method_array(
                k, *pool, {layout.slot_method_array},
                MethodArray{0, layout.method_const_method, layout.const_method_constants});
        if (!found) {
            continue;
        }
        ++checked;
        const auto length = sz_jvm_layout_load<std::uint32_t>(found->second.array);
        std::erase_if(alive, [&](std::uint32_t o) {
            return sz_jvm_layout_load<std::uint16_t>(k + o) != length;
        });
        if (alive.size() == 1 && checked >= 4) {
            break;
        }
    }
    if (alive.size() != 1) {
        sz_jvm_layout_fail("method count offset is ambiguous");
    }
    return alive.front();
}
