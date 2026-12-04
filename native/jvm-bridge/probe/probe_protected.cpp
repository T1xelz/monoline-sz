// Probe step "protected": our own classes, as E629 records, defined through
// the game's class loader. Every <binary.name>.e629 file next to the DLL
// (made by `sz encode`) is defined and initialized; the fixture class
// sz.probe.E629Probe (probe/fixture) is then also constructed and called.

#include <cstdint>
#include <filesystem>
#include <fstream>
#include <iterator>
#include <string>
#include <vector>

#include "probe.hpp"

constexpr std::string_view sz_probe_fixture_name = "sz.probe.E629Probe";

// What one step run needs for every record: the loader and Class.forName.
struct sz_probe_Loader {
    const sz_probe_Session& session;
    const sz_jvm_Runtime& runtime;
    sz_jvm_Global loader;
    sz_jvm_Method define;
    sz_jvm_Method for_name;
};

static std::vector<std::uint8_t> sz_probe_read_file(const std::filesystem::path& path) {
    std::ifstream file(path, std::ios::binary);
    return {std::istreambuf_iterator<char>(file), std::istreambuf_iterator<char>()};
}

static std::vector<std::filesystem::path> sz_probe_records(const std::filesystem::path& directory) {
    std::vector<std::filesystem::path> records;
    for (const auto& entry : std::filesystem::directory_iterator(directory)) {
        if (entry.path().extension() == ".e629") {
            records.push_back(entry.path());
        }
    }
    return records;
}

static sz_jvm_Global sz_probe_java_string(const sz_probe_Loader& loader, const std::string& text) {
    const auto* bytes = reinterpret_cast<const std::uint8_t*>(text.data());
    return sz_jvm_make_latin1_string(loader.runtime, loader.session.stub, loader.session.vm,
                                     loader.session.thread, bytes, text.size());
}

// ClassLoader.defineClass on the record. A second run in the same game
// session finds the class already defined; that is reported, not failed.
static void sz_probe_define(sz_probe_Report& report, const sz_probe_Loader& loader,
                            const std::string& name, const std::vector<std::uint8_t>& record) {
    const auto& session = loader.session;
    report.say("define " + name + " from " + std::to_string(record.size()) + " record bytes");

    const sz_jvm_Global bytes(loader.runtime, session.stub, session.vm,
                              sz_jvm_make_byte_array(loader.runtime, session.stub, session.thread,
                                                     record.data(), record.size()));
    const auto java_name = sz_probe_java_string(loader, name);
    const sz_jvm_Value arguments[] = {
            java_name.get(),
            bytes.get(),
            std::int32_t{0},
            static_cast<std::int32_t>(record.size()),
    };

    try {
        const auto mirror = sz_jvm_call(loader.runtime, session.stub, session.thread, loader.define,
                                        loader.loader.get(), arguments);
        report.check("defined", std::get_if<sz_jvm_ObjectRef>(&mirror) != nullptr);
    } catch (const sz_jvm_JavaException& error) {
        if (!error.class_name.ends_with("LinkageError")) {
            throw;
        }
        report.say("  already defined in this game session: " + error.message);
    }
}

// Class.forName(name, true, loader): finds the class and runs its <clinit>.
// The mirror is held by a handle: a GC may move it during later calls.
static sz_jvm_Global sz_probe_initialize(sz_probe_Report& report, const sz_probe_Loader& loader,
                                         const std::string& name) {
    const auto& session = loader.session;
    report.say("initialize " + name + " through Class.forName");

    const auto java_name = sz_probe_java_string(loader, name);
    const sz_jvm_Value arguments[] = {java_name.get(), true, loader.loader.get()};
    const auto mirror = std::get<sz_jvm_ObjectRef>(sz_jvm_call(
            loader.runtime, session.stub, session.thread, loader.for_name, {}, arguments, false));
    report.check("Class " + sz_probe_hex(mirror.address), static_cast<bool>(mirror));
    return {loader.runtime, session.stub, session.vm, mirror};
}

// The fixture: the constructor sets x = 7, v() returns 10, w() counts calls.
static void sz_probe_check_fixture(sz_probe_Report& report, const sz_probe_Loader& loader,
                                   const sz_jvm_Global& mirror) {
    const auto& session = loader.session;
    const auto& runtime = loader.runtime;
    const auto klass = *reinterpret_cast<const std::uintptr_t*>(mirror.get().address
                                                                + runtime.layout().mirror_klass);
    const auto call = [&](const sz_jvm_Method& method, sz_jvm_ObjectRef receiver) {
        return sz_jvm_call(runtime, session.stub, session.thread, method, receiver, {}, false);
    };

    report.say("new E629Probe() through Class.newInstance");
    const auto new_instance =
            runtime.find_method(mirror.get().klass, "newInstance", "()Ljava/lang/Object;", false);
    const auto instance = std::get<sz_jvm_ObjectRef>(call(new_instance, mirror.get()));
    const auto x = std::get<std::int32_t>(runtime.read_field(instance, "x", "I"));
    report.check("x = " + std::to_string(x), x == 7);

    report.say("call E629Probe.v()");
    const auto v = std::get<std::int32_t>(call(runtime.find_method(klass, "v", "()I", true), {}));
    report.check("v() = " + std::to_string(v), v == 10);

    const auto calls = runtime.find_field(klass, "calls", "I", true);
    const auto before = std::get<std::int32_t>(runtime.read_static(calls));
    report.say("call E629Probe.w(), calls = " + std::to_string(before));
    (void)call(runtime.find_method(klass, "w", "()V", true), {});
    const auto after = std::get<std::int32_t>(runtime.read_static(calls));
    report.check("calls = " + std::to_string(after), after == before + 1);
}

void sz_probe_protected(sz_probe_Report& report) {
    try {
        const auto records = sz_probe_records(sz_probe_directory());
        if (records.empty()) {
            report.fail("no .e629 records next to the DLL: make them with sz encode");
            return;
        }

        const sz_probe_Session session(report, "sz_probe_protected");
        const sz_jvm_Runtime runtime;
        const auto system_loader = runtime.system_loader();
        const auto class_klass =
                runtime.object(*reinterpret_cast<const std::uintptr_t*>(
                                       runtime.string_klass() + runtime.layout().klass_mirror))
                        .klass;
        const sz_probe_Loader loader{
                session,
                runtime,
                sz_jvm_Global(runtime, session.stub, session.vm, system_loader),
                runtime.find_method(system_loader.klass, "defineClass",
                                    "(Ljava/lang/String;[BII)Ljava/lang/Class;", false),
                runtime.find_method(class_klass, "forName",
                                    "(Ljava/lang/String;ZLjava/lang/ClassLoader;)Ljava/lang/Class;",
                                    true),
        };

        for (const auto& path : records) {
            const auto name = path.stem().string();
            sz_probe_define(report, loader, name, sz_probe_read_file(path));
            const auto mirror = sz_probe_initialize(report, loader, name);
            if (name == sz_probe_fixture_name) {
                sz_probe_check_fixture(report, loader, mirror);
            }
        }
    } catch (const sz_jvm_JavaException& error) {
        report.fail(std::string("Java threw ") + error.what());
    } catch (const std::exception& error) {
        report.fail(error.what());
    }
}
