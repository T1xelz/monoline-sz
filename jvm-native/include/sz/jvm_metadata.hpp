#pragma once

#include <cstddef>
#include <cstdint>
#include <optional>
#include <span>
#include <string>
#include <string_view>

[[nodiscard]] std::string sz_jvm_normalize_class_name(std::string_view name);
[[nodiscard]] std::size_t sz_jvm_array_element_size(std::string_view descriptor);
[[nodiscard]] std::string sz_jvm_latin1_to_utf8(std::string_view value);
[[nodiscard]] std::string sz_jvm_utf16_to_utf8(std::span<const char16_t> value);
// Argument slots of a method descriptor such as "(IJLjava/lang/String;)V"
// (long and double count twice, no receiver), or nullopt if malformed.
[[nodiscard]] std::optional<std::uint32_t> sz_jvm_method_parameter_slots(
    std::string_view descriptor);
