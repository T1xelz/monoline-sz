// Test DLL for jvm_bridge. Load it into the running game; it runs the
// steps below on its own thread and writes one file per step next to itself.
//
// Steps (all by default, in this order; the riskiest last):
//   layout   jvm-layout.txt  sz_jvm_layout_to_string() of the measured layout
//   methods  methods.txt     every method of every system-loader class
//   jni      jni-probe.txt   sz_jvm_probe_jni(): attach a thread, call Java
//   jcall    jcall-probe.txt sz_jvm_probe_call(): typed calls via call_stub
//   wrappers wrappers-probe.txt game values through the generated sz_game.hpp
//   write    write-probe.txt    field writes (primitive, wrapper, reference + GC), restored
//   reliable reliable-probe.txt global handles across GCs, runtime shared by two threads
//   write2   write2-probe.txt   encoded field via inverse codec (pitch), array element writes
//   defclass defclass-probe.txt define our own class, call its static method
//   patch    patch-probe.txt    patch that class's bytecode live, call again
//   jvmti    jvmti-probe.txt    reach a JVMTI env, RedefineClasses our own class P2
// Progress and errors of all steps go to probe.log.
//
// To run only some steps, put their names (space or line separated) in
// probe-steps.txt next to the DLL.

#include <sz/jvm_attach.hpp>
#include <sz/jvm_bridge.hpp>
#include <sz/jvm_layout.hpp>

#include <Windows.h>

#include <chrono>
#include <exception>
#include <filesystem>
#include <fstream>
#include <functional>
#include <set>
#include <sstream>
#include <string>

void sz_jvm_probe_protected_class(std::ostream& log);  // probe_protected_class.cpp

#ifdef SZ_JVM_PROBE_WRAPPERS
void sz_jvm_probe_wrappers(std::ostream& log);  // probe_wrappers.cpp
void sz_jvm_probe_write(std::ostream& log);     // probe_write.cpp
void sz_jvm_probe_reliable(std::ostream& log);  // probe_reliable.cpp
void sz_jvm_probe_write2(std::ostream& log);    // probe_write2.cpp
void sz_jvm_probe_defclass(std::ostream& log);  // probe_define.cpp
void sz_jvm_probe_patch(std::ostream& log);     // probe_define.cpp
void sz_jvm_probe_jvmti(std::ostream& log);     // probe_jvmti.cpp
#endif

static HMODULE self_module{};

static std::filesystem::path output_directory() {
    wchar_t buffer[MAX_PATH]{};
    GetModuleFileNameW(self_module, buffer, MAX_PATH);
    return std::filesystem::path(buffer).parent_path();
}

static std::set<std::string> selected_steps(const std::filesystem::path& directory) {
    std::set<std::string> steps;
    std::ifstream file(directory / "probe-steps.txt");
    for (std::string word; file >> word;) steps.insert(word);
    // jni, jcall, wrappers, write, reliable, write2, defclass, patch, jvmti and protected_class are off by default. Opt in via
    // probe-steps.txt (for example a single line "jcall").
    if (steps.empty()) steps = {"layout", "methods"};
    return steps;
}

static void run_step(std::ofstream& log, const std::string& name, const std::function<void()>& body) {
    log << "step " << name << ": start" << std::endl;
    const auto started = std::chrono::steady_clock::now();
    try {
        body();
        const auto ms = std::chrono::duration_cast<std::chrono::milliseconds>(
            std::chrono::steady_clock::now() - started).count();
        log << "step " << name << ": done in " << ms << " ms" << std::endl;
    } catch (const std::exception& error) {
        log << "step " << name << ": error: " << error.what() << std::endl;
    } catch (...) {
        log << "step " << name << ": hardware fault or unknown exception" << std::endl;
    }
}

static void step_layout(const std::filesystem::path& directory) {
    std::ofstream out(directory / "jvm-layout.txt");
    out << sz_jvm_layout_to_string(sz_jvm_process_layout());
}

static void step_methods(const std::filesystem::path& directory, std::ofstream& log) {
    sz_jvm_Runtime runtime;
    std::ofstream out(directory / "methods.txt");
    std::size_t classes = 0, methods = 0, overpasses = 0, failed = 0;
    for (const auto& klass : runtime.classes_view()) {
        if (klass.name.starts_with('[')) continue;
        ++classes;
        try {
            for (const auto& m : runtime.declared_methods_view(klass.address)) {
                if (m.overpass) {  // VM-generated, not in the class file: keep methods.txt comparable to the jar
                    ++overpasses;
                    continue;
                }
                out << klass.name << '\t' << m.name << '\t' << m.descriptor << '\t'
                    << std::hex << m.flags << std::dec << '\n';
                ++methods;
            }
        } catch (const std::exception& error) {
            out << "#error " << klass.name << ' ' << error.what() << '\n';
            ++failed;
        }
        if (classes % 2000 == 0) {
            log << "  methods: " << classes << " classes so far" << std::endl;
        }
    }
    log << "  methods: " << classes << " classes, " << methods << " methods, "
        << overpasses << " VM overpasses skipped, " << failed << " classes failed" << std::endl;
}

