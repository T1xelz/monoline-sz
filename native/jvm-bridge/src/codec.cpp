// The inverse of a decode program.
//
// A decode program is postfix code. Its value-dependent part is a chain of
// steps that each invert: add, sub or xor with a key-only operand, negation,
// widening and narrowing casts, and rotations written as (A << c) | (A >>> d)
// with c + d = 0 mod width over the same subexpression A. The inverse walks
// that chain from the result back to the value, evaluating key-only operands
// with sz_mappings_run_codec on their slice of the program. Anything else (a
// value-dependent and, or, mul or shift outside a rotation) is not invertible.

#include <cstdint>
#include <utility>
#include <vector>

#include "sz/jvm_codec.hpp"

using sz_jvm_Op = sz_mappings_CodecOp;

// A node of the expression tree. Subtrees are contiguous in postfix code:
// [start, end], with the node's own instruction at `end`.
struct sz_jvm_CodecNode {
    int start{};
    int end{};
    int left = -1;
    int right = -1;
    bool depends_on_value{};
};

static bool sz_jvm_is_leaf(sz_jvm_Op op) {
    return op == sz_jvm_Op::value || op == sz_jvm_Op::key || op == sz_jvm_Op::iconst
           || op == sz_jvm_Op::lconst;
}

static bool sz_jvm_is_unary(sz_jvm_Op op) {
    return op == sz_jvm_Op::ineg || op == sz_jvm_Op::lneg || op == sz_jvm_Op::i2l
           || op == sz_jvm_Op::l2i || op == sz_jvm_Op::i2b || op == sz_jvm_Op::i2c
           || op == sz_jvm_Op::i2s;
}

static bool sz_jvm_is_int_op(sz_jvm_Op op) {
    return op == sz_jvm_Op::iadd || op == sz_jvm_Op::isub || op == sz_jvm_Op::ixor
           || op == sz_jvm_Op::ior || op == sz_jvm_Op::ishl || op == sz_jvm_Op::iushr
           || op == sz_jvm_Op::ishr || op == sz_jvm_Op::imul || op == sz_jvm_Op::iand
           || op == sz_jvm_Op::ineg;
}

static std::uint64_t sz_jvm_sign_extend(std::uint64_t value) {
    return static_cast<std::uint64_t>(static_cast<std::int64_t>(static_cast<std::int32_t>(value)));
}

class sz_jvm_CodecInverter {
public:
    sz_jvm_CodecInverter(const sz_mappings_Decoder& decoder, std::int32_t key)
        : decoder_(decoder), key_(key) {}

    bool encode(std::uint64_t value_bits, std::uint64_t& out) {
        if (!parse()) {
            return false;
        }
        const bool narrow = decoder_.type == 'I' || decoder_.type == 'F';
        std::uint64_t value{};
        if (!invert(root_, narrow ? sz_jvm_sign_extend(value_bits) : value_bits, value)) {
            return false;
        }
        out = narrow ? sz_jvm_sign_extend(value) : value;
        return true;
    }

private:
    // Builds the tree; the root must depend on the value.
    bool parse() {
        std::vector<int> stack;
        for (int index = 0; index < decoder_.count; ++index) {
            const auto op = decoder_.insns[index].op;
            sz_jvm_CodecNode node;
            node.end = index;
            if (sz_jvm_is_leaf(op)) {
                node.start = index;
                node.depends_on_value = op == sz_jvm_Op::value;
            } else if (sz_jvm_is_unary(op)) {
                if (stack.empty()) {
                    return false;
                }
                node.left = stack.back();
                stack.pop_back();
                node.start = nodes_[node.left].start;
                node.depends_on_value = nodes_[node.left].depends_on_value;
            } else {
                if (stack.size() < 2) {
                    return false;
                }
                node.right = stack.back();
                stack.pop_back();
                node.left = stack.back();
                stack.pop_back();
                node.start = nodes_[node.left].start;
                node.depends_on_value =
                        nodes_[node.left].depends_on_value || nodes_[node.right].depends_on_value;
            }
            nodes_.push_back(node);
            stack.push_back(static_cast<int>(nodes_.size()) - 1);
        }
        if (stack.size() != 1 || !nodes_[stack[0]].depends_on_value) {
            return false;
        }
        root_ = stack[0];
        return true;
    }

    sz_jvm_Op op(int node) const {
        return decoder_.insns[nodes_[node].end].op;
    }

    // Runs a key-only subtree on its slice of the program. Typed 'J' so the slot
    // comes back unchanged (int results are already sign-extended in the slot).
    bool evaluate(int node, std::uint64_t& out) const {
        const auto& range = nodes_[node];
        const sz_mappings_Decoder slice{decoder_.impl, 'J', decoder_.insns + range.start,
                                        range.end - range.start + 1, decoder_.max_stack};
        return sz_mappings_run_codec(slice, 0, key_, out);
    }

