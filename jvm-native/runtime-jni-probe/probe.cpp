#include "sz/jvm_attach.hpp"
#include <Windows.h>
#include <jni.h>
#include <array>
#include <cstddef>
#include <cstdint>
#include <cstring>
#include <filesystem>
#include <fstream>
#include <iomanip>
#include <iostream>
#include <stdexcept>

static_assert(offsetof(JNINativeInterface_, DeleteLocalRef) / sizeof(void*) == 23);
static_assert(offsetof(JNINativeInterface_, GetArrayLength) / sizeof(void*) == 171);
static_assert(offsetof(JNINativeInterface_, NewByteArray) / sizeof(void*) == 176);
static_assert(offsetof(JNINativeInterface_, GetByteArrayRegion) / sizeof(void*) == 200);
static_assert(offsetof(JNINativeInterface_, SetByteArrayRegion) / sizeof(void*) == 208);
static_assert(offsetof(JNINativeInterface_, ExceptionCheck) / sizeof(void*) == 228);

enum SzJniOperation { SZ_JNI_CHECK, SZ_JNI_NEW, SZ_JNI_LENGTH, SZ_JNI_SET, SZ_JNI_GET, SZ_JNI_DELETE };
struct SzJniCall {
    JNIEnv* env{};
    jbyteArray array{};
    jbyte* bytes{};
    jint result{};
};

// Keep SEH separate from C++ objects with destructors.
static DWORD sz_jni_guard(SzJniOperation operation, SzJniCall* call) {
    __try {
        switch (operation) {
        case SZ_JNI_CHECK:
            call->result = call->env->ExceptionCheck();
            break;
        case SZ_JNI_NEW:
            call->array = call->env->NewByteArray(8);
            break;
        case SZ_JNI_LENGTH:
            call->result = call->env->GetArrayLength(call->array);
            break;
        case SZ_JNI_SET:
            call->env->SetByteArrayRegion(call->array, 2, 4, call->bytes);
            break;
        case SZ_JNI_GET:
            call->env->GetByteArrayRegion(call->array, 0, 8, call->bytes);
            break;
        case SZ_JNI_DELETE:
            call->env->DeleteLocalRef(call->array);
            break;
        }
        return 0;
    } __except (EXCEPTION_EXECUTE_HANDLER) {
        return GetExceptionCode();
    }
}

static bool sz_jni_executable(std::uintptr_t pointer) {
    MEMORY_BASIC_INFORMATION region{};
    if (!pointer || !VirtualQuery(reinterpret_cast<void*>(pointer), &region, sizeof(region))) {
        return false;
    }
    const auto protection = region.Protect & 0xff;
    return region.State == MEM_COMMIT && !(region.Protect & (PAGE_NOACCESS | PAGE_GUARD))
        && (protection == PAGE_EXECUTE || protection == PAGE_EXECUTE_READ
            || protection == PAGE_EXECUTE_READWRITE || protection == PAGE_EXECUTE_WRITECOPY);
}

static int sz_jni_known_interior(std::uintptr_t pointer, int slot) {
    __try {
        const auto* bytes = reinterpret_cast<const unsigned char*>(pointer);
        if (slot == 23 && std::memcmp(bytes - 1, "\x48\x89\xf1", 3) == 0) {
            return 1;
        }
        if (slot == 208 && std::memcmp(bytes - 5, "\x66\x44\x0f\x7f\x5c\x24\x60", 7) == 0) {
            return 1;
        }
        return 0;
    } __except (EXCEPTION_EXECUTE_HANDLER) {
        return -1;
    }
}

static bool sz_jni_step(std::ostream& log, const char* name, SzJniOperation operation,
                        SzJniCall& call, bool& unsafe) {
    log << "CALL " << name << std::endl;
    const auto fault = sz_jni_guard(operation, &call);
    if (fault) {
        log << "FAIL " << name << " SEH=0x" << std::hex << fault << std::dec << std::endl;
        unsafe = true;
        return false;
    }
    if (operation != SZ_JNI_CHECK) {
        const auto check_fault = sz_jni_guard(SZ_JNI_CHECK, &call);
        if (check_fault || call.result) {
            log << "FAIL " << name << " ExceptionCheck SEH=0x" << std::hex
                << check_fault << std::dec << " pending=" << call.result << std::endl;
            unsafe = true;
            return false;
        }
    } else if (call.result) {
        log << "FAIL " << name << " pending=" << call.result << std::endl;
        unsafe = true;
        return false;
    }
    log << "OK " << name << std::endl;
    return true;
}