static DWORD WINAPI worker(void*) {
    const auto directory = output_directory();
    std::ofstream log(directory / "probe.log");
    log << "sz_jvm_probe loaded, output in " << directory.string() << std::endl;
    const auto steps = selected_steps(directory);
    if (steps.contains("layout")) run_step(log, "layout", [&] { step_layout(directory); });
    if (steps.contains("methods")) run_step(log, "methods", [&] { step_methods(directory, log); });
    if (steps.contains("protected_class")) {
        run_step(log, "protected_class", [&] {
            std::ofstream out(directory / "protected-class-probe.txt");
            sz_jvm_probe_protected_class(out);
        });
    }
    if (steps.contains("jni")) {
        run_step(log, "jni", [&] {
            std::ofstream out(directory / "jni-probe.txt");
            log << "  jni: " << (sz_jvm_probe_jni(out) ? "Java call works" : "Java call did not work")
                << std::endl;
        });
    }
    if (steps.contains("jcall")) {
        run_step(log, "jcall", [&] {
            std::ofstream out(directory / "jcall-probe.txt");
            log << "  jcall: " << (sz_jvm_probe_call(out) ? "all calls as expected"
                                                          : "some calls failed, see jcall-probe.txt")
                << std::endl;
        });
    }
    if (steps.contains("wrappers")) {
#ifdef SZ_JVM_PROBE_WRAPPERS
        run_step(log, "wrappers", [&] {
            std::ofstream out(directory / "wrappers-probe.txt");
            sz_jvm_probe_wrappers(out);
        });
#else
        log << "step wrappers: not built in (no remapper mappings at build time)" << std::endl;
#endif
    }
    if (steps.contains("write")) {
#ifdef SZ_JVM_PROBE_WRAPPERS
        run_step(log, "write", [&] {
            std::ofstream out(directory / "write-probe.txt");
            sz_jvm_probe_write(out);
        });
#else
        log << "step write: not built in (no remapper mappings at build time)" << std::endl;
#endif
    }
    if (steps.contains("reliable")) {
#ifdef SZ_JVM_PROBE_WRAPPERS
        run_step(log, "reliable", [&] {
            std::ofstream out(directory / "reliable-probe.txt");
            sz_jvm_probe_reliable(out);
        });
#else
        log << "step reliable: not built in (no remapper mappings at build time)" << std::endl;
#endif
    }
    if (steps.contains("write2")) {
#ifdef SZ_JVM_PROBE_WRAPPERS
        run_step(log, "write2", [&] {
            std::ofstream out(directory / "write2-probe.txt");
            sz_jvm_probe_write2(out);
        });
#else
        log << "step write2: not built in (no remapper mappings at build time)" << std::endl;
#endif
    }
    if (steps.contains("defclass")) {
#ifdef SZ_JVM_PROBE_WRAPPERS
        run_step(log, "defclass", [&] {
            std::ofstream out(directory / "defclass-probe.txt");
            sz_jvm_probe_defclass(out);
        });
#else
        log << "step defclass: not built in (no remapper mappings at build time)" << std::endl;
#endif
    }
    if (steps.contains("patch")) {
#ifdef SZ_JVM_PROBE_WRAPPERS
        run_step(log, "patch", [&] {
            std::ofstream out(directory / "patch-probe.txt");
            sz_jvm_probe_patch(out);
        });
#else
        log << "step patch: not built in (no remapper mappings at build time)" << std::endl;
#endif
    }
    if (steps.contains("jvmti")) {
#ifdef SZ_JVM_PROBE_WRAPPERS
        run_step(log, "jvmti", [&] {
            std::ofstream out(directory / "jvmti-probe.txt");
            sz_jvm_probe_jvmti(out);
        });
#else
        log << "step jvmti: not built in (no remapper mappings at build time)" << std::endl;
#endif
    }
    log << "all steps finished" << std::endl;
    return 0;
}

BOOL APIENTRY DllMain(HMODULE module, DWORD reason, LPVOID) {
    if (reason == DLL_PROCESS_ATTACH) {
        self_module = module;
        DisableThreadLibraryCalls(module);
        // Never work under the loader lock: the JNI probe starts and joins a
        // thread of its own.
        if (const auto thread = CreateThread(nullptr, 0, worker, nullptr, 0, nullptr)) {
            CloseHandle(thread);
        }
    }
    return TRUE;
}
