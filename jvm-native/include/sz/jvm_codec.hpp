#pragma once
// Inverse of the remapper's number codecs (sz::mappings::Decoder, run by
// runCodec): encodes a value so that the game's decoder gives it back.
//
// A decode program is postfix code. Its value-dependent part is a chain of
// steps that each invert: add, sub or xor with a key-only operand, negation,
// widening/narrowing casts, and rotations written as (A << c) | (A >>> d)
// with c + d = 0 mod width over the same subexpression A. The inverse walks
// that chain from the result back to the value, evaluating key-only operands
// with runCodec itself on their slice of the program. Anything else (a
// value-dependent and/or/mul/shift outside a rotation) is reported as not
// invertible.

#include <cstdint>
#include <vector>

#include "mappings.hpp"

namespace sz_jvm_codec_detail {

using sz::mappings::CodecOp;

struct Node {
    int start{};  // first instruction of this subtree (subtrees are contiguous in postfix)
    int end{};    // this node's own instruction
    int a = -1, b = -1;
    bool value{};  // depends on the value
};

inline bool is_leaf(CodecOp op) {
    return op == CodecOp::Value || op == CodecOp::Key || op == CodecOp::IConst || op == CodecOp::LConst;
}

inline bool is_unary(CodecOp op) {
    return op == CodecOp::INeg || op == CodecOp::LNeg || op == CodecOp::I2L || op == CodecOp::L2I
        || op == CodecOp::I2B || op == CodecOp::I2C || op == CodecOp::I2S;
}

inline bool is_int(CodecOp op) {
    return op == CodecOp::IAdd || op == CodecOp::ISub || op == CodecOp::IXor || op == CodecOp::IOr
        || op == CodecOp::IShl || op == CodecOp::IUshr || op == CodecOp::IShr || op == CodecOp::IMul
        || op == CodecOp::IAnd || op == CodecOp::INeg;
}

inline std::uint64_t sx(std::uint64_t v) {
    return static_cast<std::uint64_t>(static_cast<std::int64_t>(static_cast<std::int32_t>(v)));
}

class Inverter {
public:
    explicit Inverter(const sz::mappings::Decoder& d) : d_(d) {}

    bool encode(std::uint64_t value_bits, std::int32_t key, std::uint64_t& out) {
        key_ = key;
        if (!parse()) return false;
        const bool narrow = d_.type == 'I' || d_.type == 'F';
        std::uint64_t v{};
        if (!invert(root_, narrow ? sx(value_bits) : value_bits, v)) return false;
        out = narrow ? sx(v) : v;
        return true;
    }

private:
    bool parse() {
        nodes_.clear();
        std::vector<int> stack;
        for (int i = 0; i < d_.count; ++i) {
            const auto op = d_.insns[i].op;
            Node n;
            n.end = i;
            if (is_leaf(op)) {
                n.start = i;
                n.value = op == CodecOp::Value;
            } else if (is_unary(op)) {
                if (stack.empty()) return false;
                n.a = stack.back();
                stack.pop_back();
                n.start = nodes_[n.a].start;
                n.value = nodes_[n.a].value;
            } else {
                if (stack.size() < 2) return false;
                n.b = stack.back();
                stack.pop_back();
                n.a = stack.back();
                stack.pop_back();
                n.start = nodes_[n.a].start;
                n.value = nodes_[n.a].value || nodes_[n.b].value;
            }
            nodes_.push_back(n);
            stack.push_back(static_cast<int>(nodes_.size()) - 1);
        }
        if (stack.size() != 1 || !nodes_[stack[0]].value) return false;
        root_ = stack[0];
        return true;
    }

    CodecOp op(int n) const { return d_.insns[nodes_[n].end].op; }

    // A key-only subtree, run by runCodec on its slice of the program. Typed 'J' so the
    // slot comes back unchanged (int results are already sign-extended in the slot).
    bool eval(int n, std::uint64_t& out) const {
        const auto& node = nodes_[n];
        const sz::mappings::Decoder slice{d_.impl, 'J', d_.insns + node.start, node.end - node.start + 1, d_.maxStack};
        return sz::mappings::runCodec(slice, 0, key_, out);
    }

