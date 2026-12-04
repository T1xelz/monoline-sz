// The interpreter of the remapper's number codecs (sz_mappings_Decoder).

#include <cstdint>

#include "sz/mappings_types.hpp"

// Deeper programs are not produced by the remapper; refusing them keeps the
// stack on the C++ stack.
constexpr int sz_mappings_max_stack = 64;

static std::uint32_t sz_mappings_low(std::uint64_t slot) {
    return static_cast<std::uint32_t>(slot);
}

// An int result as a slot: sign-extended to 64 bits.
static std::uint64_t sz_mappings_widen(std::uint32_t value) {
    return static_cast<std::uint64_t>(static_cast<std::int64_t>(static_cast<std::int32_t>(value)));
}

// Leaves and unary ops: they push or rewrite the top slot. False when `op` is
// not one of them.
static bool sz_mappings_apply_unary(sz_mappings_CodecOp op, std::uint64_t& top) {
    switch (op) {
    case sz_mappings_CodecOp::ineg:
        top = sz_mappings_widen(0U - sz_mappings_low(top));
        return true;
    case sz_mappings_CodecOp::lneg:
        top = 0ULL - top;
        return true;
    case sz_mappings_CodecOp::i2l:
        return true;
    case sz_mappings_CodecOp::l2i:
        top = sz_mappings_widen(sz_mappings_low(top));
        return true;
    case sz_mappings_CodecOp::i2b:
        top = static_cast<std::uint64_t>(
                static_cast<std::int64_t>(static_cast<std::int8_t>(top & 0xffU)));
        return true;
    case sz_mappings_CodecOp::i2c:
        top = top & 0xffffU;
        return true;
    case sz_mappings_CodecOp::i2s:
        top = static_cast<std::uint64_t>(
                static_cast<std::int64_t>(static_cast<std::int16_t>(top & 0xffffU)));
        return true;
    default:
        return false;
    }
}

// Binary ops with JVM semantics: wrapping arithmetic, shift counts masked.
static bool sz_mappings_apply_binary(sz_mappings_CodecOp op, std::uint64_t a, std::uint64_t b,
                                     std::uint64_t& result) {
    const std::uint32_t ia = sz_mappings_low(a);
    const std::uint32_t ib = sz_mappings_low(b);
    switch (op) {
    case sz_mappings_CodecOp::iadd:
        result = sz_mappings_widen(ia + ib);
        return true;
    case sz_mappings_CodecOp::isub:
        result = sz_mappings_widen(ia - ib);
        return true;
    case sz_mappings_CodecOp::imul:
        result = sz_mappings_widen(ia * ib);
        return true;
    case sz_mappings_CodecOp::iand:
        result = sz_mappings_widen(ia & ib);
        return true;
    case sz_mappings_CodecOp::ior:
        result = sz_mappings_widen(ia | ib);
        return true;
    case sz_mappings_CodecOp::ixor:
        result = sz_mappings_widen(ia ^ ib);
        return true;
    case sz_mappings_CodecOp::ishl:
        result = sz_mappings_widen(ia << (ib & 31U));
        return true;
    case sz_mappings_CodecOp::ishr:
        result = sz_mappings_widen(
                static_cast<std::uint32_t>(static_cast<std::int32_t>(ia) >> (ib & 31U)));
        return true;
    case sz_mappings_CodecOp::iushr:
        result = sz_mappings_widen(ia >> (ib & 31U));
        return true;
    case sz_mappings_CodecOp::ladd:
        result = a + b;
        return true;
    case sz_mappings_CodecOp::lsub:
        result = a - b;
        return true;
    case sz_mappings_CodecOp::lmul:
        result = a * b;
        return true;
    case sz_mappings_CodecOp::land:
        result = a & b;
        return true;
    case sz_mappings_CodecOp::lor:
        result = a | b;
        return true;
    case sz_mappings_CodecOp::lxor:
        result = a ^ b;
        return true;
    case sz_mappings_CodecOp::lshl:
        result = a << (ib & 63U);
        return true;
    case sz_mappings_CodecOp::lshr:
        result = static_cast<std::uint64_t>(static_cast<std::int64_t>(a) >> (ib & 63U));
        return true;
    case sz_mappings_CodecOp::lushr:
        result = a >> (ib & 63U);
        return true;
    default:
        return false;
    }
}

bool sz_mappings_run_codec(const sz_mappings_Decoder& decoder, std::uint64_t value_bits,
                           std::int32_t key, std::uint64_t& out) {
    if (decoder.max_stack > sz_mappings_max_stack) {
        return false;
    }

    const bool narrow = decoder.type == 'I' || decoder.type == 'F';
    std::uint64_t stack[sz_mappings_max_stack];
    int size = 0;

    for (int index = 0; index < decoder.count; ++index) {
        const sz_mappings_CodecInsn& insn = decoder.insns[index];

        std::uint64_t pushed = 0;
        bool is_leaf = true;
        switch (insn.op) {
        case sz_mappings_CodecOp::value:
            pushed = narrow ? sz_mappings_widen(sz_mappings_low(value_bits)) : value_bits;
            break;
        case sz_mappings_CodecOp::key:
            pushed = sz_mappings_widen(static_cast<std::uint32_t>(key));
            break;
        case sz_mappings_CodecOp::iconst:
        case sz_mappings_CodecOp::lconst:
            pushed = static_cast<std::uint64_t>(insn.operand);
            break;
        default:
            is_leaf = false;
            break;
        }
        if (is_leaf) {
            if (size >= sz_mappings_max_stack) {
                return false;
            }
            stack[size++] = pushed;
            continue;
        }

        if (size < 1) {
            return false;
        }
        if (sz_mappings_apply_unary(insn.op, stack[size - 1])) {
            continue;
        }

        if (size < 2) {
            return false;
        }
        const std::uint64_t right = stack[--size];
        if (!sz_mappings_apply_binary(insn.op, stack[size - 1], right, stack[size - 1])) {
            return false;
        }
    }

    if (size != 1) {
        return false;
    }
    out = narrow ? sz_mappings_widen(sz_mappings_low(stack[0])) : stack[0];
    return true;
}
