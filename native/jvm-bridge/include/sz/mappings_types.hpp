#pragma once

// Types of the remapper's mappings.hpp. The remapper writes only data (which
// class is which, how to read each field in each variant, how numbers are
// encoded); this header says what that data means and runs it.
//
// Names are JVM internal names and descriptors: "a/b/C", "(I)V".

#include <cstdint>
#include <string_view>

struct sz_mappings_FieldRef {
    const char* name;
    const char* descriptor;
    bool is_static;
};

// One variant of a class family. `fields` is the full declared field set
// (an exact match); `present` and `absent` are the fallback rule used when the
// field set drifted: all present fields exist and no absent field does.
struct sz_mappings_Variant {
    int variant;

    const sz_mappings_FieldRef* fields;
    int field_count;

    const sz_mappings_FieldRef* present;
    int present_count;

    const sz_mappings_FieldRef* absent;
    int absent_count;
};

struct sz_mappings_Class {
    const char* key;
    const char* name;
    bool is_family;
    bool is_present;

    // Families only; nullptr and 0 for ordinary classes.
    const sz_mappings_Variant* variants;
    int variant_count;
};

struct sz_mappings_Method {
    const char* key;
    const sz_mappings_Class* owner;
    const char* name;
    const char* descriptor;
    bool is_static;
};

// ---- number codecs ------------------------------------------------------------------------

// A decode program is postfix code over 64-bit slots. Ints are sign-extended,
// floats and doubles travel as raw IEEE bits. JVM semantics: wrapping
// arithmetic, shift counts masked.
enum class sz_mappings_CodecOp : std::uint8_t {
    value,
    key,
    iconst,
    lconst,
    iadd,
    isub,
    imul,
    iand,
    ior,
    ixor,
    ishl,
    ishr,
    iushr,
    ineg,
    ladd,
    lsub,
    lmul,
    land,
    lor,
    lxor,
    lshl,
    lshr,
    lushr,
    lneg,
    i2l,
    l2i,
    i2b,
    i2c,
    i2s,
};

struct sz_mappings_CodecInsn {
    sz_mappings_CodecOp op;
    std::int64_t operand;
};

// `impl` is the class of the codec object the field refers to; `type` is the
// JVM type of the value: 'I', 'J', 'F' or 'D'.
struct sz_mappings_Decoder {
    const char* impl;
    char type;
    const sz_mappings_CodecInsn* insns;
    int count;
    int max_stack;
};

// Runs `decoder` on the stored bits of a value (int and float in the low 32
// bits) and puts the decoded bits, in the same form, in `out`. False when the
// program is malformed.
[[nodiscard]] bool sz_mappings_run_codec(const sz_mappings_Decoder& decoder,
                                         std::uint64_t value_bits, std::int32_t key,
                                         std::uint64_t& out);

// ---- reading fields -----------------------------------------------------------------------

// Reading a value applies the ops of its path in order; each op reads from the
// object the previous one gave (get_static needs none).
enum class sz_mappings_OpKind : std::uint8_t {
    get_static,         // owner.name
    get_field,          // current.name
    get_encoded_field,  // decode(current.name, key), decoder chosen by the class of codec_field
};

struct sz_mappings_Op {
    sz_mappings_OpKind kind;
    const char* owner;
    const char* name;
    const char* descriptor;

    // get_encoded_field only: the field of the same object that holds the
    // codec object, the key, and one decoder per codec class.
    const char* codec_field;
    const char* codec_descriptor;
    std::int32_t key;
    const sz_mappings_Decoder* decoders;
    int decoder_count;
};

// A field the game keeps behind a holder object. The ops already read it;
// this is what calling the holder's getter or setter instead needs.
struct sz_mappings_Holder {
    const char* owner;
    const char* field;
    const char* field_descriptor;
    bool is_field_static;

    const char* interface_name;
    const char* impl;
    const char* impl_field;
    const char* impl_field_descriptor;

    bool has_slot_key;
    std::int32_t slot_key;

    const char* getter_name;
    const char* getter_descriptor;
    std::int32_t key_a;
    std::int32_t key_b;

    // nullptr when the holder has no setter.
    const char* setter_name;
    const char* setter_descriptor;
};

enum class sz_mappings_PathKind : std::uint8_t {
    direct,
    holder,
};

struct sz_mappings_FieldPath {
    int variant;  // -1 for ordinary classes
    sz_mappings_PathKind kind;
    const sz_mappings_Op* ops;
    int op_count;
    const sz_mappings_Holder* holder;  // holder paths only
};

