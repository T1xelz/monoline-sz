// sz_jvm_probe_call: checks the typed call API in the game. See sz/jvm_attach.hpp.

#include "sz/jvm_attach.hpp"
#include "sz/jvm_bridge.hpp"

#include <Windows.h>

#include <cstdint>
#include <cstdio>
#include <functional>
#include <ostream>
#include <sstream>
#include <string>
#include <thread>
#include <variant>
#include <vector>

namespace {

std::string show(const sz_jvm_Value& value) {
    return std::visit([](const auto& x) -> std::string {
        using T = std::decay_t<decltype(x)>;
        std::ostringstream out;
        if constexpr (std::is_same_v<T, std::monostate>) out << "null";
        else if constexpr (std::is_same_v<T, bool>) out << (x ? "true" : "false");
        else if constexpr (std::is_same_v<T, std::string>) out << '"' << x << '"';
        else if constexpr (std::is_same_v<T, sz_jvm_ObjectRef>) out << "object 0x" << std::hex << x.address;
        else if constexpr (std::is_same_v<T, char16_t>) out << "char " << static_cast<unsigned>(x);
        else if constexpr (std::is_same_v<T, std::int8_t>) out << static_cast<int>(x);
        else out << x;
        return out.str();
    }, value);
}

std::string hex(std::uintptr_t value) {
    std::ostringstream out;
    out << "0x" << std::hex << value;
    return out.str();
}

}  // namespace

