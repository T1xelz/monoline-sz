// Java method calls through the generated HotSpot call_stub. See
// sz/jvm_attach.hpp and README.md, «Вызов Java».
//
// call_stub itself only saves registers, sets r15=thread and r12=oop-base,
// copies the parameter words onto the stack, loads rbx=Method*, calls
// entry_point, and stores the result by BasicType. It does NOT transition the
// thread state or build the sz_jvm_JavaCallWrapper, so this file does that by hand,
// matching JavaCalls::call_helper and the native wrappers' return path.

#include <Windows.h>

#include <cstdint>
#include <cstring>
#include <exception>
#include <functional>
#include <ostream>
#include <sstream>
#include <stdexcept>
#include <string>
#include <vector>

#include "sz/jvm_attach.hpp"
#include "sz/jvm_bridge.hpp"
#include <intrin.h>

// JavaThread field offsets of this jvm.dll, read from its stub code.
constexpr std::uint32_t thread_pending_exception = 0x08;
constexpr std::uint32_t thread_last_java_sp = 0x1b8;
constexpr std::uint32_t thread_last_java_pc = 0x1c0;
constexpr std::uint32_t thread_last_java_fp = 0x1c8;
constexpr std::uint32_t thread_state = 0x250;

// HotSpot JavaThreadState.
constexpr std::uint32_t state_in_native = 4;
constexpr std::uint32_t state_in_native_trans = 5;
constexpr std::uint32_t state_in_java = 8;

// The native wrappers' native->Java transition, as generated for this jvm.dll:
//   mov dword [r15+0x250], 5
//   ... serialize page write ...
//   movabs r10, &SafepointSynchronize::_state ; cmp dword [r10], 0 ; jne slow
//   cmp dword [r15+suspend], 0 ; je done
//   ... movabs r10, check_special_condition_for_native_trans ; call r10
constexpr std::uint8_t native_trans_store[] = {0x41, 0xC7, 0x87, 0x50, 0x02, 0x00,
                                               0x00, 0x05, 0x00, 0x00, 0x00};
constexpr std::size_t native_trans_window = 0x70;

// JDK 9 sz_jvm_JavaCallWrapper, which call_stub keeps at [rbp+0x10] of the entry
// frame. GC stack walks read it: the anchor tells whether the entry frame is
// the first frame (sp == 0), and oops_do visits _receiver and _handles.
struct sz_jvm_JavaCallWrapper {
    std::uintptr_t thread;
    const void* handles;      // JNIHandleBlock*
    std::uintptr_t method;    // Method*
    std::uintptr_t receiver;  // oop
    std::uintptr_t anchor_sp, anchor_pc, anchor_fp;
    void* result;  // JavaValue*
};

// An empty JNIHandleBlock (32 oops, _top, _next, _last, _pop_frame_link, ...):
// all zero, so oops_do visits nothing and stops.
alignas(16) const std::uint8_t empty_handle_block[0x200]{};

// Homing of the four register args at the top of call_stub:
//   mov [rbp+0x28],r9 ; mov [rbp+0x20],r8d ; mov [rbp+0x18],rdx ; mov [rbp+0x10],rcx
// 16 bytes, unique in the code cache. The entry is 0xb bytes before it.
constexpr std::uint8_t call_stub_fingerprint[] = {0x4C, 0x89, 0x4D, 0x28, 0x44, 0x89, 0x45, 0x20,
                                                  0x48, 0x89, 0x55, 0x18, 0x48, 0x89, 0x4D, 0x10};
constexpr std::size_t call_stub_fingerprint_back = 0x0b;

static bool in_a_module(std::uintptr_t address) {
    HMODULE owner{};
    return GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS
                                      | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                              reinterpret_cast<LPCWSTR>(address), &owner)
           && owner;
}

template <typename T>
static T thread_load(std::uintptr_t thread, std::uint32_t offset) {
    T value{};
    std::memcpy(&value, reinterpret_cast<const void*>(thread + offset), sizeof(T));
    return value;
}

template <typename T>
static void thread_store(std::uintptr_t thread, std::uint32_t offset, T value) {
    std::memcpy(reinterpret_cast<void*>(thread + offset), &value, sizeof(T));
}

// call_stub(call_wrapper, result, result_type, method, entry_point,
//           parameters, parameter_words, thread)
using sz_jvm_CallStubFn = void (*)(void*, void*, std::int32_t, void*, void*, void*, std::int32_t,
                                   void*);
