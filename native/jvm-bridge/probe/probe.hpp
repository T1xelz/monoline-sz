#pragma once

// Shared pieces of the probe steps. A step writes what it does to its report
// before doing it, so after a crash the last line names the action.

#include <cstdint>
#include <filesystem>
#include <ostream>
#include <string>

#include <game.hpp>
#include <sz/jvm_attach.hpp>
#include <sz/jvm_bridge.hpp>

// The output of one step: lines, and the count of checks that held or not.
class sz_probe_Report {
public:
    explicit sz_probe_Report(std::ostream& out);

    void say(const std::string& line);

    // Logs "ok: what" or "WRONG: what" and counts it.
    void check(const std::string& what, bool good);

    // An error that ended the step early; counts as wrong.
    void fail(const std::string& what);

    [[nodiscard]] int wrong() const;

    // "N ok, M wrong"
    [[nodiscard]] std::string summary() const;

private:
    std::ostream& out_;
    int ok_ = 0;
    int wrong_ = 0;
};

// The JVM entry points and this thread attached to the JVM for one step.
// Detaches when it goes out of scope.
class sz_probe_Session {
public:
    sz_probe_Session(sz_probe_Report& report, const char* thread_name);
    ~sz_probe_Session();

    sz_probe_Session(const sz_probe_Session&) = delete;
    sz_probe_Session& operator=(const sz_probe_Session&) = delete;

    sz_jvm_JavaVm vm;
    sz_jvm_CallStub stub;
    std::uintptr_t thread{};

private:
    sz_probe_Report& report_;
};

// The folder of the probe DLL: step output goes there, records come from there.
[[nodiscard]] std::filesystem::path sz_probe_directory();

[[nodiscard]] std::string sz_probe_hex(std::uintptr_t value);

// A value as text: strings quoted, objects by address.
[[nodiscard]] std::string sz_probe_show(const sz_jvm_Value& value);

// A java.lang.String the probe may use freely: the cached name of the first
// loaded class, reached through its mirror.
[[nodiscard]] sz_jvm_ObjectRef sz_probe_some_string(const sz_jvm_Runtime& runtime);

// java.lang.Float.value of a boxed float.
[[nodiscard]] float sz_probe_boxed_float(const sz_jvm_Runtime& runtime, sz_jvm_ObjectRef boxed);

// The local player; throws when the game is not in a world.
[[nodiscard]] sz_game_LocalPlayer sz_probe_player(const sz_jvm_Mapped& mapped);

// The steps, one per file. Each writes to its report and never throws.
void sz_probe_layout(sz_probe_Report& report);     // probe.cpp
void sz_probe_methods(sz_probe_Report& report);    // probe.cpp
void sz_probe_call(sz_probe_Report& report);       // probe_call.cpp
void sz_probe_wrappers(sz_probe_Report& report);   // probe_wrappers.cpp
void sz_probe_write(sz_probe_Report& report);      // probe_write.cpp
void sz_probe_reliable(sz_probe_Report& report);   // probe_reliable.cpp
void sz_probe_write2(sz_probe_Report& report);     // probe_write2.cpp
void sz_probe_protected(sz_probe_Report& report);  // probe_protected.cpp
