// sz_jvm_Mapped: the remapper's field paths, codecs and methods run against the live JVM.

#include <cstring>
#include <stdexcept>
#include <string>
#include <string_view>
#include <type_traits>
#include <variant>

#include "sz/jvm_codec.hpp"
#include "sz/jvm_mapped.hpp"

// A value as codec bits: int and float in the low 32 bits, long and double in all 64.
static std::uint64_t sz_jvm_to_bits(const sz_jvm_Value& value) {
    if (const auto* number = std::get_if<float>(&value)) {
        std::uint32_t bits{};
        std::memcpy(&bits, number, sizeof bits);
        return bits;
    }
    if (const auto* number = std::get_if<double>(&value)) {
        std::uint64_t bits{};
        std::memcpy(&bits, number, sizeof bits);
        return bits;
    }
    return std::visit(
            [](const auto& number) -> std::uint64_t {
                using T = std::decay_t<decltype(number)>;
                if constexpr (std::is_integral_v<T>) {
                    return static_cast<std::uint64_t>(static_cast<std::int64_t>(number));
                } else {
                    throw std::runtime_error("mapped value is not a number");
                }
            },
            value);
}

// Codec bits as a value of the JVM primitive type `type`.
static sz_jvm_Value sz_jvm_from_bits(std::uint64_t bits, char type) {
    const auto low = static_cast<std::uint32_t>(bits);
    switch (type) {
    case 'Z':
        return low != 0;
    case 'B':
        return static_cast<std::int8_t>(low);
    case 'C':
        return static_cast<char16_t>(low);
    case 'S':
        return static_cast<std::int16_t>(low);
    case 'I':
        return static_cast<std::int32_t>(low);
    case 'J':
        return static_cast<std::int64_t>(bits);
    case 'F': {
        float number{};
        std::memcpy(&number, &low, sizeof number);
        return number;
    }
    case 'D': {
        double number{};
        std::memcpy(&number, &bits, sizeof number);
        return number;
    }
    default:
        throw std::runtime_error("codec result type is not a primitive");
    }
}

// Mappings use internal names (a/b/C), the runtime dotted ones (a.b.C).
static bool sz_jvm_same_class(std::string_view first, std::string_view second) {
    if (first.size() != second.size()) {
        return false;
    }
    for (std::size_t index = 0; index < first.size(); ++index) {
        const char a = first[index] == '/' ? '.' : first[index];
        const char b = second[index] == '/' ? '.' : second[index];
        if (a != b) {
            return false;
        }
    }
    return true;
}

static sz_jvm_ObjectRef sz_jvm_holder_of(const sz_mappings_Field& field,
                                         const sz_jvm_Value& current) {
    const auto* holder = std::get_if<sz_jvm_ObjectRef>(&current);
    if (!holder || !*holder) {
        throw std::runtime_error(std::string("null holder for ") + field.key);
    }
    return *holder;
}

sz_jvm_Mapped::sz_jvm_Mapped(const sz_jvm_Runtime& runtime, const sz_jvm_CallStub* stub,
                             std::uintptr_t thread)
    : runtime_(runtime), stub_(stub), thread_(thread) {}

const sz_jvm_Runtime& sz_jvm_Mapped::runtime() const noexcept {
    return runtime_;
}

const sz_jvm_CallStub* sz_jvm_Mapped::stub() const noexcept {
    return stub_;
}

int sz_jvm_Mapped::variant(const sz_mappings_Class& mapped_class) const {
    if (!mapped_class.is_family) {
        return -1;
    }

    const std::lock_guard lock(mutex_);
    if (const auto found = variants_.find(&mapped_class); found != variants_.end()) {
        return found->second;
    }

    const auto klass = runtime_.find_klass(mapped_class.name);
    const auto detected =
            sz_mappings_detect_variant(mapped_class, runtime_.declared_fields_view(klass));
    if (detected.status != sz_mappings_DetectStatus::exact
        && detected.status != sz_mappings_DetectStatus::rules) {
        throw std::runtime_error(std::string("variant of ") + mapped_class.key + " ("
                                 + mapped_class.name + ") not recognised");
    }
    variants_[&mapped_class] = detected.variant;
    return detected.variant;
}

