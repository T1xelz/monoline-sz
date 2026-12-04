// JavaVM discovery and the in-process JNI probe. See sz/jvm_attach.hpp.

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

#include "emulator.hpp"
#include "memory.hpp"
#include "sz/jvm_attach.hpp"

// JNI constants and slots (JDK 9 jni.h).
constexpr std::int32_t jni_ok = 0;
constexpr std::int32_t jni_eversion = -3;
constexpr std::int32_t jni_version_9 = 0x00090000;

// JNIInvokeInterface_ word indexes.
constexpr std::size_t vm_get_env = 6;
constexpr std::size_t vm_words = 8;

// JNINativeInterface_ word indexes.
constexpr std::size_t env_get_version = 4;
constexpr std::size_t env_words = 234;

constexpr std::uint32_t tls_slots = 64;           // TEB::TlsSlots
constexpr std::uint32_t teb_tls_slots = 0x1480;   // x64 TEB offset of TlsSlots
constexpr std::uint32_t max_env_offset = 0x1000;  // JNIEnv lies early in JavaThread

struct sz_jvm_JvmImage {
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

static sz_jvm_JvmImage jvm_image() {
    sz_jvm_JvmImage image;
    image.base = reinterpret_cast<std::uintptr_t>(GetModuleHandleW(L"jvm.dll"));
    if (!image.base) {
        throw std::runtime_error("jvm.dll is not loaded in this process");
    }
    const auto* dos = reinterpret_cast<const IMAGE_DOS_HEADER*>(image.base);
    const auto* nt = reinterpret_cast<const IMAGE_NT_HEADERS64*>(image.base + dos->e_lfanew);
    image.end = image.base + nt->OptionalHeader.SizeOfImage;
    const auto* section = IMAGE_FIRST_SECTION(nt);
    for (unsigned i = 0; i < nt->FileHeader.NumberOfSections; ++i, ++section) {
        const auto lo = image.base + section->VirtualAddress;
        const auto range = std::pair{lo, lo + section->Misc.VirtualSize};
        if (section->Characteristics & IMAGE_SCN_MEM_EXECUTE) {
            image.executable.push_back(range);
        }
        if (std::memcmp(section->Name, ".rdata", 6) == 0) {
            image.rdata = range;
        }
        if (std::memcmp(section->Name, ".data\0", 6) == 0) {
            image.data = range;
        }
    }
    if (!image.rdata.first || !image.data.first) {
        throw std::runtime_error("jvm.dll sections not found");
    }
    return image;
}

template <typename T>
static T load(std::uintptr_t address) {
    T value{};
    std::memcpy(&value, reinterpret_cast<const void*>(address), sizeof(T));
    return value;
}

static std::vector<std::uint8_t> scratch_with(std::uint64_t first_word) {
    std::vector<std::uint8_t> data(8);
    std::memcpy(data.data(), &first_word, 8);
    return data;
}

// GetEnv(vm, &env, version) emulated on `teb`. The JavaVM object is the first
// scratch word (pointing at `table`), env is written at scratch + 0x100.
static std::optional<std::pair<std::int32_t, std::uintptr_t>>
emulated_get_env(std::uintptr_t table, std::uintptr_t teb, std::int32_t version) {
    std::vector<std::uint8_t> out;
    const auto get_env = load<std::uintptr_t>(table + 8 * vm_get_env);
    const auto rax = sz_jvm_emulate_call_in(
            get_env,
            {sz_jvm_emulator_scratch, sz_jvm_emulator_scratch + 0x100,
             static_cast<std::uint64_t>(static_cast<std::uint32_t>(version)), 0},
            teb, scratch_with(table), &out);
    if (!rax) {
        return std::nullopt;
    }
    std::uintptr_t env{};
    std::memcpy(&env, out.data() + 0x100, 8);
    return std::pair{static_cast<std::int32_t>(*rax & 0xffffffffU), env};
}

// JNIEnv: first word points at a table of 234 words whose function slots
// (4..233) all point into executable sections of jvm.dll.
static bool looks_like_jni_table(const sz_jvm_JvmImage& image, sz_jvm_MemoryMap& memory,
                                 std::uintptr_t env) {
    const auto functions = memory.load<std::uintptr_t>(env);
    if (!functions || !memory.readable(*functions, 8 * env_words)) {
        return false;
    }
    for (std::size_t i = env_get_version; i < env_words; ++i) {
        if (!image.code(load<std::uintptr_t>(*functions + 8 * i))) {
            return false;
        }
    }
    return true;
}

// TLS slot holding Thread*: the index whose value, across most threads, is
// an object with a C++ vtable in jvm.dll .rdata.
static std::optional<std::uint32_t> thread_tls_slot(const sz_jvm_JvmImage& image,
                                                    sz_jvm_MemoryMap& memory,
                                                    const std::vector<std::uintptr_t>& tebs) {
    std::vector<std::size_t> votes(tls_slots);
    for (const auto teb : tebs) {
        for (std::uint32_t slot = 0; slot < tls_slots; ++slot) {
            const auto value = memory.load<std::uintptr_t>(teb + teb_tls_slots + 8ULL * slot);
            if (!value || !*value || (*value & 7)) {
                continue;
            }
            const auto vtable = memory.load<std::uintptr_t>(*value);
            if (vtable && *vtable >= image.rdata.first && *vtable < image.rdata.second) {
                ++votes[slot];
            }
        }
    }
    const auto best = std::max_element(votes.begin(), votes.end());
    if (*best < 2) {
        return std::nullopt;
    }
    return static_cast<std::uint32_t>(best - votes.begin());
}

sz_jvm_JavaVm sz_jvm_find_java_vm() {
    const auto image = jvm_image();
    sz_jvm_MemoryMap memory;
    const auto tebs = sz_jvm_java_thread_tebs();
    const auto slot = thread_tls_slot(image, memory, tebs);
    if (!slot) {
        throw std::runtime_error("no TLS slot holds HotSpot Thread objects");
    }

    // Threads with a Thread* in that slot, as (teb, thread).
    std::vector<std::pair<std::uintptr_t, std::uintptr_t>> threads;
    for (const auto teb : tebs) {
        const auto thread = memory.load<std::uintptr_t>(teb + teb_tls_slots + 8ULL * *slot);
        if (thread && *thread) {
            threads.emplace_back(teb, *thread);
        }
    }

    for (auto at = image.rdata.first; at + 8 * vm_words + 8 <= image.rdata.second; at += 8) {
        if (load<std::uintptr_t>(at) || load<std::uintptr_t>(at + 8)
            || load<std::uintptr_t>(at + 16)) {
            continue;
        }
        bool shape = true;
        for (std::size_t i = 3; i < vm_words && shape; ++i) {
            shape = image.code(load<std::uintptr_t>(at + 8 * i));
        }
        if (!shape || image.code(load<std::uintptr_t>(at + 8 * vm_words))) {
            continue;
        }

        // GetEnv must answer like HotSpot on a Java thread: JNI_OK with a
        // JNIEnv inside its Thread*, and JNI_EVERSION for a bogus version.
        std::size_t tried = 0;
        for (const auto& [teb, thread] : threads) {
            if (++tried > 16) {
                break;
            }
            const auto ok = emulated_get_env(at, teb, jni_version_9);
            if (!ok || ok->first != jni_ok || ok->second <= thread
                || ok->second - thread >= max_env_offset
                || !looks_like_jni_table(image, memory, ok->second)) {
                continue;
            }
            const auto bad = emulated_get_env(at, teb, 0x12345);
            if (!bad || bad->first != jni_eversion) {
                continue;
            }

            sz_jvm_JavaVm vm;
            vm.invoke_table = at;
            vm.tls_slot = *slot;
            vm.env_offset = static_cast<std::uint32_t>(ok->second - thread);
            for (auto d = image.data.first; d + 8 <= image.data.second; d += 8) {
                if (load<std::uintptr_t>(d) == at) {
                    vm.main_vm = d;
                    break;
                }
            }
            return vm;
        }
    }
    throw std::runtime_error("no JNIInvokeInterface in jvm.dll answers GetEnv like HotSpot");
}
