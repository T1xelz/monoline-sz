#include "emulator.hpp"

#include <Windows.h>

#include <algorithm>
#include <array>
#include <atomic>
#include <cstring>
#include <stdexcept>
#include <string>
#include <utility>
#include <vector>

#include <TlHelp32.h>
#include <unicorn/unicorn.h>
#include <unicorn/x86.h>

constexpr std::uint64_t sz_jvm_emulator_arena = 0x100000000000ULL;
constexpr std::uint64_t sz_jvm_emulator_stack = sz_jvm_emulator_arena + 0x8008;
constexpr std::uint64_t sz_jvm_emulator_return = sz_jvm_emulator_arena + 0xf000;
constexpr std::uint64_t sz_jvm_emulator_page_size = 0x1000;

using sz_jvm_NtQueryInformationThread = LONG(NTAPI*)(HANDLE, ULONG, PVOID, ULONG, PULONG);

struct sz_jvm_PageContext {
    uc_engine* engine;
};

bool sz_jvm_emulator_readable_page(std::uintptr_t address) {
    MEMORY_BASIC_INFORMATION info{};
    if (!VirtualQuery(reinterpret_cast<const void*>(address), &info, sizeof(info))
        || info.State != MEM_COMMIT || (info.Protect & (PAGE_GUARD | PAGE_NOACCESS))) {
        return false;
    }
    const auto protection = info.Protect & 0xff;
    return protection == PAGE_READONLY || protection == PAGE_READWRITE
           || protection == PAGE_WRITECOPY || protection == PAGE_EXECUTE_READ
           || protection == PAGE_EXECUTE_READWRITE || protection == PAGE_EXECUTE_WRITECOPY;
}

bool sz_jvm_emulator_map_pages(uc_engine* engine, std::uint64_t address, std::size_t size) {
    if (size == 0 || address > UINT64_MAX - size) {
        return false;
    }
    const auto first = address & ~(sz_jvm_emulator_page_size - 1);
    const auto last = (address + size - 1) & ~(sz_jvm_emulator_page_size - 1);
    for (auto page = first;; page += sz_jvm_emulator_page_size) {
        if (!sz_jvm_emulator_readable_page(static_cast<std::uintptr_t>(page))) {
            return false;
        }
        const auto result = uc_mem_map(engine, page, sz_jvm_emulator_page_size, UC_PROT_ALL);
        if (result != UC_ERR_OK) {
            return false;
        }
        if (uc_mem_write(engine, page, reinterpret_cast<const void*>(page),
                         sz_jvm_emulator_page_size)
            != UC_ERR_OK) {
            return false;
        }
        if (page == last) {
            return true;
        }
    }
}

bool sz_jvm_emulator_unmapped(uc_engine* engine, uc_mem_type, std::uint64_t address, int size,
                              std::int64_t, void* user_data) {
    auto* context = static_cast<sz_jvm_PageContext*>(user_data);
    if (!context || context->engine != engine || size <= 0) {
        return false;
    }
    return sz_jvm_emulator_map_pages(engine, address, static_cast<std::size_t>(size));
}

std::vector<std::uintptr_t> sz_jvm_java_thread_tebs() {
    std::vector<std::uintptr_t> result;
    const auto snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
    if (snapshot == INVALID_HANDLE_VALUE) {
        throw std::runtime_error("could not enumerate process threads");
    }

    const auto ntdll = GetModuleHandleW(L"ntdll.dll");
    const auto query = ntdll ? reinterpret_cast<sz_jvm_NtQueryInformationThread>(
                                       GetProcAddress(ntdll, "NtQueryInformationThread"))
                             : nullptr;
    if (!query) {
        CloseHandle(snapshot);
        throw std::runtime_error("NtQueryInformationThread is unavailable");
    }

    THREADENTRY32 thread{};
    thread.dwSize = sizeof(thread);
    if (Thread32First(snapshot, &thread)) {
        do {
            if (thread.th32OwnerProcessID != GetCurrentProcessId()) {
                continue;
            }
            const auto handle = OpenThread(THREAD_QUERY_INFORMATION, FALSE, thread.th32ThreadID);
            if (!handle) {
                continue;
            }
            std::array<std::uintptr_t, 6> info{};
            const auto status =
                    query(handle, 0, info.data(), static_cast<ULONG>(sizeof(info)), nullptr);
            CloseHandle(handle);
            if (status >= 0 && info[1]) {
                result.push_back(info[1]);
            }
        } while (Thread32Next(snapshot, &thread));
    }
    CloseHandle(snapshot);
    return result;
}