sz_jvm_Value sz_jvm_Mapped::read(const sz_mappings_Field& field, sz_jvm_ObjectRef object) const {
    const auto& path = path_of(field, object);
    sz_jvm_Value current = object;
    for (int index = 0; index < path.op_count; ++index) {
        current = step(field, path.ops[index], current);
    }
    return current;
}

void sz_jvm_Mapped::write(const sz_mappings_Field& field, sz_jvm_ObjectRef object,
                          const sz_jvm_Value& value) const {
    require_calls();
    const auto& path = path_of(field, object);
    sz_jvm_Value current = object;
    for (int index = 0; index + 1 < path.op_count; ++index) {
        current = step(field, path.ops[index], current);
    }

    const auto& last = path.ops[path.op_count - 1];
    const bool is_static = last.kind == sz_mappings_OpKind::get_static;
    const auto target = runtime_.find_field(runtime_.find_klass(last.owner), last.name,
                                            last.descriptor, is_static);
    if (target.is_static()) {
        sz_jvm_put_static(runtime_, *stub_, thread_, target, value);
        return;
    }

    const auto self = sz_jvm_holder_of(field, current);
    // An encoded field stores what its own codec decodes back to `value`.
    const auto stored = last.kind == sz_mappings_OpKind::get_encoded_field
                                ? encode(field, last, self, value)
                                : value;
    sz_jvm_put_field(runtime_, *stub_, thread_, self, target, stored);
}

sz_jvm_Value sz_jvm_Mapped::derived(const sz_mappings_Derived& derived,
                                    sz_jvm_ObjectRef object) const {
    auto bits = sz_jvm_to_bits(read(*derived.source, object));
    if (derived.xor_with) {
        bits ^= sz_jvm_to_bits(read(*derived.xor_with, object));
    }
    std::uint64_t out{};
    if (!sz_mappings_run_codec(*derived.program, bits, 0, out)) {
        throw std::runtime_error(std::string("malformed program for ") + derived.key);
    }
    return sz_jvm_from_bits(out, derived.type);
}

sz_jvm_Value sz_jvm_Mapped::call(const sz_mappings_Method& method, sz_jvm_ObjectRef receiver,
                                 std::span<const sz_jvm_Value> arguments) const {
    require_calls();
    const auto klass = runtime_.find_klass(method.owner->name);
    const auto target =
            runtime_.find_method(klass, method.name, method.descriptor, method.is_static);
    return sz_jvm_call(runtime_, *stub_, thread_, target, receiver, arguments);
}

void sz_jvm_Mapped::require_calls() const {
    if (!stub_ || !thread_) {
        throw std::runtime_error("sz_jvm_Mapped was made without a call stub and thread");
    }
}

const sz_mappings_FieldPath& sz_jvm_Mapped::path_of(const sz_mappings_Field& field,
                                                    sz_jvm_ObjectRef object) const {
    if (!field.is_static && !object) {
        throw std::runtime_error(std::string("null object for ") + field.key);
    }
    const auto* path = sz_mappings_path_for(field, variant(*field.owner));
    if (!path || path->op_count < 1) {
        throw std::runtime_error(std::string("no path for ") + field.key);
    }
    return *path;
}

sz_jvm_Value sz_jvm_Mapped::step(const sz_mappings_Field& field, const sz_mappings_Op& op,
                                 const sz_jvm_Value& current) const {
    const auto klass = runtime_.find_klass(op.owner);
    if (op.kind == sz_mappings_OpKind::get_static) {
        return runtime_.read_static(runtime_.find_field(klass, op.name, op.descriptor, true));
    }

    const auto self = sz_jvm_holder_of(field, current);
    const auto stored =
            runtime_.read_field(self, runtime_.find_field(klass, op.name, op.descriptor, false));
    if (op.kind == sz_mappings_OpKind::get_encoded_field) {
        return decode(field, op, self, stored);
    }
    return stored;
}

