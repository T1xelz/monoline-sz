#pragma once
// Reads the game's classes through the remapper's mappings.hpp (sz::mappings),
// picking each family's loaded variant at run time. The typed wrappers in the
// generated sz_game.hpp sit on top of this. Header-only: mappings.hpp comes
// from SZ/remapper and is not part of the library build.

#include <cstdint>
#include <cstring>
#include <mutex>
#include <optional>
#include <span>
#include <stdexcept>
#include <string>
#include <string_view>
#include <unordered_map>
#include <variant>

#include "mappings.hpp"
#include "sz/jvm_attach.hpp"
#include "sz/jvm_bridge.hpp"
#include "sz/jvm_codec.hpp"

namespace sz_jvm_mapped_detail {

// Values as codec bits: int/float in the low 32 bits, long/double in all 64.
inline std::uint64_t to_bits(const sz_jvm_Value& value) {
    if (const auto* f = std::get_if<float>(&value)) {
        std::uint32_t bits;
        std::memcpy(&bits, f, sizeof bits);
        return bits;
    }
    if (const auto* d = std::get_if<double>(&value)) {
        std::uint64_t bits;
        std::memcpy(&bits, d, sizeof bits);
        return bits;
    }
    return std::visit([](const auto& x) -> std::uint64_t {
        using T = std::decay_t<decltype(x)>;
        if constexpr (std::is_integral_v<T>) return static_cast<std::uint64_t>(static_cast<std::int64_t>(x));
        else throw std::runtime_error("mapped value is not a number");
    }, value);
}

inline sz_jvm_Value from_bits(std::uint64_t bits, char type) {
    const auto low = static_cast<std::uint32_t>(bits);
    switch (type) {
    case 'Z': return low != 0;
    case 'B': return static_cast<std::int8_t>(low);
    case 'C': return static_cast<char16_t>(low);
    case 'S': return static_cast<std::int16_t>(low);
    case 'I': return static_cast<std::int32_t>(low);
    case 'J': return static_cast<std::int64_t>(bits);
    case 'F': { float f; std::memcpy(&f, &low, sizeof f); return f; }
    case 'D': { double d; std::memcpy(&d, &bits, sizeof d); return d; }
    default: throw std::runtime_error("codec result type is not a primitive");
    }
}

// mappings use internal names (a/b/C), the runtime dotted ones.
inline bool same_class(std::string_view a, std::string_view b) {
    if (a.size() != b.size()) return false;
    for (std::size_t i = 0; i < a.size(); ++i) {
        const char x = a[i] == '/' ? '.' : a[i], y = b[i] == '/' ? '.' : b[i];
        if (x != y) return false;
    }
    return true;
}

}  // namespace sz_jvm_mapped_detail

class sz_jvm_Mapped {
public:
    // stub and thread are needed only for method calls; thread must be this
    // thread, attached with sz_jvm_attach_current_thread.
    explicit sz_jvm_Mapped(const sz_jvm_Runtime& runtime, const sz_jvm_CallStub* stub = nullptr,
                           std::uintptr_t thread = 0)
        : runtime_(runtime), stub_(stub), thread_(thread) {}

    [[nodiscard]] const sz_jvm_Runtime& runtime() const noexcept { return runtime_; }
    [[nodiscard]] const sz_jvm_CallStub* stub() const noexcept { return stub_; }

    // Loaded variant of a family (-1 for ordinary classes), cached. Accepts an
    // exact match or a single matching fallback rule; throws otherwise.
    [[nodiscard]] int variant(const sz::mappings::ClassInfo& c) const {
        if (!c.family) return -1;
        const std::lock_guard lock(mutex_);
        if (const auto found = variants_.find(&c); found != variants_.end()) return found->second;
        const auto klass = runtime_.find_klass(c.name);
        const auto result = sz::mappings::detectVariant(c, runtime_.declared_fields_view(klass));
        using S = sz::mappings::DetectStatus;
        if (result.status != S::Exact && result.status != S::Rules) {
            throw std::runtime_error(std::string("variant of ") + c.key + " (" + c.name + ") not recognised");
        }
        return variants_[&c] = result.variant;
    }

