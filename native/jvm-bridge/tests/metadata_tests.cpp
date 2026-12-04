#include <Windows.h>

#include <array>
#include <cstring>
#include <iostream>
#include <stdexcept>
#include <string>
#include <string_view>

#include "emulator.hpp"
#include "sz/jvm_bridge.hpp"
#include "sz/jvm_metadata.hpp"

static void require(bool condition, std::string_view message) {
    if (!condition) {
        throw std::runtime_error(std::string(message));
    }
}

template <typename Function>
static void require_throws(Function&& function, std::string_view message) {
    try {
        function();
    } catch (const std::invalid_argument&) {
        return;
    }
    throw std::runtime_error(std::string(message));
}

static void test_class_name_normalization() {
    require(sz_jvm_normalize_class_name("org/lwjgl/Version") == "org.lwjgl.Version",
            "slash-separated class names should normalize to dotted names");
    require(sz_jvm_normalize_class_name("[Ljava/lang/String;") == "[Ljava.lang.String;",
            "array descriptors should normalize their internal class name");
    require(sz_jvm_normalize_class_name("already.dotted") == "already.dotted",
            "dotted names should remain unchanged");
}

static void test_array_element_sizes() {
    require(sz_jvm_array_element_size("[Z") == 1, "boolean array elements are one byte");
    require(sz_jvm_array_element_size("[B") == 1, "byte array elements are one byte");
    require(sz_jvm_array_element_size("[C") == 2, "char array elements are two bytes");
    require(sz_jvm_array_element_size("[S") == 2, "short array elements are two bytes");
    require(sz_jvm_array_element_size("[I") == 4, "int array elements are four bytes");
    require(sz_jvm_array_element_size("[F") == 4, "float array elements are four bytes");
    require(sz_jvm_array_element_size("[J") == 8, "long array elements are eight bytes");
    require(sz_jvm_array_element_size("[D") == 8, "double array elements are eight bytes");
    require(sz_jvm_array_element_size("[Ljava/lang/String;") == 4,
            "compressed reference array elements are four bytes");
    require(sz_jvm_array_element_size("[[I") == 4,
            "nested array elements are compressed references");
}

static void test_invalid_array_descriptors() {
    require_throws([] { (void)sz_jvm_array_element_size(""); },
                   "empty descriptor should be rejected");
    require_throws([] { (void)sz_jvm_array_element_size("I"); },
                   "non-array descriptor should be rejected");
    require_throws([] { (void)sz_jvm_array_element_size("["); },
                   "missing component type should be rejected");
    require_throws([] { (void)sz_jvm_array_element_size("[V"); }, "void arrays should be rejected");
    require_throws([] { (void)sz_jvm_array_element_size("[L;"); },
                   "empty reference type should be rejected");
    require_throws([] { (void)sz_jvm_array_element_size("[Lpkg/Type;;"); },
                   "invalid semicolon in reference type should be rejected");
    require_throws([] { (void)sz_jvm_array_element_size("[Ljava.lang.String;"); },
                   "dotted class names are invalid in JVM descriptors");
}

static void test_string_decoding() {
    const std::string latin1{static_cast<char>(0x41), static_cast<char>(0xE9),
                             static_cast<char>(0xFF)};
    require(sz_jvm_latin1_to_utf8(latin1) == "A\xC3\xA9\xC3\xBF",
            "Latin-1 strings should convert to UTF-8");

    const std::array<char16_t, 4> utf16{u'A', u'\u03A9', static_cast<char16_t>(0xD83D),
                                        static_cast<char16_t>(0xDE00)};
    require(sz_jvm_utf16_to_utf8(utf16) == "A\xCE\xA9\xF0\x9F\x98\x80",
            "UTF-16 BMP and surrogate-pair characters should convert to UTF-8");

    const std::array<char16_t, 1> high_surrogate{static_cast<char16_t>(0xD800)};
    require_throws([&] { (void)sz_jvm_utf16_to_utf8(high_surrogate); },
                   "unpaired high surrogates should be rejected");
    const std::array<char16_t, 1> low_surrogate{static_cast<char16_t>(0xDC00)};
    require_throws([&] { (void)sz_jvm_utf16_to_utf8(low_surrogate); },
                   "unpaired low surrogates should be rejected");
}

static void test_value_records() {
    sz_jvm_Field instance_field{};
    instance_field.flags = 0x1;
    require(!instance_field.is_static(), "ordinary field should be non-static");
    instance_field.flags = 0x9;
    require(instance_field.is_static(), "static modifier bit should be recognized");

    require(!static_cast<bool>(sz_jvm_ObjectRef{}), "empty object reference should be false");
    require(static_cast<bool>(sz_jvm_ObjectRef{0x1000, 0x2000}),
            "non-null object reference should be true");

    const sz_jvm_Value null_value = std::monostate{};
    const sz_jvm_Value integer_value = std::int32_t{42};
    require(std::holds_alternative<std::monostate>(null_value),
            "null references should have a representable empty value");
    require(std::get<std::int32_t>(integer_value) == 42,
            "primitive values should retain their declared variant type");
}

static void test_local_hotspot_helper_emulation() {
    auto* code = static_cast<std::uint8_t*>(
            VirtualAlloc(nullptr, 0x1000, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE));
    require(code != nullptr, "test machine code page should allocate");

    constexpr std::uintptr_t expected_r8 = 0x1122334455667788ULL;
    code[0] = 0x49;
    code[1] = 0xB8;
    std::memcpy(code + 2, &expected_r8, sizeof(expected_r8));
    code[16] = 0x90;

    const auto entry = reinterpret_cast<std::uintptr_t>(code);
    const auto r8 = sz_jvm_emulate_hotspot_helper(entry, entry + 10, 0, 0, true, false);
    require(r8 == expected_r8, "emulator should run in-process code and return its R8 result");

    constexpr std::uintptr_t expected_rcx = 0x8877665544332211ULL;
    const auto rcx =
            sz_jvm_emulate_hotspot_helper(entry + 16, entry + 17, expected_rcx, 0, false, false);
    require(rcx == expected_rcx,
            "emulator should preserve the RCX helper result at its checkpoint");

    VirtualFree(code, 0, MEM_RELEASE);
}

static void test_method_parameter_slots() {
    require(sz_jvm_method_parameter_slots("()V") == 0U, "no arguments");
    require(sz_jvm_method_parameter_slots("(IJLjava/lang/String;)V") == 4U, "long takes two slots");
    require(sz_jvm_method_parameter_slots("([J[[DZ)[Ljava/lang/Object;") == 3U,
            "arrays of long and double take one slot");
    require(sz_jvm_method_parameter_slots("(D)J") == 2U, "double takes two slots");
    require(!sz_jvm_method_parameter_slots("(I"), "missing return type");
    require(!sz_jvm_method_parameter_slots("(L;)V"), "empty class name");
    require(!sz_jvm_method_parameter_slots("(Ljava.lang.String;)V"), "dotted class name");
    require(!sz_jvm_method_parameter_slots("()VV"), "trailing characters");
    require(!sz_jvm_method_parameter_slots("I"), "field descriptor");
}

int main() {
    try {
        test_class_name_normalization();
        test_array_element_sizes();
        test_invalid_array_descriptors();
        test_string_decoding();
        test_method_parameter_slots();
        test_value_records();
        test_local_hotspot_helper_emulation();
    } catch (const std::exception& error) {
        std::cerr << "FAILED: " << error.what() << '\n';
        return 1;
    }
    std::cout << "All metadata tests passed\n";
    return 0;
}
