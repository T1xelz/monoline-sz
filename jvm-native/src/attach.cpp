// JavaVM discovery and the in-process JNI probe. See sz/jvm_attach.hpp.

#include "sz/jvm_attach.hpp"
#include "emulator.hpp"
#include "memory.hpp"

#include <Windows.h>

#include <algorithm>
#include <chrono>
#include <cstring>
#include <iomanip>
#include <optional>
#include <sstream>
#include <stdexcept>
#include <string>
#include <thread>
#include <utility>
#include <vector>

namespace {

// JNI constants and slots (JDK 9 jni.h).
constexpr std::int32_t jni_ok = 0;
constexpr std::int32_t jni_edetached = -2;
constexpr std::int32_t jni_eversion = -3;
constexpr std::int32_t jni_version_9 = 0x00090000;

// JNIInvokeInterface_ word indexes.
constexpr std::size_t vm_attach = 4;
constexpr std::size_t vm_detach = 5;
constexpr std::size_t vm_get_env = 6;
constexpr std::size_t vm_words = 8;

// JNINativeInterface_ word indexes.
constexpr std::size_t env_get_version = 4;
constexpr std::size_t env_find_class = 6;
constexpr std::size_t env_exception_occurred = 15;
constexpr std::size_t env_exception_clear = 17;
constexpr std::size_t env_delete_local_ref = 23;
constexpr std::size_t env_get_static_method_id = 113;
constexpr std::size_t env_call_static_long_method_a = 134;
constexpr std::size_t env_exception_check = 228;
constexpr std::size_t env_words = 234;

constexpr std::uint32_t tls_slots = 64;           // TEB::TlsSlots
constexpr std::uint32_t teb_tls_slots = 0x1480;   // x64 TEB offset of TlsSlots
constexpr std::uint32_t max_env_offset = 0x1000;  // JNIEnv lies early in JavaThread

struct JavaVMAttachArgs {
    std::int32_t version;
    const char* name;
    void* group;
};

struct Image {
    std::uintptr_t base{};
    std::uintptr_t end{};
    std::vector<std::pair<std::uintptr_t, std::uintptr_t>> executable;
    std::pair<std::uintptr_t, std::uintptr_t> rdata{};
    std::pair<std::uintptr_t, std::uintptr_t> data{};

    bool code(std::uintptr_t v) const {
        return std::any_of(executable.begin(), executable.end(),
                           [v](const auto& r) { return v >= r.first && v < r.second; });
    }
};

Image jvm_image() {
    Image image;
    image.base = reinterpret_cast<std::uintptr_t>(GetModuleHandleW(L"jvm.dll"));
    if (!image.base) throw std::runtime_error("jvm.dll is not loaded in this process");
    const auto* dos = reinterpret_cast<const IMAGE_DOS_HEADER*>(image.base);
    const auto* nt = reinterpret_cast<const IMAGE_NT_HEADERS64*>(image.base + dos->e_lfanew);
    image.end = image.base + nt->OptionalHeader.SizeOfImage;
    const auto* section = IMAGE_FIRST_SECTION(nt);
    for (unsigned i = 0; i < nt->FileHeader.NumberOfSections; ++i, ++section) {
        const auto lo = image.base + section->VirtualAddress;
        const auto range = std::pair{lo, lo + section->Misc.VirtualSize};
        if (section->Characteristics & IMAGE_SCN_MEM_EXECUTE) image.executable.push_back(range);
        if (std::memcmp(section->Name, ".rdata", 6) == 0) image.rdata = range;
        if (std::memcmp(section->Name, ".data\0", 6) == 0) image.data = range;
    }
    if (!image.rdata.first || !image.data.first) throw std::runtime_error("jvm.dll sections not found");
    return image;
}

template <typename T>
T load(std::uintptr_t address) {
    T value{};
    std::memcpy(&value, reinterpret_cast<const void*>(address), sizeof(T));
    return value;
}

std::vector<std::uint8_t> scratch_with(std::uint64_t first_word) {
    std::vector<std::uint8_t> data(8);
    std::memcpy(data.data(), &first_word, 8);
    return data;
}

// GetEnv(vm, &env, version) emulated on `teb`. The JavaVM object is the first
// scratch word (pointing at `table`), env is written at scratch + 0x100.
std::optional<std::pair<std::int32_t, std::uintptr_t>> emulated_get_env(
    std::uintptr_t table, std::uintptr_t teb, std::int32_t version) {
    std::vector<std::uint8_t> out;
    const auto get_env = load<std::uintptr_t>(table + 8 * vm_get_env);
    const auto rax = sz_jvm_emulate_call_in(
        get_env, {sz_jvm_emulator_scratch, sz_jvm_emulator_scratch + 0x100,
                  static_cast<std::uint64_t>(static_cast<std::uint32_t>(version)), 0},
        teb, scratch_with(table), &out);
    if (!rax) return std::nullopt;
    std::uintptr_t env{};
    std::memcpy(&env, out.data() + 0x100, 8);
    return std::pair{static_cast<std::int32_t>(*rax & 0xffffffffU), env};
}


// JNIEnv: first word points at a table of 234 words whose function slots
// (4..233) all point into executable sections of jvm.dll.
bool looks_like_jni_table(const Image& image, sz_jvm_MemoryMap& memory, std::uintptr_t env) {
    const auto functions = memory.load<std::uintptr_t>(env);
    if (!functions || !memory.readable(*functions, 8 * env_words)) return false;
    for (std::size_t i = env_get_version; i < env_words; ++i) {
        if (!image.code(load<std::uintptr_t>(*functions + 8 * i))) return false;
    }
    return true;
}

// TLS slot holding Thread*: the index whose value, across most threads, is
// an object with a C++ vtable in jvm.dll .rdata.
std::optional<std::uint32_t> thread_tls_slot(const Image& image, sz_jvm_MemoryMap& memory,
                                             const std::vector<std::uintptr_t>& tebs) {
    std::vector<std::size_t> votes(tls_slots);
    for (const auto teb : tebs) {
        for (std::uint32_t slot = 0; slot < tls_slots; ++slot) {
            const auto value = memory.load<std::uintptr_t>(teb + teb_tls_slots + 8ULL * slot);
            if (!value || !*value || (*value & 7)) continue;
            const auto vtable = memory.load<std::uintptr_t>(*value);
            if (vtable && *vtable >= image.rdata.first && *vtable < image.rdata.second) ++votes[slot];
        }
    }
    const auto best = std::max_element(votes.begin(), votes.end());
    if (*best < 2) return std::nullopt;
    return static_cast<std::uint32_t>(best - votes.begin());
}

std::string hex(std::uint64_t value) {
    std::ostringstream out;
    out << "0x" << std::hex << value;
    return out.str();
}

// --- SEH-guarded native call (no C++ objects with destructors here) -------------
using sz_jvm_Fn4 = std::uint64_t (*)(std::uint64_t, std::uint64_t, std::uint64_t, std::uint64_t);

bool guarded_call(std::uintptr_t function, std::uint64_t a, std::uint64_t b, std::uint64_t c,
                  std::uint64_t d, std::uint64_t* result, std::uint32_t* code) {
    __try {
        *result = reinterpret_cast<sz_jvm_Fn4>(function)(a, b, c, d);
        return true;
    } __except (*code = GetExceptionCode(), EXCEPTION_EXECUTE_HANDLER) {
        return false;
    }
}

}  // namespace