    // Applies the field's ops for its owner's variant. `object` is ignored for
    // static fields. Returns the last value as read_field does.
    [[nodiscard]] sz_jvm_Value read(const sz::mappings::FieldInfo& f, sz_jvm_ObjectRef object = {}) const {
        const auto* path = path_of(f, object);
        sz_jvm_Value current = object;
        for (int i = 0; i < path->opCount; ++i) current = step(f, path->ops[i], current);
        return current;
    }

    // Stores `value` where read() would read it: the earlier ops find the
    // holder, the last one names the field. Encoded fields get the inverse of
    // their codec (sz_jvm_codec.hpp).
    void write(const sz::mappings::FieldInfo& f, sz_jvm_ObjectRef object, const sz_jvm_Value& value) const {
        if (!stub_ || !thread_) throw std::runtime_error("sz_jvm_Mapped was made without a call stub and thread");
        const auto* path = path_of(f, object);
        sz_jvm_Value current = object;
        for (int i = 0; i + 1 < path->opCount; ++i) current = step(f, path->ops[i], current);
        const auto& last = path->ops[path->opCount - 1];
        const auto field = runtime_.find_field(runtime_.find_klass(last.owner), last.name, last.desc,
                                               last.kind == sz::mappings::OpKind::GetStatic);
        if (field.is_static()) {
            sz_jvm_put_static(runtime_, *stub_, thread_, field, value);
            return;
        }
        const auto self = holder_of(f, current);
        // Encoded: store what the field's own codec decodes back to `value`.
        const auto stored = last.kind == sz::mappings::OpKind::GetEncodedField ? encode(f, last, self, value) : value;
        sz_jvm_put_field(runtime_, *stub_, thread_, self, field, stored);
    }

    // A derived value (Entity.x and the like) of `object`.
    [[nodiscard]] sz_jvm_Value derived(const sz::mappings::DerivedInfo& d, sz_jvm_ObjectRef object) const {
        auto bits = sz_jvm_mapped_detail::to_bits(read(*d.source, object));
        if (d.xorWith) bits ^= sz_jvm_mapped_detail::to_bits(read(*d.xorWith, object));
        std::uint64_t out{};
        if (!sz::mappings::runCodec(*d.program, bits, 0, out)) {
            throw std::runtime_error(std::string("malformed program for ") + d.key);
        }
        return sz_jvm_mapped_detail::from_bits(out, d.type);
    }

    // Calls a mapped method; virtual on `receiver` unless static.
    sz_jvm_Value call(const sz::mappings::MethodInfo& m, sz_jvm_ObjectRef receiver,
                      std::span<const sz_jvm_Value> args = {}) const {
        if (!stub_ || !thread_) throw std::runtime_error("sz_jvm_Mapped was made without a call stub and thread");
        const auto method = runtime_.find_method(runtime_.find_klass(m.owner->name), m.name, m.desc, m.isStatic);
        return sz_jvm_call(runtime_, *stub_, thread_, method, receiver, args);
    }

private:
    const sz::mappings::FieldPath* path_of(const sz::mappings::FieldInfo& f, sz_jvm_ObjectRef object) const {
        if (!f.isStatic && !object) throw std::runtime_error(std::string("null object for ") + f.key);
        const auto* path = sz::mappings::pathFor(f, variant(*f.owner));
        if (!path || path->opCount < 1) throw std::runtime_error(std::string("no path for ") + f.key);
        return path;
    }

    static sz_jvm_ObjectRef holder_of(const sz::mappings::FieldInfo& f, const sz_jvm_Value& current) {
        const auto* holder = std::get_if<sz_jvm_ObjectRef>(&current);
        if (!holder || !*holder) throw std::runtime_error(std::string("null holder for ") + f.key);
        return *holder;
    }

    sz_jvm_Value step(const sz::mappings::FieldInfo& f, const sz::mappings::Op& op,
                      const sz_jvm_Value& current) const {
        const auto klass = runtime_.find_klass(op.owner);
        if (op.kind == sz::mappings::OpKind::GetStatic) {
            return runtime_.read_static(runtime_.find_field(klass, op.name, op.desc, true));
        }
        const auto self = holder_of(f, current);
        const auto stored = runtime_.read_field(self, runtime_.find_field(klass, op.name, op.desc, false));
        return op.kind == sz::mappings::OpKind::GetEncodedField ? decode(f, op, self, stored) : stored;
    }