std::uintptr_t sz_jvm_emulate_with_teb(std::uintptr_t entry, std::uintptr_t checkpoint,
                                       std::uintptr_t rcx, std::uintptr_t rdx, std::uintptr_t teb,
                                       bool result_in_r8, bool rcx_is_emulator_scratch) {
    uc_engine* engine = nullptr;
    auto status = uc_open(UC_ARCH_X86, UC_MODE_64, &engine);
    if (status != UC_ERR_OK) {
        throw std::runtime_error(std::string("Unicorn initialization failed: ")
                                 + uc_strerror(status));
    }

    try {
        status = uc_mem_map(engine, sz_jvm_emulator_arena, 0x10000, UC_PROT_ALL);
        if (status != UC_ERR_OK) {
            throw std::runtime_error("could not allocate emulator stack");
        }
        status = uc_mem_write(engine, sz_jvm_emulator_stack, &sz_jvm_emulator_return,
                              sizeof(sz_jvm_emulator_return));
        if (status != UC_ERR_OK) {
            throw std::runtime_error("could not initialize emulator stack");
        }

        sz_jvm_PageContext context{engine};
        uc_hook hook{};
        status = uc_hook_add(engine, &hook, UC_HOOK_MEM_UNMAPPED,
                             reinterpret_cast<void*>(sz_jvm_emulator_unmapped), &context, 1, 0);
        if (status != UC_ERR_OK) {
            throw std::runtime_error("could not install emulator memory hook");
        }

        const std::array<std::pair<int, std::uint64_t>, 5> registers{{
                {UC_X86_REG_RSP, sz_jvm_emulator_stack},
                {UC_X86_REG_RCX, rcx_is_emulator_scratch ? sz_jvm_emulator_arena + 0x1000 : rcx},
                {UC_X86_REG_RDX, rdx},
                {UC_X86_REG_GS_BASE, teb},
                {UC_X86_REG_RIP, entry},
        }};
        for (const auto& [reg, value] : registers) {
            status = uc_reg_write(engine, reg, &value);
            if (status != UC_ERR_OK) {
                throw std::runtime_error("could not initialize emulator registers");
            }
        }

        status = uc_emu_start(engine, entry, checkpoint, 1'000'000, 100'000);
        if (status != UC_ERR_OK) {
            throw std::runtime_error(std::string("HotSpot helper emulation failed: ")
                                     + uc_strerror(status));
        }
        std::uint64_t instruction_pointer{};
        status = uc_reg_read(engine, UC_X86_REG_RIP, &instruction_pointer);
        if (status != UC_ERR_OK || instruction_pointer != checkpoint) {
            throw std::runtime_error("HotSpot helper did not reach its measured checkpoint");
        }
        std::uint64_t value{};
        status = uc_reg_read(engine, result_in_r8 ? UC_X86_REG_R8 : UC_X86_REG_RCX, &value);
        if (status != UC_ERR_OK) {
            throw std::runtime_error("could not read HotSpot helper result");
        }
        uc_close(engine);
        return static_cast<std::uintptr_t>(value);
    } catch (...) {
        uc_close(engine);
        throw;
    }
}

std::uintptr_t sz_jvm_emulate_hotspot_helper(std::uintptr_t entry, std::uintptr_t checkpoint,
                                             std::uintptr_t rcx, std::uintptr_t rdx,
                                             bool result_in_r8, bool rcx_is_emulator_scratch) {
    static std::atomic<std::uintptr_t> cached_teb{};
    const auto cached = cached_teb.load(std::memory_order_relaxed);
    if (cached) {
        try {
            return sz_jvm_emulate_with_teb(entry, checkpoint, rcx, rdx, cached, result_in_r8,
                                           rcx_is_emulator_scratch);
        } catch (const std::exception&) {
            cached_teb.store(0, std::memory_order_relaxed);
        }
    }

    const auto tebs = sz_jvm_java_thread_tebs();
    if (tebs.empty()) {
        throw std::runtime_error("no readable thread environments found in this process");
    }
    std::string last_error;
    for (const auto teb : tebs) {
        try {
            const auto result = sz_jvm_emulate_with_teb(entry, checkpoint, rcx, rdx, teb,
                                                        result_in_r8, rcx_is_emulator_scratch);
            cached_teb.store(teb, std::memory_order_relaxed);
            return result;
        } catch (const std::exception& error) {
            last_error = error.what();
        }
    }
    throw std::runtime_error("HotSpot helper failed for all process threads: " + last_error);
}

static std::atomic<std::uintptr_t> sz_jvm_predicate_teb{};

struct sz_jvm_StopContext {
    const sz_jvm_StopPredicate* stop;
    std::optional<std::uintptr_t> result;
};

static void sz_jvm_emulator_code(uc_engine* engine, std::uint64_t, std::uint32_t, void* user_data) {
    static constexpr std::array<int, 15> ids{
            UC_X86_REG_RAX, UC_X86_REG_RCX, UC_X86_REG_RDX, UC_X86_REG_RBX, UC_X86_REG_RSI,
            UC_X86_REG_RDI, UC_X86_REG_RBP, UC_X86_REG_R8,  UC_X86_REG_R9,  UC_X86_REG_R10,
            UC_X86_REG_R11, UC_X86_REG_R12, UC_X86_REG_R13, UC_X86_REG_R14, UC_X86_REG_R15};
    auto* context = static_cast<sz_jvm_StopContext*>(user_data);
    sz_jvm_Registers registers{};
    std::array<void*, 15> values{};
    for (std::size_t index = 0; index < values.size(); ++index) {
        values[index] = &registers[index];
    }
    if (uc_reg_read_batch(engine, const_cast<int*>(ids.data()), values.data(),
                          static_cast<int>(ids.size()))
        != UC_ERR_OK) {
        return;
    }
    if (auto found = (*context->stop)(registers)) {
        context->result = found;
        uc_emu_stop(engine);
    }
}

static std::optional<std::uintptr_t>
sz_jvm_emulate_until_with_teb(std::uintptr_t entry, std::uintptr_t rcx, std::uintptr_t rdx,
                              const sz_jvm_StopPredicate& stop, std::uintptr_t teb,
                              std::size_t max_instructions) {
    uc_engine* engine = nullptr;
    if (uc_open(UC_ARCH_X86, UC_MODE_64, &engine) != UC_ERR_OK) {
        throw std::runtime_error("Unicorn initialization failed");
    }

    struct Closer {
        uc_engine* engine;

        ~Closer() {
            uc_close(engine);
        }
    } closer{engine};

    if (uc_mem_map(engine, sz_jvm_emulator_arena, 0x10000, UC_PROT_ALL) != UC_ERR_OK
        || uc_mem_write(engine, sz_jvm_emulator_stack, &sz_jvm_emulator_return,
                        sizeof(sz_jvm_emulator_return))
                   != UC_ERR_OK) {
        throw std::runtime_error("could not initialize emulator stack");
    }
    sz_jvm_PageContext pages{engine};
    sz_jvm_StopContext context{&stop, std::nullopt};
    uc_hook unmapped{};
    uc_hook code{};
    if (uc_hook_add(engine, &unmapped, UC_HOOK_MEM_UNMAPPED,
                    reinterpret_cast<void*>(sz_jvm_emulator_unmapped), &pages, 1, 0)
                != UC_ERR_OK
        || uc_hook_add(engine, &code, UC_HOOK_CODE, reinterpret_cast<void*>(sz_jvm_emulator_code),
                       &context, 1, 0)
                   != UC_ERR_OK) {
        throw std::runtime_error("could not install emulator hooks");
    }
    const std::array<std::pair<int, std::uint64_t>, 5> registers{{
            {UC_X86_REG_RSP, sz_jvm_emulator_stack},
            {UC_X86_REG_RCX, rcx},
            {UC_X86_REG_RDX, rdx},
            {UC_X86_REG_GS_BASE, teb},
            {UC_X86_REG_RIP, entry},
    }};
    for (const auto& [reg, value] : registers) {
        if (uc_reg_write(engine, reg, &value) != UC_ERR_OK) {
            throw std::runtime_error("could not initialize emulator registers");
        }
    }
    // A fault or the instruction limit simply ends the run; only a predicate
    // match counts as success.
    (void)uc_emu_start(engine, entry, sz_jvm_emulator_return, 0, max_instructions);
    return context.result;
}

// Arena layout for the call helpers: stack and return address as above, a
// dummy object at +0x10000 whose vtable (+0x11000) points every slot at a
// `ret` (+0x11800).
constexpr std::uint64_t sz_jvm_dummy_object = sz_jvm_emulator_arena + 0x10000;
constexpr std::uint64_t sz_jvm_dummy_vtable = sz_jvm_emulator_arena + 0x11000;
constexpr std::uint64_t sz_jvm_dummy_return = sz_jvm_emulator_arena + 0x11800;

struct sz_jvm_TraceContext {
    std::vector<sz_jvm_CallSite>* calls;
    bool pending{};
    std::uint64_t pending_rcx{};
};

static void sz_jvm_trace_code(uc_engine* engine, std::uint64_t address, std::uint32_t size,
                              void* user_data) {
    auto* context = static_cast<sz_jvm_TraceContext*>(user_data);
    if (context->pending) {
        context->calls->push_back({static_cast<std::uintptr_t>(address),
                                   static_cast<std::uintptr_t>(context->pending_rcx)});
        context->pending = false;
    }
    std::array<std::uint8_t, 3> bytes{};
    const auto take = std::min<std::uint32_t>(size, 3);
    if (take < 2 || uc_mem_read(engine, address, bytes.data(), take) != UC_ERR_OK) {
        return;
    }
    std::size_t at = (bytes[0] & 0xf0) == 0x40 ? 1 : 0;  // REX prefix
    const bool call = bytes[at] == 0xe8
                      || (bytes[at] == 0xff && at + 1 < take && ((bytes[at + 1] >> 3) & 7) == 2);
    if (call) {
        std::uint64_t rcx{};
        uc_reg_read(engine, UC_X86_REG_RCX, &rcx);
        context->pending = true;
        context->pending_rcx = rcx;
    }
}

// Runs `entry` until it returns. Returns RAX, or nullopt on a fault, the
// instruction limit, or an early stop.
static std::optional<std::uint64_t>
sz_jvm_run_function(std::uintptr_t entry, const sz_jvm_CallArgs& args, std::uintptr_t teb,
                    std::size_t max_instructions, sz_jvm_TraceContext* trace,
                    const std::vector<std::uint8_t>* scratch_in = nullptr,
                    std::vector<std::uint8_t>* scratch_out = nullptr) {
    uc_engine* engine = nullptr;
    if (uc_open(UC_ARCH_X86, UC_MODE_64, &engine) != UC_ERR_OK) {
        throw std::runtime_error("Unicorn initialization failed");
    }

    struct Closer {
        uc_engine* engine;

        ~Closer() {
            uc_close(engine);
        }
    } closer{engine};

    std::array<std::uint64_t, 64> vtable{};
    vtable.fill(sz_jvm_dummy_return);
    const std::uint8_t ret = 0xc3;
    if (scratch_in && scratch_in->size() > sz_jvm_emulator_scratch_size) {
        throw std::invalid_argument("emulator scratch data is too large");
    }
    if (uc_mem_map(engine, sz_jvm_emulator_arena, 0x20000, UC_PROT_ALL) != UC_ERR_OK
        || (scratch_in && !scratch_in->empty()
            && uc_mem_write(engine, sz_jvm_emulator_scratch, scratch_in->data(), scratch_in->size())
                       != UC_ERR_OK)
        || uc_mem_write(engine, sz_jvm_emulator_stack, &sz_jvm_emulator_return,
                        sizeof(sz_jvm_emulator_return))
                   != UC_ERR_OK
        || uc_mem_write(engine, sz_jvm_dummy_object, &sz_jvm_dummy_vtable,
                        sizeof(sz_jvm_dummy_vtable))
                   != UC_ERR_OK
        || uc_mem_write(engine, sz_jvm_dummy_vtable, vtable.data(), sizeof(vtable)) != UC_ERR_OK
        || uc_mem_write(engine, sz_jvm_dummy_return, &ret, sizeof(ret)) != UC_ERR_OK) {
        throw std::runtime_error("could not initialize emulator arena");
    }
    sz_jvm_PageContext pages{engine};
    uc_hook unmapped{};
    uc_hook code{};
    if (uc_hook_add(engine, &unmapped, UC_HOOK_MEM_UNMAPPED,
                    reinterpret_cast<void*>(sz_jvm_emulator_unmapped), &pages, 1, 0)
                != UC_ERR_OK
        || (trace
            && uc_hook_add(engine, &code, UC_HOOK_CODE, reinterpret_cast<void*>(sz_jvm_trace_code),
                           trace, 1, 0)
                       != UC_ERR_OK)) {
        throw std::runtime_error("could not install emulator hooks");
    }
    const std::array<std::pair<int, std::uint64_t>, 7> registers{{
            {UC_X86_REG_RSP, sz_jvm_emulator_stack},
            {UC_X86_REG_RCX, args.rcx},
            {UC_X86_REG_RDX, args.rdx},
            {UC_X86_REG_R8, args.r8},
            {UC_X86_REG_R9, args.r9},
            {UC_X86_REG_GS_BASE, teb},
            {UC_X86_REG_RIP, entry},
    }};
    for (const auto& [reg, value] : registers) {
        if (uc_reg_write(engine, reg, &value) != UC_ERR_OK) {
            throw std::runtime_error("could not initialize emulator registers");
        }
    }
    const auto status = uc_emu_start(engine, entry, sz_jvm_emulator_return, 0, max_instructions);
    if (scratch_out) {
        scratch_out->assign(sz_jvm_emulator_scratch_size, 0);
        (void)uc_mem_read(engine, sz_jvm_emulator_scratch, scratch_out->data(),
                          scratch_out->size());
    }
    if (status != UC_ERR_OK) {
        return std::nullopt;
    }
    std::uint64_t rip{};
    std::uint64_t rax{};
    if (uc_reg_read(engine, UC_X86_REG_RIP, &rip) != UC_ERR_OK || rip != sz_jvm_emulator_return
        || uc_reg_read(engine, UC_X86_REG_RAX, &rax) != UC_ERR_OK) {
        return std::nullopt;
    }
    return rax;
}

// TEB to try first, then the others.
static std::vector<std::uintptr_t> sz_jvm_teb_order() {
    std::vector<std::uintptr_t> order;
    const auto cached = sz_jvm_predicate_teb.load(std::memory_order_relaxed);
    if (cached) {
        order.push_back(cached);
    }
    for (const auto teb : sz_jvm_java_thread_tebs()) {
        if (teb != cached) {
            order.push_back(teb);
        }
        if (order.size() >= 64) {
            break;
        }
    }
    return order;
}

std::optional<std::uint64_t> sz_jvm_emulate_call(std::uintptr_t entry, std::uintptr_t rcx,
                                                 std::size_t max_instructions) {
    for (const auto teb : sz_jvm_teb_order()) {
        if (auto rax = sz_jvm_run_function(entry, {rcx, sz_jvm_dummy_object}, teb, max_instructions,
                                           nullptr)) {
            sz_jvm_predicate_teb.store(teb, std::memory_order_relaxed);
            return rax;
        }
    }
    return std::nullopt;
}

std::optional<std::uint64_t> sz_jvm_emulate_call_in(std::uintptr_t entry,
                                                    const sz_jvm_CallArgs& args, std::uintptr_t teb,
                                                    const std::vector<std::uint8_t>& scratch_in,
                                                    std::vector<std::uint8_t>* scratch_out,
                                                    std::size_t max_instructions) {
    return sz_jvm_run_function(entry, args, teb, max_instructions, nullptr, &scratch_in,
                               scratch_out);
}

std::vector<sz_jvm_CallSite> sz_jvm_trace_calls(std::uintptr_t entry, std::uintptr_t rcx,
                                                std::size_t max_instructions) {
    std::vector<sz_jvm_CallSite> best;
    for (const auto teb : sz_jvm_teb_order()) {
        std::vector<sz_jvm_CallSite> calls;
        sz_jvm_TraceContext context{&calls};
        const bool returned = sz_jvm_run_function(entry, {rcx, sz_jvm_dummy_object}, teb,
                                                  max_instructions, &context)
                                      .has_value();
        if (returned) {
            return calls;
        }
        if (calls.size() > best.size()) {
            best = std::move(calls);
        }
    }
    return best;
}

std::optional<std::uintptr_t> sz_jvm_emulate_until(std::uintptr_t entry, std::uintptr_t rcx,
                                                   std::uintptr_t rdx,
                                                   const sz_jvm_StopPredicate& stop,
                                                   bool try_all_threads,
                                                   std::size_t max_instructions) {
    const auto cached = sz_jvm_predicate_teb.load(std::memory_order_relaxed);
    if (cached) {
        if (auto found = sz_jvm_emulate_until_with_teb(entry, rcx, rdx, stop, cached,
                                                       max_instructions)) {
            return found;
        }
        if (!try_all_threads) {
            return std::nullopt;
        }
    }
    constexpr std::size_t thread_limit = 64;
    std::size_t tried = 0;
    for (const auto teb : sz_jvm_java_thread_tebs()) {
        if (teb == cached) {
            continue;
        }
        if (++tried > thread_limit) {
            break;
        }
        if (auto found =
                    sz_jvm_emulate_until_with_teb(entry, rcx, rdx, stop, teb, max_instructions)) {
            sz_jvm_predicate_teb.store(teb, std::memory_order_relaxed);
            return found;
        }
    }
    return std::nullopt;
}