using sz_jvm_ThreadFn = void (*)(std::uintptr_t);

template <typename T>
static T read_at(const std::uint8_t* bytes) {
    T value{};
    std::memcpy(&value, bytes, sizeof(T));
    return value;
}

// Decodes the code after one native-trans store; false if its shape differs.
static bool decode_native_trans(const std::uint8_t* at, const std::uint8_t* end,
                                sz_jvm_CallStub& out) {
    const auto* window_end = (end - at > static_cast<std::ptrdiff_t>(native_trans_window))
                                     ? at + native_trans_window
                                     : end;
    std::uintptr_t state{}, special{};
    std::uint32_t suspend{};
    for (const auto* p = at; p + 17 <= window_end; ++p) {
        // movabs r10, imm64 ; cmp dword [r10], 0
        if (!state && p[0] == 0x49 && p[1] == 0xBA && p[10] == 0x41 && p[11] == 0x81
            && p[12] == 0x3A && read_at<std::uint32_t>(p + 13) == 0) {
            state = read_at<std::uintptr_t>(p + 2);
        }
        // cmp dword [r15+disp8], 0
        if (state && !suspend && p[0] == 0x41 && p[1] == 0x81 && p[2] == 0x7F
            && read_at<std::uint32_t>(p + 4) == 0) {
            suspend = p[3];
        }
        // movabs r10, imm64 ; call r10
        if (suspend && p[0] == 0x49 && p[1] == 0xBA && p[10] == 0x41 && p[11] == 0xFF
            && p[12] == 0xD2) {
            special = read_at<std::uintptr_t>(p + 2);
            break;
        }
    }
    if (!state || !suspend || !special) {
        return false;
    }
    out.safepoint_state = state;
    out.suspend_flags = suspend;
    out.check_special = special;
    return true;
}

sz_jvm_CallStub sz_jvm_find_call_stub() {
    sz_jvm_CallStub found;
    std::size_t sites = 0;
    SYSTEM_INFO info{};
    GetSystemInfo(&info);
    const auto max_address = reinterpret_cast<std::uintptr_t>(info.lpMaximumApplicationAddress);
    std::uintptr_t address = reinterpret_cast<std::uintptr_t>(info.lpMinimumApplicationAddress);
    MEMORY_BASIC_INFORMATION region{};
    while (address < max_address
           && VirtualQuery(reinterpret_cast<LPCVOID>(address), &region, sizeof(region))) {
        const auto base = reinterpret_cast<std::uintptr_t>(region.BaseAddress);
        const auto next = base + region.RegionSize;
        const auto protection = region.Protect & 0xff;
        const bool executable = region.State == MEM_COMMIT
                                && !(region.Protect & (PAGE_GUARD | PAGE_NOACCESS))
                                && (protection == PAGE_EXECUTE || protection == PAGE_EXECUTE_READ
                                    || protection == PAGE_EXECUTE_READWRITE
                                    || protection == PAGE_EXECUTE_WRITECOPY);
        if (executable && !in_a_module(base)
            && region.RegionSize >= sizeof(call_stub_fingerprint)) {
            const auto* bytes = reinterpret_cast<const std::uint8_t*>(base);
            const auto* end = bytes + region.RegionSize;
            const auto limit = region.RegionSize - sizeof(call_stub_fingerprint);
            for (std::size_t i = 0; i <= limit; ++i) {
                if (!found.entry
                    && std::memcmp(bytes + i, call_stub_fingerprint, sizeof(call_stub_fingerprint))
                               == 0) {
                    found.entry = base + i - call_stub_fingerprint_back;
                }
                if (std::memcmp(bytes + i, native_trans_store, sizeof(native_trans_store)) == 0) {
                    sz_jvm_CallStub site;
                    if (!decode_native_trans(bytes + i + sizeof(native_trans_store), end, site)) {
                        throw std::runtime_error("native-trans site with unexpected shape");
                    }
                    if (sites++
                        && (site.safepoint_state != found.safepoint_state
                            || site.check_special != found.check_special
                            || site.suspend_flags != found.suspend_flags)) {
                        throw std::runtime_error("native-trans sites disagree");
                    }
                    found.safepoint_state = site.safepoint_state;
                    found.check_special = site.check_special;
                    found.suspend_flags = site.suspend_flags;
                }
            }
        }
        if (next <= address) {
            break;
        }
        address = next;
    }
    if (!found.entry) {
        throw std::runtime_error("call_stub not found in the code cache");
    }
    if (!sites) {
        throw std::runtime_error("native-trans safepoint check not found in the code cache");
    }
    return found;
}