    // True when both subtrees are the same instructions.
    bool same(int first, int second) const {
        const auto& a = nodes_[first];
        const auto& b = nodes_[second];
        if (a.end - a.start != b.end - b.start) {
            return false;
        }
        for (int offset = 0; offset <= a.end - a.start; ++offset) {
            const auto& x = decoder_.insns[a.start + offset];
            const auto& y = decoder_.insns[b.start + offset];
            if (x.op != y.op || x.operand != y.operand) {
                return false;
            }
        }
        return true;
    }

    // Finds the value x of the node's value-dependent child such that node(x) == target.
    bool invert(int index, std::uint64_t target, std::uint64_t& value) const {
        const auto& node = nodes_[index];
        const auto operation = op(index);
        const bool narrow = sz_jvm_is_int_op(operation);
        const auto fit = [narrow](std::uint64_t bits) {
            return narrow ? sz_jvm_sign_extend(bits) : bits;
        };

        switch (operation) {
        case sz_jvm_Op::value:
            value = target;
            return true;
        case sz_jvm_Op::ineg:
        case sz_jvm_Op::lneg:
            return invert(node.left, fit(0 - target), value);
        // Casts: the target is itself a valid preimage, decoding narrows it back to itself.
        case sz_jvm_Op::i2l:
        case sz_jvm_Op::l2i:
        case sz_jvm_Op::i2b:
        case sz_jvm_Op::i2c:
        case sz_jvm_Op::i2s:
            return invert(node.left, target, value);
        default:
            break;
        }

        if (node.left < 0 || node.right < 0) {
            return false;
        }
        const bool left_depends = nodes_[node.left].depends_on_value;
        const bool right_depends = nodes_[node.right].depends_on_value;
        if (left_depends && right_depends) {
            const bool is_or = operation == sz_jvm_Op::ior || operation == sz_jvm_Op::lor;
            return is_or && invert_rotation(index, target, value);
        }

        const int dependent = left_depends ? node.left : node.right;
        const int constant = left_depends ? node.right : node.left;
        std::uint64_t operand{};
        if (!evaluate(constant, operand)) {
            return false;
        }
        switch (operation) {
        case sz_jvm_Op::iadd:
        case sz_jvm_Op::ladd:
            return invert(dependent, fit(target - operand), value);
        case sz_jvm_Op::ixor:
        case sz_jvm_Op::lxor:
            return invert(dependent, fit(target ^ operand), value);
        case sz_jvm_Op::isub:
        case sz_jvm_Op::lsub:
            return invert(dependent, fit(left_depends ? target + operand : operand - target),
                          value);
        default:
            return false;  // value-dependent shift, and, or, mul outside a rotation
        }
    }

    // (A << c) | (A >>> d) in either order with c + d = 0 mod width: target = rotl(A, c).
    bool invert_rotation(int index, std::uint64_t target, std::uint64_t& value) const {
        const auto& node = nodes_[index];
        const bool narrow = op(index) == sz_jvm_Op::ior;
        const auto shl = narrow ? sz_jvm_Op::ishl : sz_jvm_Op::lshl;
        const auto ushr = narrow ? sz_jvm_Op::iushr : sz_jvm_Op::lushr;

        int left_index = node.left;
        int right_index = node.right;
        if (op(left_index) == ushr && op(right_index) == shl) {
            std::swap(left_index, right_index);
        }
        if (op(left_index) != shl || op(right_index) != ushr) {
            return false;
        }

        const auto& left = nodes_[left_index];
        const auto& right = nodes_[right_index];
        if (nodes_[left.right].depends_on_value || nodes_[right.right].depends_on_value
            || !same(left.left, right.left)) {
            return false;
        }

        std::uint64_t left_shift{};
        std::uint64_t right_shift{};
        if (!evaluate(left.right, left_shift) || !evaluate(right.right, right_shift)) {
            return false;
        }
        const unsigned width = narrow ? 32 : 64;
        const unsigned mask = width - 1;
        left_shift &= mask;
        right_shift &= mask;
        if (((left_shift + right_shift) & mask) != 0) {
            return false;
        }

        if (narrow) {
            const auto bits = static_cast<std::uint32_t>(target);
            const auto rotated =
                    left_shift != 0 ? (bits >> left_shift) | (bits << (32 - left_shift)) : bits;
            return invert(left.left, sz_jvm_sign_extend(rotated), value);
        }
        const auto rotated =
                left_shift != 0 ? (target >> left_shift) | (target << (64 - left_shift)) : target;
        return invert(left.left, rotated, value);
    }

    const sz_mappings_Decoder& decoder_;
    std::int32_t key_;
    std::vector<sz_jvm_CodecNode> nodes_;
    int root_ = -1;
};

bool sz_jvm_encode(const sz_mappings_Decoder& decoder, std::uint64_t value_bits, std::int32_t key,
                   std::uint64_t& out) {
    return sz_jvm_CodecInverter(decoder, key).encode(value_bits, out);
}