    bool same(int x, int y) const {
        const auto& p = nodes_[x];
        const auto& q = nodes_[y];
        if (p.end - p.start != q.end - q.start) return false;
        for (int i = 0; i <= p.end - p.start; ++i) {
            const auto& u = d_.insns[p.start + i];
            const auto& v = d_.insns[q.start + i];
            if (u.op != v.op || u.operand != v.operand) return false;
        }
        return true;
    }

    // Finds the value x of node n's value-dependent child such that n(x) == target.
    bool invert(int n, std::uint64_t target, std::uint64_t& value) const {
        const auto& node = nodes_[n];
        const auto o = op(n);
        if (o == CodecOp::Value) {
            value = target;
            return true;
        }
        const bool narrow = is_int(o);
        const auto fit = [narrow](std::uint64_t v) { return narrow ? sx(v) : v; };
        switch (o) {
        case CodecOp::INeg: case CodecOp::LNeg: return invert(node.a, fit(0 - target), value);
        // Casts: target is itself a valid preimage (decode narrows it back to itself).
        case CodecOp::I2L: case CodecOp::L2I: case CodecOp::I2B: case CodecOp::I2C: case CodecOp::I2S:
            return invert(node.a, target, value);
        default: break;
        }
        if (node.a < 0 || node.b < 0) return false;
        const bool left = nodes_[node.a].value, right = nodes_[node.b].value;
        if (left && right) {
            return (o == CodecOp::IOr || o == CodecOp::LOr) && rotation(n, target, value);
        }
        const int dep = left ? node.a : node.b, other = left ? node.b : node.a;
        std::uint64_t k{};
        if (!eval(other, k)) return false;
        switch (o) {
        case CodecOp::IAdd: case CodecOp::LAdd: return invert(dep, fit(target - k), value);
        case CodecOp::IXor: case CodecOp::LXor: return invert(dep, fit(target ^ k), value);
        case CodecOp::ISub: case CodecOp::LSub:
            return invert(dep, fit(left ? target + k : k - target), value);
        default: return false;  // value-dependent shift, and, or, mul outside a rotation
        }
    }

    // (A << c) | (A >>> d), either order, c + d = 0 mod width: target = rotl(A, c).
    bool rotation(int n, std::uint64_t target, std::uint64_t& value) const {
        const auto& node = nodes_[n];
        const bool narrow = op(n) == CodecOp::IOr;
        const auto shl = narrow ? CodecOp::IShl : CodecOp::LShl;
        const auto ushr = narrow ? CodecOp::IUshr : CodecOp::LUshr;
        int l = node.a, r = node.b;
        if (op(l) == ushr && op(r) == shl) std::swap(l, r);
        if (op(l) != shl || op(r) != ushr) return false;
        const auto& left = nodes_[l];
        const auto& right = nodes_[r];
        if (nodes_[left.b].value || nodes_[right.b].value || !same(left.a, right.a)) return false;
        std::uint64_t c{}, d{};
        if (!eval(left.b, c) || !eval(right.b, d)) return false;
        const unsigned width = narrow ? 32 : 64, mask = width - 1;
        c &= mask;
        d &= mask;
        if ((c + d) & mask) return false;
        if (narrow) {
            const auto t = static_cast<std::uint32_t>(target);
            const auto x = c ? (t >> c) | (t << (32 - c)) : t;
            return invert(left.a, sx(x), value);
        }
        const auto x = c ? (target >> c) | (target << (64 - c)) : target;
        return invert(left.a, x, value);
    }

    const sz::mappings::Decoder& d_;
    std::int32_t key_{};
    std::vector<Node> nodes_;
    int root_ = -1;
};

}  // namespace sz_jvm_codec_detail

// Bits for the stored field such that runCodec(d, out, key) gives value_bits back.
// Same bit convention as runCodec. Returns false if the program is not invertible.
inline bool sz_jvm_encode(const sz::mappings::Decoder& d, std::uint64_t value_bits, std::int32_t key,
                          std::uint64_t& out) {
    return sz_jvm_codec_detail::Inverter(d).encode(value_bits, key, out);
}
