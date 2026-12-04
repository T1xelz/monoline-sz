// Probe step "jcall": typed Java calls through call_stub (sz_jvm_call): static
// and virtual calls, every argument kind, invokespecial, and a Java exception.

#include <cstdint>
#include <cstdio>
#include <functional>
#include <string>

#include "probe.hpp"

// String.hashCode() of a Latin-1 string, as Java computes it.
static std::int32_t sz_probe_java_hash(const std::string& text) {
    std::uint32_t hash = 0;
    for (const unsigned char character : text) {
        hash = 31U * hash + character;
    }
    return static_cast<std::int32_t>(hash);
}

void sz_probe_call(sz_probe_Report& report) {
    try {
        const sz_probe_Session session(report, "sz_probe_call");
        const sz_jvm_Runtime runtime;
        const auto call = [&](const sz_jvm_Method& method, sz_jvm_ObjectRef receiver,
                              std::span<const sz_jvm_Value> arguments = {},
                              bool is_virtual = true) {
            return sz_jvm_call(runtime, session.stub, session.thread, method, receiver, arguments,
                               is_virtual);
        };

        const auto text = sz_probe_some_string(runtime);
        const auto string_klass = text.klass;
        const auto object_klass = *reinterpret_cast<const std::uintptr_t*>(
                string_klass + runtime.layout().klass_super);
        const auto name = runtime.read_string(text).value();
        report.say("receiver \"" + name + "\", String Klass " + sz_probe_hex(string_klass)
                   + ", Object Klass " + sz_probe_hex(object_klass));

        const auto expect = [&](const std::string& label, const std::function<sz_jvm_Value()>& run,
                                const sz_jvm_Value& expected) {
            report.say("call " + label + ", expect " + sz_probe_show(expected));
            try {
                const auto got = sz_probe_show(run());
                report.check(got, got == sz_probe_show(expected));
            } catch (const sz_jvm_JavaException& error) {
                report.check(std::string("threw ") + error.what(), false);
            }
        };
        const auto value_of = [&](const char* descriptor, sz_jvm_Value argument) {
            const auto method = runtime.find_method(string_klass, "valueOf", descriptor);
            return call(method, {}, {&argument, 1});
        };
        const auto length = runtime.find_method(string_klass, "length", "()I");
        const auto char_at = runtime.find_method(string_klass, "charAt", "(I)C");
        const auto expected_length = static_cast<std::int32_t>(name.size());

        expect("String.length()", [&] { return call(length, text); }, expected_length);
        expect(
                "String.valueOf(int -12345)",
                [&] { return value_of("(I)Ljava/lang/String;", std::int32_t{-12345}); },
                std::string("-12345"));
        expect(
                "String.valueOf(long 1234567890123)",
                [&] { return value_of("(J)Ljava/lang/String;", std::int64_t{1234567890123}); },
                std::string("1234567890123"));
        expect(
                "String.valueOf(float 1.5)",
                [&] { return value_of("(F)Ljava/lang/String;", 1.5F); }, std::string("1.5"));
        expect(
                "String.valueOf(double 2.5)",
                [&] { return value_of("(D)Ljava/lang/String;", 2.5); }, std::string("2.5"));
        expect(
                "String.valueOf(char 'x')", [&] { return value_of("(C)Ljava/lang/String;", u'x'); },
                std::string("x"));
        expect(
                "String.charAt(0)",
                [&] {
                    const sz_jvm_Value index = std::int32_t{0};
                    return call(char_at, text, {&index, 1});
                },
                static_cast<char16_t>(name.front()));

        const auto java_hash = sz_probe_java_hash(name);
        expect(
                "Object.hashCode() virtual on the String (String.hashCode)",
                [&] { return call(runtime.find_method(object_klass, "hashCode", "()I"), text); },
                java_hash);

        char hash_hex[16]{};
        std::snprintf(hash_hex, sizeof hash_hex, "%x", static_cast<std::uint32_t>(java_hash));
        expect(
                "Object.toString() special on the String",
                [&] {
                    const auto method =
                            runtime.find_method(object_klass, "toString", "()Ljava/lang/String;");
                    return call(method, text, {}, false);
                },
                std::string("java.lang.String@") + hash_hex);

        report.say("call String.charAt(1000), expect StringIndexOutOfBoundsException");
        try {
            const sz_jvm_Value index = std::int32_t{1000};
            report.check("returned " + sz_probe_show(call(char_at, text, {&index, 1})), false);
        } catch (const sz_jvm_JavaException& error) {
            const bool expected =
                    error.class_name.find("StringIndexOutOfBoundsException") != std::string::npos;
            report.check(std::string("threw ") + error.what(), expected);
        }
        expect(
                "String.length() after the exception", [&] { return call(length, text); },
                expected_length);
    } catch (const std::exception& error) {
        report.fail(error.what());
    }
}
