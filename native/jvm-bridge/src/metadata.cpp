#include <stdexcept>

#include "sz/jvm_metadata.hpp"

void sz_jvm_append_utf8(std::string& output, std::uint32_t codepoint) {
    if (codepoint < 0x80) {
        output.push_back(static_cast<char>(codepoint));
    } else if (codepoint < 0x800) {
        output.push_back(static_cast<char>(0xC0 | (codepoint >> 6)));
        output.push_back(static_cast<char>(0x80 | (codepoint & 0x3F)));
    } else if (codepoint < 0x10000) {
        output.push_back(static_cast<char>(0xE0 | (codepoint >> 12)));
        output.push_back(static_cast<char>(0x80 | ((codepoint >> 6) & 0x3F)));
        output.push_back(static_cast<char>(0x80 | (codepoint & 0x3F)));
    } else {
        output.push_back(static_cast<char>(0xF0 | (codepoint >> 18)));
        output.push_back(static_cast<char>(0x80 | ((codepoint >> 12) & 0x3F)));
        output.push_back(static_cast<char>(0x80 | ((codepoint >> 6) & 0x3F)));
        output.push_back(static_cast<char>(0x80 | (codepoint & 0x3F)));
    }
}

std::string sz_jvm_normalize_class_name(std::string_view name) {
    std::string normalized(name);
    for (auto& character : normalized) {
        if (character == '/') {
            character = '.';
        }
    }
    return normalized;
}

std::size_t sz_jvm_array_element_size(std::string_view descriptor) {
    if (descriptor.empty() || descriptor.front() != '[') {
        throw std::invalid_argument("array descriptor must start with '['");
    }

    std::size_t dimensions = 0;
    while (dimensions < descriptor.size() && descriptor[dimensions] == '[') {
        ++dimensions;
    }
    if (dimensions == descriptor.size()) {
        throw std::invalid_argument("array descriptor is missing its component type");
    }

    const auto component = descriptor.substr(dimensions);
    if (component.size() == 1) {
        switch (component.front()) {
        case 'Z':
        case 'B':
            return dimensions == 1 ? 1 : sizeof(std::uint32_t);
        case 'C':
        case 'S':
            return dimensions == 1 ? 2 : sizeof(std::uint32_t);
        case 'I':
        case 'F':
            return dimensions == 1 ? 4 : sizeof(std::uint32_t);
        case 'J':
        case 'D':
            return dimensions == 1 ? 8 : sizeof(std::uint32_t);
        default:
            throw std::invalid_argument("unsupported primitive array descriptor");
        }
    }

    if (component.size() < 3 || component.front() != 'L' || component.back() != ';') {
        throw std::invalid_argument("invalid reference array descriptor");
    }
    const auto class_name = component.substr(1, component.size() - 2);
    if (class_name.empty() || class_name.find_first_of(".;[()") != std::string_view::npos) {
        throw std::invalid_argument("invalid class name in array descriptor");
    }
    return sizeof(std::uint32_t);
}

std::string sz_jvm_latin1_to_utf8(std::string_view value) {
    std::string output;
    output.reserve(value.size() * 2);
    for (const auto character : value) {
        sz_jvm_append_utf8(output, static_cast<unsigned char>(character));
    }
    return output;
}

std::string sz_jvm_utf16_to_utf8(std::span<const char16_t> value) {
    std::string output;
    output.reserve(value.size() * 2);
    for (std::size_t index = 0; index < value.size(); ++index) {
        const auto first = static_cast<std::uint16_t>(value[index]);
        std::uint32_t codepoint = first;
        if (first >= 0xD800 && first <= 0xDBFF) {
            if (index + 1 >= value.size()) {
                throw std::invalid_argument("unpaired high surrogate in UTF-16 string");
            }
            const auto second = static_cast<std::uint16_t>(value[index + 1]);
            if (second < 0xDC00 || second > 0xDFFF) {
                throw std::invalid_argument("unpaired high surrogate in UTF-16 string");
            }
            codepoint = 0x10000 + ((first - 0xD800) << 10) + (second - 0xDC00);
            ++index;
        } else if (first >= 0xDC00 && first <= 0xDFFF) {
            throw std::invalid_argument("unpaired low surrogate in UTF-16 string");
        }
        sz_jvm_append_utf8(output, codepoint);
    }
    return output;
}

// End of the field type starting at `start`, or npos if malformed.
static std::size_t sz_jvm_field_type_end(std::string_view s, std::size_t start) {
    auto i = start;
    while (i < s.size() && s[i] == '[' && i - start < 255) {
        ++i;
    }
    if (i >= s.size()) {
        return std::string_view::npos;
    }
    if (s[i] != 'L') {
        return std::string_view("BCDFIJSZ").find(s[i]) != std::string_view::npos
                       ? i + 1
                       : std::string_view::npos;
    }
    const auto end = s.find(';', i);
    if (end == std::string_view::npos || end == i + 1) {
        return std::string_view::npos;
    }
    const auto body = s.substr(i + 1, end - i - 1);
    if (body.find_first_of(std::string_view(".[\0", 3)) != std::string_view::npos) {
        return std::string_view::npos;
    }
    return end + 1;
}

std::optional<std::uint32_t> sz_jvm_method_parameter_slots(std::string_view s) {
    if (s.size() < 3 || s.front() != '(') {
        return std::nullopt;
    }
    std::uint32_t slots = 0;
    std::size_t i = 1;
    while (i < s.size() && s[i] != ')') {
        const auto next = sz_jvm_field_type_end(s, i);
        if (next == std::string_view::npos) {
            return std::nullopt;
        }
        slots += (next - i == 1 && (s[i] == 'J' || s[i] == 'D')) ? 2 : 1;
        i = next;
    }
    if (i + 1 >= s.size()) {
        return std::nullopt;
    }
    if (s.substr(i + 1) == "V") {
        return slots;
    }
    return sz_jvm_field_type_end(s, i + 1) == s.size() ? std::optional<std::uint32_t>(slots)
                                                       : std::nullopt;
}
