#pragma once

// The inverse of the remapper's number codecs: encodes a value so that the
// game's decoder (sz_mappings_run_codec) gives it back. How: src/codec.cpp.

#include <cstdint>

#include "sz/mappings_types.hpp"

// Bits for the stored field such that sz_mappings_run_codec(decoder, out, key)
// gives `value_bits` back, in the same bit form. False when the program is not
// invertible.
[[nodiscard]] bool sz_jvm_encode(const sz_mappings_Decoder& decoder, std::uint64_t value_bits,
                                 std::int32_t key, std::uint64_t& out);
