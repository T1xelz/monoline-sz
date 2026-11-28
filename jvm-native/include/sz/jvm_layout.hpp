#pragma once

#include <cstdint>
#include <string>

// Offsets and slots of the protected HotSpot build loaded in this process.
//
// None of these values is compiled in. sz_jvm_discover_layout() measures them
// from invariants of the running JVM (Klass/mirror back-pointers, the single
// superclass root, class-loader lists, java.lang.Class fields) and from
// emulating Klass virtual methods until a register holds a validated
// structure. A rebuilt jvm.dll therefore needs no new RVAs or offsets.
//
// The same algorithm exists in Python (sza/jvm_layout.py), which caches its
// result in data/jvm_layout.json; both must agree for the same jvm.dll.
struct sz_jvm_Layout {
    std::uint32_t narrow_shift{};          // compressed oop/klass shift, base 0

    std::uint32_t klass_next{};            // Klass* in ClassLoaderData list
    std::uint32_t klass_loader_data{};     // ClassLoaderData*
    std::uint32_t klass_mirror{};          // oop java.lang.Class mirror
    std::uint32_t klass_super{};           // Klass* superclass
    std::uint32_t klass_array_element{};   // ObjArrayKlass element Klass*
    std::uint32_t klass_field_count{};     // u16 Java field count

    std::uint32_t mirror_klass{};          // injected Klass* in java.lang.Class
    std::uint32_t mirror_name{};           // java.lang.Class.name (narrow)
    std::uint32_t mirror_class_loader{};   // java.lang.Class.classLoader (narrow)

    std::uint32_t string_value{};          // java.lang.String.value (narrow byte[])
    std::uint32_t string_coder{};          // java.lang.String.coder (byte)

    std::uint32_t loader_data_classes{};   // ClassLoaderData Klass list head
    std::uint32_t class_loader_data{};     // injected ClassLoaderData* in ClassLoader
    std::uint32_t class_loader_scl{};      // static ClassLoader.scl in its mirror

    std::uint32_t cp_tags{};               // ConstantPool Array<u1>* tags
    std::uint32_t cp_holder{};             // ConstantPool InstanceKlass* holder
    std::uint32_t cp_symbols{};            // first ConstantPool entry
    std::uint32_t cp_utf8_tag{};           // permuted JVM_CONSTANT_Utf8 tag value
    std::uint32_t symbol_header{};         // bytes before Symbol text

    std::uint32_t slot_constant_pool{};    // Klass vtable slot yielding the pool
    std::uint32_t slot_field_array{};      // Klass vtable slot yielding FieldInfo

    std::uint32_t field_stride{};          // u16 words per FieldInfo record
    std::uint32_t field_flags{};           // word index of access flags
    std::uint32_t field_name{};            // word index of name CP index
    std::uint32_t field_signature{};       // word index of signature CP index
    std::uint32_t field_offset{};          // word index of packed offset
    std::uint32_t field_initval{};         // word index of ConstantValue index

    // Methods. Measured on java.lang.Class and a sample of loaded classes.
    std::uint32_t slot_method_array{};     // Klass vtable slot yielding Array<Method*>
    std::uint32_t slot_method_print{};     // Method vtable slot of print_value_on
    std::uint32_t klass_method_count{};    // u16 length of the method array
    std::uint32_t method_name_decoder{};   // jvm.dll RVA: u16 name CP index of a Method*
    std::uint32_t method_signature_decoder{};  // jvm.dll RVA: u16 signature CP index
    std::uint32_t method_const_method{};   // ConstMethod*
    std::uint32_t const_method_constants{};    // ConstantPool* in ConstMethod
    std::uint32_t const_method_size_of_parameters{};  // u16 parameter slots incl. receiver
    std::uint32_t method_flags{};          // u16 Java access flags (AccessFlags low half)
    std::uint32_t method_i2i_entry{};      // interpreter entry for the method kind
    std::uint32_t method_from_interpreted_entry{};  // i2i, or i2c adapter when compiled
    std::uint32_t method_from_compiled_entry{};     // c2i adapter, or nmethod entry
    std::uint32_t method_code{};           // nmethod* while compiled, else 0
    std::uint32_t method_native_function{};  // native methods: implementation pointer

    [[nodiscard]] bool operator==(const sz_jvm_Layout&) const = default;
};

// Measures the layout of the jvm.dll loaded in the current process.
// Throws std::runtime_error naming the member that could not be derived.
[[nodiscard]] sz_jvm_Layout sz_jvm_discover_layout();

// Layout of this process, measured once and then shared.
[[nodiscard]] const sz_jvm_Layout& sz_jvm_process_layout();

// One "name=value" line per member, in the key names of data/jvm_layout.json.
[[nodiscard]] std::string sz_jvm_layout_to_string(const sz_jvm_Layout& layout);
