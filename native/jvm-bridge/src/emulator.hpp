#pragma once

#include <array>
#include <cstddef>
#include <cstdint>
#include <functional>
#include <optional>
#include <vector>

// General-purpose registers passed to a stop predicate, in this order:
// RAX RCX RDX RBX RSI RDI RBP R8 R9 R10 R11 R12 R13 R14 R15.
using sz_jvm_Registers = std::array<std::uint64_t, 15>;
using sz_jvm_StopPredicate = std::function<std::optional<std::uintptr_t>(const sz_jvm_Registers&)>;

// Runs jvm.dll code at `entry` in a local Unicorn instance with RCX=rcx and
// RDX=rdx. Before every instruction `stop` inspects the registers; the first
// value it returns ends the run. Returns nullopt when the code returns, faults
// or exceeds `max_instructions` without a match.
//
// A thread environment (TEB) that worked before is reused. When
// `try_all_threads` is set and that fails, every thread of the process is
// tried in turn.
std::optional<std::uintptr_t> sz_jvm_emulate_until(std::uintptr_t entry, std::uintptr_t rcx,
                                                   std::uintptr_t rdx,
                                                   const sz_jvm_StopPredicate& stop,
                                                   bool try_all_threads = true,
                                                   std::size_t max_instructions = 60'000);

// Runs the function at `entry` with RCX=rcx until it returns and yields RAX.
// Returns nullopt on a fault or when `max_instructions` is exceeded.
std::optional<std::uint64_t> sz_jvm_emulate_call(std::uintptr_t entry, std::uintptr_t rcx,
                                                 std::size_t max_instructions = 20'000);

// One executed call instruction: its target and RCX at the call.
struct sz_jvm_CallSite {
    std::uintptr_t target{};
    std::uintptr_t rcx{};
};

// Runs `entry` with RCX=rcx and RDX pointing at a dummy C++ object whose
// virtual methods all return at once (stands in for an outputStream*), and
// records every executed call until the function returns, faults or exceeds
// `max_instructions`.
std::vector<sz_jvm_CallSite> sz_jvm_trace_calls(std::uintptr_t entry, std::uintptr_t rcx,
                                                std::size_t max_instructions = 200'000);

// Register arguments of an emulated call (Windows x64 order).
struct sz_jvm_CallArgs {
    std::uint64_t rcx{};
    std::uint64_t rdx{};
    std::uint64_t r8{};
    std::uint64_t r9{};
};

// Writable 0x1000-byte area inside the emulator, for arguments passed by
// pointer (objects, out-parameters).
constexpr std::uint64_t sz_jvm_emulator_scratch = 0x100000000000ULL + 0x12000;
constexpr std::size_t sz_jvm_emulator_scratch_size = 0x1000;

// Runs `entry` with `args` on the thread environment `teb` until it returns.
// The scratch area starts with `scratch_in` (rest zero) and is copied to
// `scratch_out` afterwards. Returns RAX, or nullopt on a fault or the limit.
std::optional<std::uint64_t> sz_jvm_emulate_call_in(std::uintptr_t entry,
                                                    const sz_jvm_CallArgs& args, std::uintptr_t teb,
                                                    const std::vector<std::uint8_t>& scratch_in,
                                                    std::vector<std::uint8_t>* scratch_out,
                                                    std::size_t max_instructions = 50'000);

// TEB addresses of the threads of this process.
std::vector<std::uintptr_t> sz_jvm_java_thread_tebs();

// Fixed-checkpoint variant kept for existing callers.
std::uintptr_t sz_jvm_emulate_hotspot_helper(std::uintptr_t entry, std::uintptr_t checkpoint,
                                             std::uintptr_t rcx, std::uintptr_t rdx,
                                             bool result_in_r8, bool rcx_is_emulator_scratch);