bool sz_jvm_probe_call(std::ostream& log) {
    const auto say = [&log](const std::string& text) { log << text << std::endl; };
    const auto jvm = reinterpret_cast<std::uintptr_t>(GetModuleHandleW(L"jvm.dll"));
    sz_jvm_JavaVm vm;
    sz_jvm_CallStub stub;
    try {
        vm = sz_jvm_find_java_vm();
        stub = sz_jvm_find_call_stub();
    } catch (const std::exception& error) {
        say(std::string("probe_call: discovery failed: ") + error.what());
        return false;
    }
    say("probe_call: call_stub jvm+" + hex(stub.entry - jvm) + ", safepoint state jvm+"
        + hex(stub.safepoint_state - jvm) + ", check_special jvm+" + hex(stub.check_special - jvm)
        + ", suspend flags +" + hex(stub.suspend_flags));

    int passed = 0, failed = 0;
    std::thread worker([&] {
        std::uintptr_t thread{};
        try {
            say("probe_call: attach");
            thread = sz_jvm_attach_current_thread(vm, "sz_jvm_probe_call");
            say("probe_call: attached, JavaThread " + hex(thread));

            sz_jvm_Runtime runtime;
            const auto& L = runtime.layout();
            const auto& classes = runtime.classes_view();
            if (classes.empty()) throw std::runtime_error("no classes");
            // A String (a class mirror's cached name) and the String and Object Klasses.
            const auto mirror = *reinterpret_cast<const std::uintptr_t*>(
                classes.front().address + L.klass_mirror);
            const auto name_oop = static_cast<std::uintptr_t>(
                *reinterpret_cast<const std::uint32_t*>(mirror + L.mirror_name)) << L.narrow_shift;
            const auto text = runtime.object(name_oop);
            const auto string_klass = text.klass;
            const auto object_klass = *reinterpret_cast<const std::uintptr_t*>(string_klass + L.klass_super);
            const auto name = runtime.read_string(text).value();
            std::int32_t java_hash = 0;
            for (const unsigned char c : name) java_hash = static_cast<std::int32_t>(31U * static_cast<std::uint32_t>(java_hash) + c);
            char hash_hex[16]{};
            std::snprintf(hash_hex, sizeof hash_hex, "%x", static_cast<std::uint32_t>(java_hash));
            say("probe_call: receiver \"" + name + "\", String Klass " + hex(string_klass)
                + ", Object Klass " + hex(object_klass));

            // Each check is logged before it runs, so a crash names it.
            const auto check = [&](const std::string& label, const std::function<sz_jvm_Value()>& call,
                                   const sz_jvm_Value& expected) {
                say("call " + label + ", expect " + show(expected));
                try {
                    const auto got = call();
                    const bool ok = show(got) == show(expected);
                    say(std::string(ok ? "  ok: " : "  WRONG: ") + show(got));
                    ok ? ++passed : ++failed;
                } catch (const sz_jvm_JavaException& error) {
                    say(std::string("  WRONG: threw ") + error.what());
                    ++failed;
                }
            };
            const auto method = [&](std::uintptr_t klass, const char* n, const char* desc) {
                return runtime.find_method(klass, n, desc);
            };
            const auto value_of = [&](const char* desc, sz_jvm_Value arg) {
                const auto m = method(string_klass, "valueOf", desc);
                return sz_jvm_call(runtime, stub, thread, m, {}, {&arg, 1});
            };

            check("String.length()", [&] {
                return sz_jvm_call(runtime, stub, thread, method(string_klass, "length", "()I"), text, {});
            }, static_cast<std::int32_t>(name.size()));
            check("String.valueOf(int -12345)", [&] { return value_of("(I)Ljava/lang/String;", std::int32_t{-12345}); },
                  std::string("-12345"));
            check("String.valueOf(long 1234567890123)",
                  [&] { return value_of("(J)Ljava/lang/String;", std::int64_t{1234567890123}); },
                  std::string("1234567890123"));
            check("String.valueOf(float 1.5)", [&] { return value_of("(F)Ljava/lang/String;", 1.5f); },
                  std::string("1.5"));
            check("String.valueOf(double 2.5)", [&] { return value_of("(D)Ljava/lang/String;", 2.5); },
                  std::string("2.5"));
            check("String.valueOf(char 'x')", [&] { return value_of("(C)Ljava/lang/String;", u'x'); },
                  std::string("x"));
            check("String.charAt(0)", [&] {
                const sz_jvm_Value index = std::int32_t{0};
                return sz_jvm_call(runtime, stub, thread, method(string_klass, "charAt", "(I)C"), text, {&index, 1});
            }, static_cast<char16_t>(name.front()));
            check("Object.hashCode() virtual on the String (String.hashCode)", [&] {
                return sz_jvm_call(runtime, stub, thread, method(object_klass, "hashCode", "()I"), text, {});
            }, java_hash);
            check("Object.toString() special on the String", [&] {
                return sz_jvm_call(runtime, stub, thread, method(object_klass, "toString", "()Ljava/lang/String;"),
                                   text, {}, false);
            }, std::string("java.lang.String@") + hash_hex);

            say("call String.charAt(1000), expect StringIndexOutOfBoundsException");
            try {
                const sz_jvm_Value index = std::int32_t{1000};
                const auto got = sz_jvm_call(runtime, stub, thread,
                                             method(string_klass, "charAt", "(I)C"), text, {&index, 1});
                say("  WRONG: returned " + show(got));
                ++failed;
            } catch (const sz_jvm_JavaException& error) {
                const bool ok = error.class_name.find("StringIndexOutOfBoundsException") != std::string::npos;
                say(std::string(ok ? "  ok: threw " : "  WRONG: threw ") + error.what());
                ok ? ++passed : ++failed;
            }
            check("String.length() after the exception", [&] {
                return sz_jvm_call(runtime, stub, thread, method(string_klass, "length", "()I"), text, {});
            }, static_cast<std::int32_t>(name.size()));
        } catch (const std::exception& error) {
            say(std::string("probe_call: error: ") + error.what());
            ++failed;
        } catch (...) {
            say("probe_call: hardware fault");
            ++failed;
        }
        if (thread) {
            try {
                sz_jvm_detach_current_thread(vm);
                say("probe_call: detached");
            } catch (const std::exception& error) {
                say(std::string("probe_call: detach failed: ") + error.what());
            }
        }
    });
    worker.join();
    say("probe_call: " + std::to_string(passed) + " ok, " + std::to_string(failed) + " wrong");
    return failed == 0 && passed > 0;
}