    // The decoder matching the codec object the holder carries right now.
    const sz::mappings::Decoder& decoder_for(const sz::mappings::FieldInfo& f, const sz::mappings::Op& op,
                                              sz_jvm_ObjectRef self) const {
        const auto codec_value = runtime_.read_field(self, op.codecField, op.codecDesc);
        const auto* codec = std::get_if<sz_jvm_ObjectRef>(&codec_value);
        if (!codec || !*codec) throw std::runtime_error(std::string("null codec for ") + f.key);
        const auto impl = runtime_.class_name(codec->klass);
        for (int i = 0; i < op.decoderCount; ++i) {
            const auto& decoder = op.decoders[i];
            if (decoder.impl && sz_jvm_mapped_detail::same_class(decoder.impl, impl)) return decoder;
        }
        throw std::runtime_error(std::string("unknown codec ") + impl + " for " + f.key);
    }

    sz_jvm_Value decode(const sz::mappings::FieldInfo& f, const sz::mappings::Op& op,
                        sz_jvm_ObjectRef self, const sz_jvm_Value& stored) const {
        const auto& decoder = decoder_for(f, op, self);
        std::uint64_t out{};
        if (!sz::mappings::runCodec(decoder, sz_jvm_mapped_detail::to_bits(stored), op.key, out)) {
            throw std::runtime_error(std::string("malformed codec for ") + f.key);
        }
        return sz_jvm_mapped_detail::from_bits(out, decoder.type);
    }

    // The stored value whose decoding is `value` (sz_jvm_encode, the inverse codec).
    sz_jvm_Value encode(const sz::mappings::FieldInfo& f, const sz::mappings::Op& op,
                        sz_jvm_ObjectRef self, const sz_jvm_Value& value) const {
        const auto& decoder = decoder_for(f, op, self);
        std::uint64_t out{};
        if (!sz_jvm_encode(decoder, sz_jvm_mapped_detail::to_bits(value), op.key, out)) {
            throw std::runtime_error(std::string("codec for ") + f.key + " is not invertible");
        }
        return sz_jvm_mapped_detail::from_bits(out, op.desc[0]);
    }

    const sz_jvm_Runtime& runtime_;
    const sz_jvm_CallStub* stub_;
    std::uintptr_t thread_;
    mutable std::unordered_map<const sz::mappings::ClassInfo*, int> variants_;
    mutable std::recursive_mutex mutex_;
};

// Base of the generated wrappers: a mapped object of one game class.
struct sz_jvm_MappedObject {
    const sz_jvm_Mapped* mapped{};
    sz_jvm_ObjectRef ref{};

    sz_jvm_MappedObject() = default;
    sz_jvm_MappedObject(const sz_jvm_Mapped* m, sz_jvm_ObjectRef r) : mapped(m), ref(r) {}
    // The object a global handle holds now.
    sz_jvm_MappedObject(const sz_jvm_Mapped* m, const sz_jvm_Global& g) : mapped(m), ref(g.get()) {}
    explicit operator bool() const noexcept { return mapped && ref; }
    // The same object seen as another mapped class (a superclass, say).
    template <class T> [[nodiscard]] T as() const { return T{mapped, ref}; }
    // A handle that keeps this object across GCs; read it back as T{mapped, handle}.
    [[nodiscard]] sz_jvm_Global keep(const sz_jvm_JavaVm& vm) const {
        if (!mapped || !mapped->stub()) throw std::runtime_error("keep() needs a sz_jvm_Mapped with a call stub");
        return sz_jvm_Global(mapped->runtime(), *mapped->stub(), vm, ref);
    }
};

// Conversions the wrappers use.
inline sz_jvm_ObjectRef sz_jvm_object_of(const sz_jvm_Value& value) {
    if (const auto* ref = std::get_if<sz_jvm_ObjectRef>(&value)) return *ref;
    if (std::holds_alternative<std::monostate>(value)) return {};
    throw std::runtime_error("mapped value is not an object");
}
inline std::optional<std::string> sz_jvm_string_of(const sz_jvm_Value& value) {
    if (const auto* text = std::get_if<std::string>(&value)) return *text;
    if (std::holds_alternative<std::monostate>(value)) return std::nullopt;
    throw std::runtime_error("mapped value is not a String");
}
