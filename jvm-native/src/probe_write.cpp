// Probe step "write": field writes in the game, each restored right after.
// Every action is logged before it runs, so a crash names it.

#include <sz_game.hpp>

#include <chrono>
#include <cstdint>
#include <ostream>
#include <sstream>
#include <string>
#include <thread>

namespace {

std::string hex(std::uintptr_t value) {
    std::ostringstream out;
    out << "0x" << std::hex << value;
    return out.str();
}

float boxed_float(const sz_jvm_Runtime& runtime, sz_jvm_ObjectRef boxed) {
    return std::get<float>(runtime.read_field(boxed, "value", "F"));  // java.lang.Float.value
}

}  // namespace

void sz_jvm_probe_write(std::ostream& log) {
    using namespace sz::game;
    const auto say = [&log](const std::string& line) { log << line << std::endl; };
    const auto vm = sz_jvm_find_java_vm();
    const auto stub = sz_jvm_find_call_stub();
    const auto thread = sz_jvm_attach_current_thread(vm, "sz_jvm_probe_write");
    say("attached");
    int ok = 0, wrong = 0;
    const auto check = [&](const std::string& what, bool good) {
        say(std::string(good ? "  ok: " : "  WRONG: ") + what);
        good ? ++ok : ++wrong;
    };
    try {
        sz_jvm_Runtime runtime;
        const auto& L = runtime.layout();
        sz_jvm_Mapped m(runtime, &stub, thread);

        // 1. Primitive: String.hash (the cached hashCode) of a class-name String.
        {
            const auto mirror = *reinterpret_cast<const std::uintptr_t*>(
                runtime.classes_view().front().address + L.klass_mirror);
            const auto text = runtime.object(static_cast<std::uintptr_t>(
                *reinterpret_cast<const std::uint32_t*>(mirror + L.mirror_name)) << L.narrow_shift);
            const auto hash = runtime.find_field(text.klass, "hash", "I", false);
            const auto original = std::get<std::int32_t>(runtime.read_field(text, hash));
            say("primitive: String \"" + runtime.read_string(text).value() + "\".hash = "
                + std::to_string(original) + ", write 12345");
            sz_jvm_put_field(runtime, stub, thread, text, hash, std::int32_t{12345});
            check("read back " + std::to_string(std::get<std::int32_t>(runtime.read_field(text, hash))),
                  std::get<std::int32_t>(runtime.read_field(text, hash)) == 12345);
            say("call String.hashCode() (Java sees the cached value)");
            const auto java = std::get<std::int32_t>(sz_jvm_call(
                runtime, stub, thread, runtime.find_method(text.klass, "hashCode", "()I"), text, {}));
            check("hashCode() = " + std::to_string(java), java == 12345);
            say("restore hash " + std::to_string(original));
            sz_jvm_put_field(runtime, stub, thread, text, hash, original);
            check("restored", std::get<std::int32_t>(runtime.read_field(text, hash)) == original);
        }

        const auto player = Minecraft::instance(m).player();
        if (!player) throw std::runtime_error("no player: load the probe in a world");

        // 2. Primitive through a wrapper setter: pitch (refused where it is encoded).
        {
            const float pitch = player.pitch();
            say("wrapper primitive: pitch = " + std::to_string(pitch) + ", write pitch + 10");
            try {
                player.set_pitch(pitch + 10.0f);
                const float back = player.pitch();
                check("pitch() = " + std::to_string(back) + ", getPitch() = "
                      + std::to_string(player.getPitch()), back == pitch + 10.0f);
                say("restore pitch");
                player.set_pitch(pitch);
                check("restored pitch() = " + std::to_string(player.pitch()), player.pitch() == pitch);
            } catch (const std::exception& error) {
                say(std::string("  refused (expected where pitch is encoded): ") + error.what());
            }
        }

        // 3. Reference: a fresh (young) Float into healthEntry.value, then across GCs.
        {
            const auto entry = player.healthEntry();
            const auto original = entry.value();
            const float health = boxed_float(runtime, original);
            const auto value_of = runtime.find_method(original.klass, "valueOf", "(F)Ljava/lang/Float;", true);
            say("reference: health " + std::to_string(health) + " (Float " + hex(original.address)
                + "), make Float.valueOf(42)");
            const sz_jvm_Value arg = 42.0f;
            const auto fresh = std::get<sz_jvm_ObjectRef>(sz_jvm_call(runtime, stub, thread, value_of, {}, {&arg, 1}));
            say("store Float " + hex(fresh.address) + " into healthEntry.value");
            entry.set_value(fresh);
            const auto back = entry.value();
            check("value() is the new object", back.address == fresh.address);
            check("getHealth() = " + std::to_string(player.getHealth()), player.getHealth() == 42.0f);

            // A missing post-barrier shows when a young GC moves the Float: the field
            // would keep the old address. Re-read through the whole chain until it moves.
            say("wait up to 30 s for a GC to move the new Float");
            const auto start = std::chrono::steady_clock::now();
            bool moved = false;
            while (std::chrono::steady_clock::now() - start < std::chrono::seconds(30)) {
                std::this_thread::sleep_for(std::chrono::seconds(1));
                const auto now = Minecraft::instance(m).player().healthEntry().value();
                const float v = boxed_float(runtime, now);
                if (now.address != fresh.address) {
                    const auto secs = std::chrono::duration_cast<std::chrono::seconds>(
                        std::chrono::steady_clock::now() - start).count();
                    say("  after " + std::to_string(secs) + " s the field holds " + hex(now.address)
                        + " with value " + std::to_string(v));
                    if (v == 42.0f) check("moved by GC, field updated, value kept", true);
                    else say("  inconclusive: the game replaced the value (health " + std::to_string(v) + ")");
                    moved = true;
                    break;
                }
            }
            if (!moved) say("  inconclusive: no GC moved it within 30 s");

            if (boxed_float(runtime, Minecraft::instance(m).player().healthEntry().value()) != 42.0f) {
                say("the game already replaced the value, nothing to restore");
                throw std::runtime_error("skip restore");
            }
            say("restore health: store Float.valueOf(" + std::to_string(health) + ")");
            const sz_jvm_Value restore = health;
            const auto again = std::get<sz_jvm_ObjectRef>(sz_jvm_call(runtime, stub, thread, value_of, {}, {&restore, 1}));
            const auto live = Minecraft::instance(m).player();
            live.healthEntry().set_value(again);
            check("getHealth() = " + std::to_string(live.getHealth()), live.getHealth() == health);
        }
    } catch (const std::exception& error) {
        if (std::string(error.what()) != "skip restore") {
            say(std::string("error: ") + error.what());
            ++wrong;
        }
    }
    sz_jvm_detach_current_thread(vm);
    say("detached; " + std::to_string(ok) + " ok, " + std::to_string(wrong) + " wrong");
}
