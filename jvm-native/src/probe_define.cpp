// Probe steps "defclass" and "patch": define our own class into the VM and
// patch its bytecode live. Both use a fresh anonymous class we author, so no
// game method is touched. Every action is logged before it runs.

#include "sz/jvm_attach.hpp"
#include "sz/jvm_bridge.hpp"

#include <cstdint>
#include <ostream>
#include <sstream>
#include <string>
#include <variant>

namespace {

// public final class P { public static int v() { return 10; } }
// super java/lang/Object; the one method's code is  bipush 10 (10 0A); ireturn (AC).
constexpr std::uint8_t kClass[] = {
    0xCA, 0xFE, 0xBA, 0xBE, 0x00, 0x00, 0x00, 0x34,  // magic, version 52
    0x00, 0x08,                                      // constant_pool_count = 8
    0x07, 0x00, 0x02,                                // #1 Class -> #2
    0x01, 0x00, 0x01, 0x50,                          // #2 Utf8 "P"
    0x07, 0x00, 0x04,                                // #3 Class -> #4
    0x01, 0x00, 0x10, 0x6A, 0x61, 0x76, 0x61, 0x2F,  // #4 Utf8 "java/lang/Object"
    0x6C, 0x61, 0x6E, 0x67, 0x2F, 0x4F, 0x62, 0x6A, 0x65, 0x63, 0x74,
    0x01, 0x00, 0x01, 0x76,                          // #5 Utf8 "v"
    0x01, 0x00, 0x03, 0x28, 0x29, 0x49,              // #6 Utf8 "()I"
    0x01, 0x00, 0x04, 0x43, 0x6F, 0x64, 0x65,        // #7 Utf8 "Code"
    0x00, 0x31,                                      // access PUBLIC|FINAL|SUPER
    0x00, 0x01, 0x00, 0x03, 0x00, 0x00, 0x00, 0x00,  // this, super, interfaces, fields
    0x00, 0x01,                                      // methods_count
    0x00, 0x09, 0x00, 0x05, 0x00, 0x06, 0x00, 0x01,  // static v()I, 1 attribute
    0x00, 0x07, 0x00, 0x00, 0x00, 0x0F,              // Code, length 15
    0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03,  // max_stack 2, max_locals 0, code_length 3
    0x10, 0x0A, 0xAC,                                // bipush 10; ireturn
    0x00, 0x00, 0x00, 0x00,                          // exceptions, attributes
    0x00, 0x00,                                      // class attributes
};
constexpr std::uint8_t kBytecode[] = {0x10, 0x0A, 0xAC};  // bipush 10; ireturn

std::string hex(std::uintptr_t v) {
    std::ostringstream o;
    o << "0x" << std::hex << v;
    return o.str();
}

// Defines P, logging the steps, and returns its v()I method.
sz_jvm_Method define_and_resolve(const sz_jvm_Runtime& runtime, const sz_jvm_CallStub& stub,
                                 std::uintptr_t thread, std::ostream& log, std::uintptr_t& klass) {
    log << "define anonymous class P (" << sizeof(kClass) << " bytes)" << std::endl;
    klass = sz_jvm_define_class(runtime, stub, thread, kClass, sizeof(kClass));
    log << "  Klass " << hex(klass) << std::endl;
    const auto v = runtime.find_method(klass, "v", "()I", true);
    const auto e = runtime.method_entries(v);
    log << "  v()I Method* " << hex(v.address) << ", i2i " << hex(e.i2i) << ", from_interpreted "
        << hex(e.from_interpreted) << ", compiled " << hex(e.code) << std::endl;
    return v;
}

std::int32_t call_v(const sz_jvm_Runtime& runtime, const sz_jvm_CallStub& stub, std::uintptr_t thread,
                    const sz_jvm_Method& v) {
    return std::get<std::int32_t>(sz_jvm_call(runtime, stub, thread, v, {}, {}));
}

// Calls static ()I through the interpreter entry (i2i) explicitly: the
// interpreter re-reads bytecode each time, so a patch is seen even if the
// method had been JIT-compiled (its from_interpreted/from_compiled would run
// compiled code instead).
std::int32_t call_v_interpreted(const sz_jvm_CallStub& stub, std::uintptr_t thread,
                                const sz_jvm_Runtime& runtime, const sz_jvm_Method& v) {
    const auto i2i = runtime.method_entries(v).i2i;
    if (!i2i) throw std::runtime_error("v()I has no interpreter entry (class not linked)");
    std::uint64_t raw{};
    if (!sz_jvm_call_raw(stub, thread, sz_jvm_T_INT, v.address, i2i, nullptr, 0, &raw)) {
        throw std::runtime_error("P.v() threw");
    }
    return static_cast<std::int32_t>(raw & 0xffffffffU);
}

}  // namespace