sz_jvm_JavaVm sz_jvm_find_java_vm() {
    const auto image = jvm_image();
    sz_jvm_MemoryMap memory;
    const auto tebs = sz_jvm_java_thread_tebs();
    const auto slot = thread_tls_slot(image, memory, tebs);
    if (!slot) throw std::runtime_error("no TLS slot holds HotSpot Thread objects");

    // Threads with a Thread* in that slot, as (teb, thread).
    std::vector<std::pair<std::uintptr_t, std::uintptr_t>> threads;
    for (const auto teb : tebs) {
        const auto thread = memory.load<std::uintptr_t>(teb + teb_tls_slots + 8ULL * *slot);
        if (thread && *thread) threads.emplace_back(teb, *thread);
    }

    for (auto at = image.rdata.first; at + 8 * vm_words + 8 <= image.rdata.second; at += 8) {
        if (load<std::uintptr_t>(at) || load<std::uintptr_t>(at + 8) || load<std::uintptr_t>(at + 16)) {
            continue;
        }
        bool shape = true;
        for (std::size_t i = 3; i < vm_words && shape; ++i) shape = image.code(load<std::uintptr_t>(at + 8 * i));
        if (!shape || image.code(load<std::uintptr_t>(at + 8 * vm_words))) continue;

        // GetEnv must answer like HotSpot on a Java thread: JNI_OK with a
        // JNIEnv inside its Thread*, and JNI_EVERSION for a bogus version.
        std::size_t tried = 0;
        for (const auto& [teb, thread] : threads) {
            if (++tried > 16) break;
            const auto ok = emulated_get_env(at, teb, jni_version_9);
            if (!ok || ok->first != jni_ok || ok->second <= thread
                || ok->second - thread >= max_env_offset
                || !looks_like_jni_table(image, memory, ok->second)) {
                continue;
            }
            const auto bad = emulated_get_env(at, teb, 0x12345);
            if (!bad || bad->first != jni_eversion) continue;

            sz_jvm_JavaVm vm;
            vm.invoke_table = at;
            vm.tls_slot = *slot;
            vm.env_offset = static_cast<std::uint32_t>(ok->second - thread);
            for (auto d = image.data.first; d + 8 <= image.data.second; d += 8) {
                if (load<std::uintptr_t>(d) == at) { vm.main_vm = d; break; }
            }
            return vm;
        }
    }
    throw std::runtime_error("no JNIInvokeInterface in jvm.dll answers GetEnv like HotSpot");
}