struct sz_mappings_Field {
    const char* key;
    const sz_mappings_Class* owner;
    const char* descriptor;
    bool is_static;

    // One path per variant of the owner, or one with variant -1.
    const sz_mappings_FieldPath* paths;
    int path_count;
};

// steps[0] is static; each next step reads from the value of the one before.
// Every step picks its path by the variant of its own owner class.
struct sz_mappings_Chain {
    const char* key;
    const char* description;
    const sz_mappings_Class* result;
    const char* result_descriptor;
    const sz_mappings_Field* const* steps;
    int step_count;
};

// A value the game stores split over fields: bits = bits(source) ^
// bits(xor_with) (xor_with may be nullptr), value = run_codec(program, bits, 0).
// Both fields belong to the same object.
struct sz_mappings_Derived {
    const char* key;
    const sz_mappings_Class* owner;
    char type;
    const sz_mappings_Field* source;
    const sz_mappings_Field* xor_with;
    const sz_mappings_Decoder* program;
};

// ---- variant detection --------------------------------------------------------------------

// exact: the declared fields equal one known variant (the only fully trusted
// result). rules: no exact match, one fallback rule matches. unknown and
// ambiguous: no usable answer. plain: not a family, variant -1.
enum class sz_mappings_DetectStatus : std::uint8_t {
    plain,
    exact,
    rules,
    unknown,
    ambiguous,
};

struct sz_mappings_Detected {
    sz_mappings_DetectStatus status;
    int variant;
};

template <class Field>
bool sz_mappings_is_field(const Field& field, const sz_mappings_FieldRef& reference) {
    return field.is_static() == reference.is_static
           && std::string_view(field.name) == reference.name
           && std::string_view(field.descriptor) == reference.descriptor;
}

template <class Fields>
bool sz_mappings_has_field(const Fields& declared, const sz_mappings_FieldRef& reference) {
    for (const auto& field : declared) {
        if (sz_mappings_is_field(field, reference)) {
            return true;
        }
    }
    return false;
}

template <class Fields>
bool sz_mappings_has_all(const Fields& declared, const sz_mappings_FieldRef* references,
                         int count) {
    for (int index = 0; index < count; ++index) {
        if (!sz_mappings_has_field(declared, references[index])) {
            return false;
        }
    }
    return true;
}

template <class Fields>
bool sz_mappings_has_none(const Fields& declared, const sz_mappings_FieldRef* references,
                          int count) {
    for (int index = 0; index < count; ++index) {
        if (sz_mappings_has_field(declared, references[index])) {
            return false;
        }
    }
    return true;
}

// Which variant of its family a loaded class is, by its declared fields.
// `declared` is the class's own fields, for example
// sz_jvm_Runtime::declared_fields_view(klass); its elements need `name`,
// `descriptor` and `is_static()`.
template <class Fields>
sz_mappings_Detected sz_mappings_detect_variant(const sz_mappings_Class& mapped,
                                                const Fields& declared) {
    if (!mapped.is_family) {
        return {sz_mappings_DetectStatus::plain, -1};
    }

    int declared_count = 0;
    for ([[maybe_unused]] const auto& field : declared) {
        ++declared_count;
    }

    int exact = -1;
    int exact_matches = 0;
    int rule = -1;
    int rule_matches = 0;
    for (int index = 0; index < mapped.variant_count; ++index) {
        const sz_mappings_Variant& variant = mapped.variants[index];

        if (variant.field_count == declared_count
            && sz_mappings_has_all(declared, variant.fields, variant.field_count)) {
            exact = variant.variant;
            ++exact_matches;
        }

        if (sz_mappings_has_all(declared, variant.present, variant.present_count)
            && sz_mappings_has_none(declared, variant.absent, variant.absent_count)) {
            rule = variant.variant;
            ++rule_matches;
        }
    }

    if (exact_matches == 1) {
        return {sz_mappings_DetectStatus::exact, exact};
    }
    if (rule_matches == 1) {
        return {sz_mappings_DetectStatus::rules, rule};
    }
    const auto status = rule_matches == 0 ? sz_mappings_DetectStatus::unknown
                                          : sz_mappings_DetectStatus::ambiguous;
    return {status, -1};
}

// The path of a field for the given variant of its owner (-1 for ordinary
// classes), or nullptr.
constexpr const sz_mappings_FieldPath* sz_mappings_path_for(const sz_mappings_Field& field,
                                                            int variant) {
    for (int index = 0; index < field.path_count; ++index) {
        if (field.paths[index].variant == variant) {
            return &field.paths[index];
        }
    }
    return nullptr;
}
