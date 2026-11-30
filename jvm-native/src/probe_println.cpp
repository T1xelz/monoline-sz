// Calls patched Version.main and getVersion once; the Python utility owns rollback.
#include "sz/jvm_attach.hpp"

#include <Windows.h>

#include <exception>
#include <filesystem>
#include <fstream>
#include <stdexcept>
#include <string>
#include <variant>

static DWORD WINAPI sz_println_worker(void* parameter) {
    wchar_t path[MAX_PATH]{};
    const auto length = GetModuleFileNameW(static_cast<HMODULE>(parameter), path, MAX_PATH);
    if (!length || length >= MAX_PATH) {
        return 1;
    }
    auto log_path = std::filesystem::path(path);
    log_path.replace_extension(".log");
    std::ofstream log(log_path);
    if (!log) {
        return 1;
    }
    log << "pid " << GetCurrentProcessId() << ", tick_ms " << GetTickCount64() << std::endl;

    sz_jvm_JavaVm vm;
    bool attached = false;
    bool passed = false;
    try {
        log << "discover JavaVM" << std::endl;
        vm = sz_jvm_find_java_vm();
        log << "discover call_stub" << std::endl;
        const auto stub = sz_jvm_find_call_stub();
        log << "attach worker" << std::endl;
        const auto thread = sz_jvm_attach_current_thread(vm, "sz_println_probe");
        attached = true;
        log << "attached JavaThread 0x" << std::hex << thread << std::dec << std::endl;

        log << "locate org.lwjgl.Version.main([Ljava/lang/String;)V" << std::endl;
        sz_jvm_Runtime runtime;
        const auto klass = runtime.find_klass("org.lwjgl.Version");
        const auto method = runtime.find_method(klass, "main", "([Ljava/lang/String;)V", true);
        const auto entries = runtime.method_entries(method);
        log << "Method 0x" << std::hex << method.address << ", code 0x" << entries.code
            << ", entry 0x" << entries.from_interpreted << std::dec << std::endl;
        if (entries.code) {
            throw std::runtime_error("target is compiled; select an interpreted target before invoking");
        }

        const sz_jvm_Value args[] = {std::monostate{}};
        log << "invoke Version.main(null)" << std::endl;
        (void)sz_jvm_call(runtime, stub, thread, method, {}, args, false);
        log << "Version.main returned" << std::endl;

        log << "locate org.lwjgl.Version.getVersion()Ljava/lang/String;" << std::endl;
        const auto get_version = runtime.find_method(klass, "getVersion", "()Ljava/lang/String;", true);
        const auto version_entries = runtime.method_entries(get_version);
        log << "Method 0x" << std::hex << get_version.address << ", code 0x" << version_entries.code
            << ", entry 0x" << version_entries.from_interpreted << std::dec << std::endl;
        if (version_entries.code) {
            throw std::runtime_error("getVersion is compiled; select an interpreted target before invoking");
        }
        log << "invoke Version.getVersion()" << std::endl;
        const auto version = sz_jvm_call(runtime, stub, thread, get_version, {}, {}, false);
        const auto* text = std::get_if<std::string>(&version);
        if (!text) {
            throw std::runtime_error("Version.getVersion returned null instead of a String");
        }
        log << "Version.getVersion returned \"" << *text << '"' << std::endl;
        passed = true;
    } catch (const std::exception& error) {
        log << "error: " << error.what() << std::endl;
    } catch (...) {
        log << "error: hardware fault or unknown exception" << std::endl;
    }

    if (attached) {
        log << "detach worker" << std::endl;
        try {
            sz_jvm_detach_current_thread(vm);
            log << "detached" << std::endl;
        } catch (const std::exception& error) {
            log << "detach error: " << error.what() << std::endl;
            passed = false;
        } catch (...) {
            log << "detach error: hardware fault or unknown exception" << std::endl;
            passed = false;
        }
    }
    log << (passed ? "invocation passed" : "invocation failed") << std::endl;
    return passed ? 0 : 1;
}

BOOL APIENTRY DllMain(HMODULE module, DWORD reason, LPVOID) {
    if (reason == DLL_PROCESS_ATTACH) {
        DisableThreadLibraryCalls(module);
        const auto thread = CreateThread(nullptr, 0, sz_println_worker, module, 0, nullptr);
        if (!thread) {
            return FALSE;
        }
        CloseHandle(thread);
    }
    return TRUE;
}