void sz_jvm_probe_defclass(std::ostream& log) {
    const auto vm = sz_jvm_find_java_vm();
    const auto stub = sz_jvm_find_call_stub();
    const auto thread = sz_jvm_attach_current_thread(vm, "sz_jvm_probe_defclass");
    log << "attached" << std::endl;
    int ok = 0, wrong = 0;
    try {
        sz_jvm_Runtime runtime;
        std::uintptr_t klass{};
        const auto v = define_and_resolve(runtime, stub, thread, log, klass);
        log << "call P.v(), expect 10" << std::endl;
        const auto got = call_v(runtime, stub, thread, v);
        log << (got == 10 ? "  ok: " : "  WRONG: ") << "P.v() = " << got << std::endl;
        got == 10 ? ++ok : ++wrong;
    } catch (const std::exception& error) {
        log << "error: " << error.what() << std::endl;
        ++wrong;
    }
    sz_jvm_detach_current_thread(vm);
    log << "detached; " << ok << " ok, " << wrong << " wrong" << std::endl;
}

void sz_jvm_probe_patch(std::ostream& log) {
    const auto vm = sz_jvm_find_java_vm();
    const auto stub = sz_jvm_find_call_stub();
    const auto thread = sz_jvm_attach_current_thread(vm, "sz_jvm_probe_patch");
    log << "attached" << std::endl;
    int ok = 0, wrong = 0;
    try {
        sz_jvm_Runtime runtime;
        std::uintptr_t klass{};
        const auto v = define_and_resolve(runtime, stub, thread, log, klass);
        // Through the interpreter entry, so the patch is seen even if a method
        // were JIT-compiled (our class never is; this keeps the check honest).
        log << "call P.v() via interpreter before patch, expect 10" << std::endl;
        const auto before = call_v_interpreted(stub, thread, runtime, v);
        log << (before == 10 ? "  ok: " : "  WRONG: ") << "P.v() = " << before << std::endl;
        before == 10 ? ++ok : ++wrong;

        const auto code = sz_jvm_find_bytecode(runtime, v, kBytecode, sizeof(kBytecode));
        if (!code) throw std::runtime_error("bytecode bipush 10; ireturn not found near ConstMethod");
        log << "bytecode at " << hex(code) << "; patch operand bipush 10 -> 20 at " << hex(code + 1) << std::endl;
        const std::uint8_t twenty = 20;
        sz_jvm_patch_code(code + 1, &twenty, 1);  // same length; interpreter re-reads it each dispatch

        log << "call P.v() via interpreter after patch, expect 20" << std::endl;
        const auto after = call_v_interpreted(stub, thread, runtime, v);
        log << (after == 20 ? "  ok: " : "  WRONG: ") << "P.v() = " << after << std::endl;
        after == 20 ? ++ok : ++wrong;
    } catch (const std::exception& error) {
        log << "error: " << error.what() << std::endl;
        ++wrong;
    }
    sz_jvm_detach_current_thread(vm);
    log << "detached; " << ok << " ok, " << wrong << " wrong" << std::endl;
}