static bool sz_jni_arrays(std::ostream& log, JNIEnv* env, bool& unsafe) {
    SzJniCall call{env};
    if (!sz_jni_step(log, "ExceptionCheck(initial)", SZ_JNI_CHECK, call, unsafe)) {
        return false;
    }
    if (!sz_jni_step(log, "NewByteArray(8)", SZ_JNI_NEW, call, unsafe)) {
        return false;
    }
    if (!call.array) {
        log << "FAIL NewByteArray returned null without pending exception" << std::endl;
        return false;
    }
    bool success = false;
    log << "CALL GetArrayLength" << std::endl;
    const auto length_fault = sz_jni_guard(SZ_JNI_LENGTH, &call);
    const auto length = call.result;
    if (length_fault) {
        log << "FAIL GetArrayLength SEH=0x" << std::hex << length_fault << std::dec << std::endl;
        unsafe = true;
        return false;
    }
    if (!sz_jni_step(log, "ExceptionCheck(after length)", SZ_JNI_CHECK, call, unsafe)) {
        return false;
    }
    if (length == 8) {
        std::array<jbyte, 4> input{0, 127, -128, -1};
        std::array<jbyte, 8> output{};
        call.bytes = input.data();
        if (!sz_jni_step(log, "SetByteArrayRegion(2,4)", SZ_JNI_SET, call, unsafe)) {
            return false;
        }
        call.bytes = output.data();
        if (!sz_jni_step(log, "GetByteArrayRegion(0,8)", SZ_JNI_GET, call, unsafe)) {
            return false;
        }
        success = output == std::array<jbyte, 8>{0, 0, 0, 127, -128, -1, 0, 0};
        log << (success ? "OK" : "FAIL") << " byte content and zero-filled neighbours" << std::endl;
    } else {
        log << "FAIL GetArrayLength expected=8 actual=" << length << std::endl;
    }
    return sz_jni_step(log, "DeleteLocalRef", SZ_JNI_DELETE, call, unsafe) && success;
}

#ifndef SZ_JNI_SELFCHECK
static HMODULE sz_jni_module{};
static DWORD WINAPI sz_jni_worker(void*) {
    wchar_t path[32768]{};
    const auto path_length = GetModuleFileNameW(sz_jni_module, path, static_cast<DWORD>(std::size(path)));
    if (!path_length || path_length >= std::size(path)) {
        OutputDebugStringW(L"runtime JNI probe FAIL: GetModuleFileNameW failed or truncated\n");
        return 1;
    }
    const std::filesystem::path dll_path(path);
    std::ofstream log(std::filesystem::path(path).replace_extension(".log"));
    if (!log) {
        OutputDebugStringW(L"runtime JNI probe FAIL: cannot create log; no VM calls attempted\n");
        return 1;
    }
    log << "runtime JNI probe PID=" << GetCurrentProcessId() << " thread="
        << GetCurrentThreadId() << std::endl;
    bool attached = false;
    bool unsafe = false;
    sz_jvm_JavaVm vm{};
    try {
        vm = sz_jvm_find_java_vm();
        const auto thread = sz_jvm_attach_current_thread(vm, "sz_runtime_jni_probe");
        attached = true;
        auto* env = reinterpret_cast<JNIEnv*>(thread + vm.env_offset);
        log << "attached Thread*=0x" << std::hex << thread << " env=0x"
            << reinterpret_cast<std::uintptr_t>(env) << std::dec << std::endl;
        const auto* table = reinterpret_cast<const std::uintptr_t*>(env->functions);
        bool invalid_target = false;
        for (const auto slot : {23, 171, 176, 200, 208, 228}) {
            log << "slot=" << slot << " address=0x" << std::hex << table[slot]
                << std::dec << " executable=" << sz_jni_executable(table[slot]) << std::endl;
            if (!sz_jni_executable(table[slot])) {
                throw std::runtime_error("JNI slot is not executable; no array calls attempted");
            }
            const auto interior = sz_jni_known_interior(table[slot], slot);
            if (interior != 0) {
                log << "FAIL slot=" << slot << (interior == 1 ? " known instruction interior" : " unreadable code")
                    << std::endl;
                invalid_target = true;
            }
        }
        if (invalid_target) {
            throw std::runtime_error("JNI slot preflight failed; no array calls attempted");
        }
        if (std::filesystem::is_regular_file(dll_path.parent_path() / "execute-jni.txt")) {
            const auto success = sz_jni_arrays(log, env, unsafe);
            log << (success ? "PASS" : "FAIL") << " array primitive gate" << std::endl;
        } else {
            log << "NOT_RUN JNI operations: read-only function-boundary inspection required; "
                << "execute-jni.txt absent" << std::endl;
        }
    } catch (const std::exception& error) {
        log << "FAIL " << error.what() << std::endl;
    }
    if (attached && !unsafe) {
        try {
            sz_jvm_detach_current_thread(vm);
            log << "OK detached" << std::endl;
        } catch (const std::exception& error) {
            log << "FAIL detach: " << error.what() << std::endl;
        }
    } else if (attached) {
        log << "SKIP cleanup/detach after fault or pending exception; attached thread abandoned" << std::endl;
    }
    log << "DONE" << std::endl;
    return 0;
}

