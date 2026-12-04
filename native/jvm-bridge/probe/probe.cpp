// The probe DLL: checks jvm-bridge inside the running game. Load it with
// `sz live load <dll>`; it runs the steps on its own thread and writes one
// file per step next to itself, and their progress to probe.log.
//
// Steps run in this order, the riskiest last. Without probe-steps.txt next to
// the DLL only the read-only ones run (layout, methods); list step names in
// that file (space or line separated) to choose.

#include "probe.hpp"

#include <Windows.h>

#include <array>
#include <chrono>
#include <exception>
#include <filesystem>
#include <fstream>
#include <set>
#include <string>
#include <string_view>

#include <sz/jvm_layout.hpp>

struct sz_probe_Step {
    std::string_view name;
    std::string_view file;
    void (*run)(sz_probe_Report& report);
    std::string_view what;
};

constexpr std::array sz_probe_steps{
        sz_probe_Step{"layout", "jvm-layout.txt", sz_probe_layout, "the measured HotSpot layout"},
        sz_probe_Step{"methods", "methods.txt", sz_probe_methods,
                      "every method of every system-loader class"},
        sz_probe_Step{"jcall", "jcall-probe.txt", sz_probe_call, "typed calls through call_stub"},
        sz_probe_Step{"wrappers", "wrappers-probe.txt", sz_probe_wrappers,
                      "game values through game.hpp"},
        sz_probe_Step{"write", "write-probe.txt", sz_probe_write,
                      "field writes, restored; a reference across a GC"},
        sz_probe_Step{"reliable", "reliable-probe.txt", sz_probe_reliable,
                      "global handles across GCs, one runtime on two threads"},
        sz_probe_Step{"write2", "write2-probe.txt", sz_probe_write2,
                      "an encoded field, array element writes"},
        sz_probe_Step{"protected", "protected-probe.txt", sz_probe_protected,
                      "our own classes from E629 records"},
};

static HMODULE sz_probe_module{};

std::filesystem::path sz_probe_directory() {
    wchar_t buffer[MAX_PATH]{};
    GetModuleFileNameW(sz_probe_module, buffer, MAX_PATH);
    return std::filesystem::path(buffer).parent_path();
}

static std::set<std::string, std::less<>>
sz_probe_selected(const std::filesystem::path& directory) {
    std::set<std::string, std::less<>> steps;
    std::ifstream file(directory / "probe-steps.txt");
    for (std::string word; file >> word;) {
        steps.insert(word);
    }
    if (steps.empty()) {
        steps = {"layout", "methods"};
    }
    return steps;
}

void sz_probe_layout(sz_probe_Report& report) {
    report.say(sz_jvm_layout_to_string(sz_jvm_process_layout()));
}

void sz_probe_methods(sz_probe_Report& report) {
    const sz_jvm_Runtime runtime;
    int classes = 0;
    int methods = 0;
    int overpasses = 0;
    int failed = 0;
    for (const auto& klass : runtime.classes_view()) {
        if (klass.name.starts_with('[')) {
            continue;
        }
        ++classes;
        try {
            for (const auto& method : runtime.declared_methods_view(klass.address)) {
                // Made by the VM, not in the class file: left out so the list matches the jar.
                if (method.overpass) {
                    ++overpasses;
                    continue;
                }
                report.say(klass.name + '\t' + method.name + '\t' + method.descriptor + '\t'
                           + sz_probe_hex(method.flags));
                ++methods;
            }
        } catch (const std::exception& error) {
            report.say("#error " + klass.name + ' ' + error.what());
            ++failed;
        }
    }
    report.say("# " + std::to_string(classes) + " classes, " + std::to_string(methods)
               + " methods, " + std::to_string(overpasses) + " VM overpasses skipped, "
               + std::to_string(failed) + " classes failed");
}

static void sz_probe_run(std::ofstream& log, const std::filesystem::path& directory,
                         const sz_probe_Step& step) {
    log << "step " << step.name << " (" << step.what << "): start" << std::endl;
    const auto started = std::chrono::steady_clock::now();
    try {
        std::ofstream out(directory / step.file);
        sz_probe_Report report(out);
        step.run(report);
        const auto milliseconds = std::chrono::duration_cast<std::chrono::milliseconds>(
                                          std::chrono::steady_clock::now() - started)
                                          .count();
        log << "step " << step.name << ": done in " << milliseconds << " ms, " << report.summary()
            << std::endl;
    } catch (const std::exception& error) {
        log << "step " << step.name << ": error: " << error.what() << std::endl;
    } catch (...) {
        // Built with /EHa: a hardware fault inside a step lands here instead
        // of taking the game down.
        log << "step " << step.name << ": hardware fault" << std::endl;
    }
}

static DWORD WINAPI sz_probe_worker(void*) {
    const auto directory = sz_probe_directory();
    std::ofstream log(directory / "probe.log");
    log << "probe loaded, output in " << directory.string() << std::endl;

    const auto selected = sz_probe_selected(directory);
    for (const auto& step : sz_probe_steps) {
        if (selected.contains(step.name)) {
            sz_probe_run(log, directory, step);
        }
    }
    log << "all steps finished" << std::endl;
    return 0;
}

BOOL APIENTRY DllMain(HMODULE module, DWORD reason, LPVOID) {
    if (reason == DLL_PROCESS_ATTACH) {
        sz_probe_module = module;
        DisableThreadLibraryCalls(module);
        // Never work under the loader lock: the steps attach threads to the JVM.
        if (const auto thread = CreateThread(nullptr, 0, sz_probe_worker, nullptr, 0, nullptr)) {
            CloseHandle(thread);
        }
    }
    return TRUE;
}