// The decoder matching the codec object the holder carries right now.
const sz_mappings_Decoder& sz_jvm_Mapped::decoder_for(const sz_mappings_Field& field,
                                                      const sz_mappings_Op& op,
                                                      sz_jvm_ObjectRef self) const {
    const auto codec_value = runtime_.read_field(self, op.codec_field, op.codec_descriptor);
    const auto* codec = std::get_if<sz_jvm_ObjectRef>(&codec_value);
    if (!codec || !*codec) {
        throw std::runtime_error(std::string("null codec for ") + field.key);
    }

    const auto impl = runtime_.class_name(codec->klass);
    for (int index = 0; index < op.decoder_count; ++index) {
        const auto& decoder = op.decoders[index];
        if (decoder.impl && sz_jvm_same_class(decoder.impl, impl)) {
            return decoder;
        }
    }
    throw std::runtime_error("unknown codec " + impl + " for " + field.key);
}

sz_jvm_Value sz_jvm_Mapped::decode(const sz_mappings_Field& field, const sz_mappings_Op& op,
                                   sz_jvm_ObjectRef self, const sz_jvm_Value& stored) const {
    const auto& decoder = decoder_for(field, op, self);
    std::uint64_t out{};
    if (!sz_mappings_run_codec(decoder, sz_jvm_to_bits(stored), op.key, out)) {
        throw std::runtime_error(std::string("malformed codec for ") + field.key);
    }
    return sz_jvm_from_bits(out, decoder.type);
}

// The stored value whose decoding is `value`.
sz_jvm_Value sz_jvm_Mapped::encode(const sz_mappings_Field& field, const sz_mappings_Op& op,
                                   sz_jvm_ObjectRef self, const sz_jvm_Value& value) const {
    const auto& decoder = decoder_for(field, op, self);
    std::uint64_t out{};
    if (!sz_jvm_encode(decoder, sz_jvm_to_bits(value), op.key, out)) {
        throw std::runtime_error(std::string("codec for ") + field.key + " is not invertible");
    }
    return sz_jvm_from_bits(out, op.descriptor[0]);
}

sz_jvm_MappedObject::sz_jvm_MappedObject(const sz_jvm_Mapped* mapped_by, sz_jvm_ObjectRef object)
    : mapped(mapped_by), ref(object) {}

sz_jvm_MappedObject::sz_jvm_MappedObject(const sz_jvm_Mapped* mapped_by,
                                         const sz_jvm_Global& handle)
    : mapped(mapped_by), ref(handle.get()) {}

sz_jvm_MappedObject::operator bool() const noexcept {
    return mapped && ref;
}

sz_jvm_Global sz_jvm_MappedObject::keep(const sz_jvm_JavaVm& vm) const {
    if (!mapped || !mapped->stub()) {
        throw std::runtime_error("keep() needs a sz_jvm_Mapped with a call stub");
    }
    return sz_jvm_Global(mapped->runtime(), *mapped->stub(), vm, ref);
}

sz_jvm_ObjectRef sz_jvm_object_of(const sz_jvm_Value& value) {
    if (const auto* object = std::get_if<sz_jvm_ObjectRef>(&value)) {
        return *object;
    }
    if (std::holds_alternative<std::monostate>(value)) {
        return {};
    }
    throw std::runtime_error("mapped value is not an object");
}

std::optional<std::string> sz_jvm_string_of(const sz_jvm_Value& value) {
    if (const auto* text = std::get_if<std::string>(&value)) {
        return *text;
    }
    if (std::holds_alternative<std::monostate>(value)) {
        return std::nullopt;
    }
    throw std::runtime_error("mapped value is not a String");
}