bool sz_jvm_probe_jni(std::ostream& log) {
    const auto step = [&log](const std::string& text) { log << text << std::endl; };
    const auto image = jvm_image();
    step("probe: jvm.dll at " + hex(image.base));
    sz_jvm_JavaVm vm;
    try {
        vm = sz_jvm_find_java_vm();
    } catch (const std::exception& error) {
        step(std::string("find_java_vm failed: ") + error.what());
        return false;
    }
    step("invoke_table jvm+" + hex(vm.invoke_table - image.base) + " main_vm "
         + (vm.main_vm ? "jvm+" + hex(vm.main_vm - image.base) : std::string("none"))
         + " tls_slot " + std::to_string(vm.tls_slot) + " env_offset " + hex(vm.env_offset));

    bool success = false;
    std::thread worker([&] {
        // A JavaVM is a struct whose first word is the invoke table.
        static std::uintptr_t own_vm{};
        own_vm = vm.invoke_table;
        const auto vm_object = vm.main_vm ? vm.main_vm : reinterpret_cast<std::uintptr_t>(&own_vm);
        const auto table = load<std::uintptr_t>(vm_object);
        const auto vm_fn = [&](std::size_t index) { return load<std::uintptr_t>(table + 8 * index); };

        std::uint64_t result{};
        std::uint32_t code{};
        const auto call = [&](const std::string& name, std::uintptr_t function, std::uint64_t a,
                              std::uint64_t b = 0, std::uint64_t c = 0, std::uint64_t d = 0) {
            step("call " + name + " at jvm+" + hex(function - image.base));
            code = 0;
            if (!guarded_call(function, a, b, c, d, &result, &code)) {
                step("  " + name + " raised exception " + hex(code));
                return false;
            }
            step("  " + name + " returned " + hex(result));
            return true;
        };

        std::uintptr_t env{};
        if (!call("GetEnv (before attach, expect 0xfffffffe = -2)", vm_fn(vm_get_env), vm_object,
                  reinterpret_cast<std::uint64_t>(&env), jni_version_9)) return;

        JavaVMAttachArgs args{jni_version_9, "sz_jvm_probe", nullptr};
        if (!call("AttachCurrentThread (expect 0)", vm_fn(vm_attach), vm_object,
                  reinterpret_cast<std::uint64_t>(&env), reinterpret_cast<std::uint64_t>(&args))
            || static_cast<std::int32_t>(result) != jni_ok || !env) {
            step("attach failed, stop");
            return;
        }
        step("  env " + hex(env));

        std::uintptr_t env2{};
        call("GetEnv (after attach, expect 0)", vm_fn(vm_get_env), vm_object,
             reinterpret_cast<std::uint64_t>(&env2), jni_version_9);
        step("  env from GetEnv " + hex(env2) + (env2 == env ? " (same)" : " (DIFFERENT)"));

        const auto thread = reinterpret_cast<std::uintptr_t>(TlsGetValue(vm.tls_slot));
        step("  Thread* from TLS " + hex(thread) + ", env - thread = " + hex(env - thread)
             + (env - thread == vm.env_offset ? " (matches)" : " (MISMATCH)"));
        if (thread) {
            step("  u32 at Thread+0x250 (thread_state candidate, expect 4) = "
                 + std::to_string(load<std::uint32_t>(thread + 0x250)));
        }

        const auto functions = load<std::uintptr_t>(env);
        const auto jni = [&](std::size_t index) { return load<std::uintptr_t>(functions + 8 * index); };
        step("  JNI table " + hex(functions) + (functions >= image.base && functions < image.end
             ? " (jvm+" + hex(functions - image.base) + ")" : std::string(" (heap)")));

        // GetVersion (slot 4) is skipped: it points into the middle of code.
        const auto exception_check = [&]() {
            if (call("ExceptionCheck (expect 0)", jni(env_exception_check), env) && result) {
                call("ExceptionOccurred", jni(env_exception_occurred), env);
                call("ExceptionClear", jni(env_exception_clear), env);
            }
        };
        exception_check();
        static const char system_name[] = "java/lang/System";
        static const char method_name[] = "currentTimeMillis";
        static const char method_sig[] = "()J";
        if (call("FindClass java/lang/System", jni(env_find_class), env,
                 reinterpret_cast<std::uint64_t>(system_name)) && result) {
            const auto system = result;
            if (call("GetStaticMethodID currentTimeMillis()J", jni(env_get_static_method_id), env,
                     system, reinterpret_cast<std::uint64_t>(method_name),
                     reinterpret_cast<std::uint64_t>(method_sig)) && result) {
                const auto method = result;
                if (call("CallStaticLongMethodA", jni(env_call_static_long_method_a), env,
                         system, method, 0)) {
                    const auto now = std::chrono::duration_cast<std::chrono::milliseconds>(
                        std::chrono::system_clock::now().time_since_epoch()).count();
                    const auto java = static_cast<std::int64_t>(result);
                    step("  Java time " + std::to_string(java) + ", C++ time " + std::to_string(now));
                    success = java > 0 && std::llabs(java - now) < 60'000;
                }
            }
            exception_check();
            call("DeleteLocalRef", jni(env_delete_local_ref), env, system);
        } else {
            exception_check();
        }
        call("DetachCurrentThread (expect 0)", vm_fn(vm_detach), vm_object);
    });
    worker.join();
    step(success ? "probe: Java call works" : "probe: Java call did not work");
    return success;
}
