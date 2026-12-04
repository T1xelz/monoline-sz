// The shared pieces of the probe steps (probe.hpp).

#include <sstream>
#include <stdexcept>
#include <type_traits>
#include <variant>

#include "probe.hpp"

sz_probe_Report::sz_probe_Report(std::ostream& out) : out_(out) {}

void sz_probe_Report::say(const std::string& line) {
    out_ << line << std::endl;
}

void sz_probe_Report::check(const std::string& what, bool good) {
    say(std::string(good ? "  ok: " : "  WRONG: ") + what);
    if (good) {
        ++ok_;
    } else {
        ++wrong_;
    }
}

void sz_probe_Report::fail(const std::string& what) {
    say("error: " + what);
    ++wrong_;
}

int sz_probe_Report::wrong() const {
    return wrong_;
}

std::string sz_probe_Report::summary() const {
    return std::to_string(ok_) + " ok, " + std::to_string(wrong_) + " wrong";
}

sz_probe_Session::sz_probe_Session(sz_probe_Report& report, const char* thread_name)
    : vm(sz_jvm_find_java_vm()), stub(sz_jvm_find_call_stub()), report_(report) {
    thread = sz_jvm_attach_current_thread(vm, thread_name);
    report_.say("attached as JavaThread " + sz_probe_hex(thread));
}

sz_probe_Session::~sz_probe_Session() {
    try {
        sz_jvm_detach_current_thread(vm);
        report_.say("detached; " + report_.summary());
    } catch (const std::exception& error) {
        report_.say(std::string("detach failed: ") + error.what());
    }
}

std::string sz_probe_hex(std::uintptr_t value) {
    std::ostringstream out;
    out << "0x" << std::hex << value;
    return out.str();
}

std::string sz_probe_show(const sz_jvm_Value& value) {
    return std::visit(
            [](const auto& item) -> std::string {
                using T = std::decay_t<decltype(item)>;
                std::ostringstream out;
                if constexpr (std::is_same_v<T, std::monostate>) {
                    out << "null";
                } else if constexpr (std::is_same_v<T, bool>) {
                    out << (item ? "true" : "false");
                } else if constexpr (std::is_same_v<T, std::string>) {
                    out << '"' << item << '"';
                } else if constexpr (std::is_same_v<T, sz_jvm_ObjectRef>) {
                    out << "object " << sz_probe_hex(item.address);
                } else if constexpr (std::is_same_v<T, char16_t>) {
                    out << "char " << static_cast<unsigned>(item);
                } else if constexpr (std::is_same_v<T, std::int8_t>) {
                    out << static_cast<int>(item);
                } else {
                    out << item;
                }
                return out.str();
            },
            value);
}

sz_jvm_ObjectRef sz_probe_some_string(const sz_jvm_Runtime& runtime) {
    const auto& layout = runtime.layout();
    const auto klass = runtime.classes_view().front().address;
    const auto mirror = *reinterpret_cast<const std::uintptr_t*>(klass + layout.klass_mirror);
    const auto narrow = *reinterpret_cast<const std::uint32_t*>(mirror + layout.mirror_name);
    return runtime.object(static_cast<std::uintptr_t>(narrow) << layout.narrow_shift);
}

float sz_probe_boxed_float(const sz_jvm_Runtime& runtime, sz_jvm_ObjectRef boxed) {
    return std::get<float>(runtime.read_field(boxed, "value", "F"));
}

sz_game_LocalPlayer sz_probe_player(const sz_jvm_Mapped& mapped) {
    const auto player = sz_game_Minecraft::instance(mapped).player();
    if (!player) {
        throw std::runtime_error("no player: load the probe in a world");
    }
    return player;
}
