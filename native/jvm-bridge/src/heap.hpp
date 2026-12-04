#pragma once

// Raw reads of the Java heap and HotSpot metadata shared by the sz_jvm_Runtime
// sources (runtime.cpp, members.cpp, collections.cpp). Internal to the library.

#include <cstddef>
#include <cstdint>
#include <cstring>
#include <stdexcept>
#include <string>

#include "sz/jvm_layout.hpp"

static_assert(sizeof(void*) == 8, "the measured HotSpot layout is x64 only");

// Compressed class pointers and oops never reach past 32 GiB with the shift in use.
constexpr std::uintptr_t sz_jvm_narrow_address_limit = 1ULL << 35;

// The layout of this process's jvm.dll, installed by the first sz_jvm_Runtime.
[[nodiscard]] const sz_jvm_Layout& sz_jvm_active_layout();

template <typename T>
[[nodiscard]] T sz_jvm_load(std::uintptr_t address, bool validate_memory = true) {
    if (validate_memory && !address) {
        throw std::runtime_error("unexpected null HotSpot pointer");
    }
    T value{};
    std::memcpy(&value, reinterpret_cast<const void*>(address), sizeof(value));
    return value;
}

// Reads a compressed oop stored at `address` and widens it.
[[nodiscard]] std::uintptr_t sz_jvm_narrow_oop(std::uintptr_t address, bool validate_memory = true);

// The UTF-8 text of the java.lang.String at `address`.
[[nodiscard]] std::string sz_jvm_decode_java_string(std::uintptr_t address,
                                                    bool validate_memory = true);

// True when every byte of [address, address + size) is committed readable memory.
[[nodiscard]] bool sz_jvm_is_readable(std::uintptr_t address, std::size_t size);
