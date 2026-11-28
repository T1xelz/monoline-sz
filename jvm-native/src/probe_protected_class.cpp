#include "sz/jvm_attach.hpp"
#include "sz/jvm_bridge.hpp"

#include "probe_protected_record.hpp"

#include <cstdint>
#include <cstring>
#include <memory>
#include <ostream>
#include <stdexcept>
#include <string>
#include <variant>
#include <vector>

static std::uintptr_t sz_jvm_probe_protected_klass(const sz_jvm_Runtime& runtime,
                                                   sz_jvm_ObjectRef mirror) {
    std::uintptr_t klass{};
    std::memcpy(&klass,
                reinterpret_cast<const void*>(mirror.address + runtime.layout().mirror_klass),
                sizeof(klass));
    return klass;
}

void sz_jvm_probe_protected_class(std::ostream& log) {
    const auto vm = sz_jvm_find_java_vm();
    const auto stub = sz_jvm_find_call_stub();
    const auto thread = sz_jvm_attach_current_thread(vm, "sz_jvm_probe_protected_class");
    log << "attached" << std::endl;

    try {
        sz_jvm_Runtime runtime;
        const auto loader = runtime.system_loader();
        sz_jvm_Global loader_root(runtime, stub, vm, loader);
        const auto define = runtime.find_method(
            loader.klass, "defineClass", "(Ljava/lang/String;[BII)Ljava/lang/Class;", false);
        const auto resolve = runtime.find_method(
            loader.klass, "resolveClass", "(Ljava/lang/Class;)V", false);
        std::vector<std::unique_ptr<sz_jvm_Global>> roots;
        sz_jvm_ObjectRef main_mirror{};
        std::uintptr_t main_klass{};
        for (std::size_t index = 0; index < sz_jvm_e629_probe_record_count; ++index) {
            const auto& record = sz_jvm_e629_probe_records[index];
            const auto record_size = record.size;
            const auto record_bytes = sz_jvm_make_byte_array(runtime, stub, thread,
                                                              record.data, record_size);
            roots.push_back(std::make_unique<sz_jvm_Global>(runtime, stub, vm, record_bytes));
            const auto* binary_name = reinterpret_cast<const std::uint8_t*>(record.binary_name);
            const auto name_size = std::char_traits<char>::length(record.binary_name);
            auto name_root = std::make_unique<sz_jvm_Global>(
                sz_jvm_make_latin1_string(runtime, stub, vm, thread, binary_name, name_size));
            const sz_jvm_Value define_args[] = {
                name_root->get(), roots.back()->get(), std::int32_t{0},
                std::int32_t{static_cast<std::int32_t>(record_size)},
            };
            log << "define protected record for " << record.binary_name
                << " (" << record_size << " encrypted bytes)" << std::endl;
            const auto value = sz_jvm_call(runtime, stub, thread, define, loader_root.get(),
                                           define_args, true);
            const auto* mirror = std::get_if<sz_jvm_ObjectRef>(&value);
            if (!mirror || !*mirror) throw std::runtime_error("ClassLoader.defineClass returned null");
            roots.push_back(std::make_unique<sz_jvm_Global>(runtime, stub, vm, *mirror));
            const auto klass = sz_jvm_probe_protected_klass(runtime, *mirror);
            if (!klass) throw std::runtime_error("defined class mirror has no Klass pointer");
            log << "defined Klass=0x" << std::hex << klass << std::dec << std::endl;

            const sz_jvm_Value resolve_args[] = {*mirror};
            (void)sz_jvm_call(runtime, stub, thread, resolve, loader_root.get(), resolve_args, true);
            log << "resolved class" << std::endl;
            const auto get_name = runtime.find_method(
                mirror->klass, "getName", "()Ljava/lang/String;", false);
            (void)sz_jvm_call(runtime, stub, thread, get_name, *mirror, {}, true);
            log << "cached class name" << std::endl;
            if (record.is_main) {
                main_mirror = roots.back()->get();
                main_klass = klass;
            }
        }
        if (!main_mirror || !main_klass) throw std::runtime_error("encoded records contain no main class");

        const auto for_name = runtime.find_method(
            main_mirror.klass, "forName",
            "(Ljava/lang/String;ZLjava/lang/ClassLoader;)Ljava/lang/Class;", true);
        const auto* binary_name = reinterpret_cast<const std::uint8_t*>(sz_jvm_e629_probe_binary_name);
        constexpr auto name_size = sizeof(sz_jvm_e629_probe_binary_name) - 1;
        auto name_root = sz_jvm_make_latin1_string(runtime, stub, vm, thread, binary_name, name_size);
        const sz_jvm_Value initialize_args[] = {
            name_root.get(), true, loader_root.get(),
        };
        (void)sz_jvm_call(runtime, stub, thread, for_name, {}, initialize_args, false);
        log << "initialized class" << std::endl;

        if constexpr (sz_jvm_e629_probe_fixture) {
            const auto field = runtime.find_field(main_klass, "x", "I", false);
            log << "field x offset=" << field.offset << std::endl;

            const auto new_instance = runtime.find_method(
                main_mirror.klass, "newInstance", "()Ljava/lang/Object;", false);
            const auto instance_value = sz_jvm_call(runtime, stub, thread, new_instance,
                                                    main_mirror, {}, true);
            const auto* instance = std::get_if<sz_jvm_ObjectRef>(&instance_value);
            if (!instance || !*instance) throw std::runtime_error("Class.newInstance returned null");
            sz_jvm_Global instance_root(runtime, stub, vm, *instance);
            const auto initial_x = runtime.read_field(instance_root.get(), "x", "I");
            if (std::get<std::int32_t>(initial_x) != 0) {
                throw std::runtime_error("new instance has unexpected initial field value");
            }
            log << "constructed instance; field x=" << std::get<std::int32_t>(initial_x)
                << std::endl;

            const auto method = runtime.find_method(main_klass, "v", "()I", true);
            const auto entries = runtime.method_entries(method);
            log << "v() entries: i2i=0x" << std::hex << entries.i2i
                << ", interpreted=0x" << entries.from_interpreted
                << ", compiled=0x" << entries.from_compiled
                << ", code=0x" << entries.code << std::dec << std::endl;
            const auto method_result = sz_jvm_call(runtime, stub, thread, method, {}, {}, false);
            const auto* returned = std::get_if<std::int32_t>(&method_result);
            if (!returned || *returned != 10) {
                throw std::runtime_error("v()I did not return 10");
            }
            log << "invoked " << sz_jvm_e629_probe_binary_name << ".v(), result="
                << *returned << std::endl;
            const auto second_method = runtime.find_method(main_klass, "w", "()V", true);
            (void)sz_jvm_call(runtime, stub, thread, second_method, {}, {}, false);
            log << "invoked " << sz_jvm_e629_probe_binary_name << ".w()" << std::endl;
        } else if constexpr (sz_jvm_e629_probe_int_check) {
            const auto method = runtime.find_method(
                main_klass, sz_jvm_e629_probe_method_name, "()I", true);
            const auto result = sz_jvm_call(runtime, stub, thread, method, {}, {}, false);
            const auto* returned = std::get_if<std::int32_t>(&result);
            if (!returned) {
                throw std::runtime_error("probe method did not return int");
            }
            log << "invoked " << sz_jvm_e629_probe_binary_name << "."
                << sz_jvm_e629_probe_method_name << "(), result=" << *returned << std::endl;
            if (*returned != sz_jvm_e629_probe_expected_int) {
                try {
                    const auto diagnostic_method = runtime.find_method(
                        main_klass, "probeDiagnostic", "()Ljava/lang/String;", true);
                    const auto diagnostic_result = sz_jvm_call(
                        runtime, stub, thread, diagnostic_method, {}, {}, false);
                    if (const auto* diagnostic = std::get_if<std::string>(&diagnostic_result)) {
                        log << "probeDiagnostic(): " << *diagnostic << std::endl;
                    }
                } catch (const std::out_of_range&) {
                } catch (const sz_jvm_JavaException& diagnostic_error) {
                    log << "probeDiagnostic() threw " << diagnostic_error.class_name
                        << (diagnostic_error.message.empty() ? ""
                            : ": " + diagnostic_error.message) << std::endl;
                }
                throw std::runtime_error("probe method returned " + std::to_string(*returned)
                                         + ", expected "
                                         + std::to_string(sz_jvm_e629_probe_expected_int));
            }
        }
    } catch (const sz_jvm_JavaException& error) {
        throw std::runtime_error("protected ClassLoader.defineClass threw " + error.class_name
                                 + (error.message.empty() ? "" : ": " + error.message));
    }
}