bool sz_jvm_call_raw(const sz_jvm_CallStub& stub, std::uintptr_t thread, std::int32_t result_type,
                     std::uintptr_t method, std::uintptr_t entry_point, const std::uintptr_t* args,
                     std::int32_t arg_words, std::uint64_t* result, std::ostream* log,
                     const std::function<void(std::uint64_t, std::uintptr_t)>& in_java) {
    const auto note = [log](const std::string& text) {
        if (log) {
            *log << text << std::endl;
        }
    };
    if (!stub.entry || !stub.safepoint_state || !stub.check_special || !thread || !method
        || !entry_point) {
        throw std::invalid_argument("sz_jvm_call_raw: null argument");
    }

    std::uint64_t result_slot{};
    std::vector<std::uintptr_t> parameters(args, args + (arg_words > 0 ? arg_words : 0));

    // Like sz_jvm_JavaCallWrapper: keep the thread's anchor in the wrapper and clear it
    // on the thread for the duration of the call (sp first: no last Java frame).
    sz_jvm_JavaCallWrapper wrapper{thread,
                                   empty_handle_block,
                                   method,
                                   0,
                                   thread_load<std::uintptr_t>(thread, thread_last_java_sp),
                                   thread_load<std::uintptr_t>(thread, thread_last_java_pc),
                                   thread_load<std::uintptr_t>(thread, thread_last_java_fp),
                                   &result_slot};
    thread_store<std::uintptr_t>(thread, thread_last_java_sp, 0);
    thread_store<std::uintptr_t>(thread, thread_last_java_pc, 0);
    thread_store<std::uintptr_t>(thread, thread_last_java_fp, 0);

    // native -> Java, as the native wrappers do it: in_native_trans, fence, and
    // let the VM block us while a safepoint or suspend is in progress.
    note("  call_raw: state " + std::to_string(thread_load<std::uint32_t>(thread, thread_state))
         + " -> in_Java");
    thread_store<std::uint32_t>(thread, thread_state, state_in_native_trans);
    _mm_mfence();
    if (*reinterpret_cast<const volatile std::uint32_t*>(stub.safepoint_state) != 0
        || thread_load<std::uint32_t>(thread, stub.suspend_flags) != 0) {
        reinterpret_cast<sz_jvm_ThreadFn>(stub.check_special)(thread);
    }
    thread_store<std::uint32_t>(thread, thread_state, state_in_java);

    reinterpret_cast<sz_jvm_CallStubFn>(stub.entry)(
            &wrapper, &result_slot, result_type, reinterpret_cast<void*>(method),
            reinterpret_cast<void*>(entry_point), parameters.empty() ? nullptr : parameters.data(),
            arg_words, reinterpret_cast<void*>(thread));

    // Still in Java, so no GC can touch the pending exception or the result
    // object meanwhile.
    const auto pending = thread_load<std::uintptr_t>(thread, thread_pending_exception);
    std::exception_ptr failure;
    if (in_java) {
        try {
            in_java(result_slot, pending);
        } catch (...) {
            failure = std::current_exception();  // rethrown once back in native
        }
    }
    const bool threw = pending != 0;
    if (threw) {
        thread_store<std::uintptr_t>(thread, thread_pending_exception, 0);
    }

    // Java -> native needs no safepoint check (native is safe). Restore the
    // anchor, sp last, like set_last_Java_frame.
    thread_store<std::uintptr_t>(thread, thread_last_java_fp, wrapper.anchor_fp);
    thread_store<std::uintptr_t>(thread, thread_last_java_pc, wrapper.anchor_pc);
    thread_store<std::uintptr_t>(thread, thread_last_java_sp, wrapper.anchor_sp);
    thread_store<std::uint32_t>(thread, thread_state, state_in_native);
    _mm_mfence();
    note(threw ? "  call_raw: returned to native, pending exception cleared"
               : "  call_raw: returned to native");

    if (failure) {
        std::rethrow_exception(failure);
    }
    if (result) {
        *result = result_slot;
    }
    return !threw;
}