BOOL WINAPI DllMain(HINSTANCE module, DWORD reason, LPVOID) {
    if (reason == DLL_PROCESS_ATTACH) {
        sz_jni_module = module;
        DisableThreadLibraryCalls(module);
        const auto worker = CreateThread(nullptr, 0, sz_jni_worker, nullptr, 0, nullptr);
        if (!worker) {
            return FALSE;
        }
        CloseHandle(worker);
    }
    return TRUE;
}
#else
static int sz_jni_fake_calls{};
static bool sz_jni_fake_has_exception{};
static std::array<jbyte, 8> sz_jni_fake_bytes{};
static jboolean JNICALL sz_jni_fake_pending(JNIEnv*) {
    ++sz_jni_fake_calls;
    return sz_jni_fake_has_exception ? JNI_TRUE : JNI_FALSE;
}
static jbyteArray JNICALL sz_jni_fake_new(JNIEnv*, jsize size) {
    ++sz_jni_fake_calls;
    sz_jni_fake_bytes.fill(0);
    return size == 8 ? reinterpret_cast<jbyteArray>(sz_jni_fake_bytes.data()) : nullptr;
}
static jsize JNICALL sz_jni_fake_length(JNIEnv*, jarray) {
    ++sz_jni_fake_calls;
    return 8;
}
static void JNICALL sz_jni_fake_set(JNIEnv*, jbyteArray, jsize start, jsize length, const jbyte* bytes) {
    ++sz_jni_fake_calls;
    std::memcpy(sz_jni_fake_bytes.data() + start, bytes, static_cast<std::size_t>(length));
}
static void JNICALL sz_jni_fake_get(JNIEnv*, jbyteArray, jsize start, jsize length, jbyte* bytes) {
    ++sz_jni_fake_calls;
    std::memcpy(bytes, sz_jni_fake_bytes.data() + start, static_cast<std::size_t>(length));
}
static void JNICALL sz_jni_fake_delete(JNIEnv*, jobject) {
    ++sz_jni_fake_calls;
}
int main() {
    JNINativeInterface_ table{};
    table.ExceptionCheck = sz_jni_fake_pending;
    table.NewByteArray = sz_jni_fake_new;
    table.GetArrayLength = sz_jni_fake_length;
    table.SetByteArrayRegion = sz_jni_fake_set;
    table.GetByteArrayRegion = sz_jni_fake_get;
    table.DeleteLocalRef = sz_jni_fake_delete;
    JNIEnv env{&table};
    bool unsafe = false;
    if (!sz_jni_arrays(std::cout, &env, unsafe) || unsafe || sz_jni_fake_calls != 11) {
        return 3;
    }
    sz_jni_fake_calls = 0;
    sz_jni_fake_has_exception = true;
    if (sz_jni_arrays(std::cout, &env, unsafe) || !unsafe || sz_jni_fake_calls != 1) {
        return 1;
    }
    SzJniCall bad{};
    if (!sz_jni_guard(SZ_JNI_CHECK, &bad) || sz_jni_executable(1)) {
        return 2;
    }
    const unsigned char instruction[] = {0x48, 0x89, 0xf1};
    if (sz_jni_known_interior(reinterpret_cast<std::uintptr_t>(instruction + 1), 23) != 1
        || sz_jni_known_interior(1, 23) != -1) {
        return 4;
    }
    std::cout << "PASS pending exception stops further calls; SEH catches invalid env" << std::endl;
    return 0;
}
#endif
