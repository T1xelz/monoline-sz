// Probe step "reliable": global handles across GCs, the runtime shared by two
// threads. Every action is logged before it runs.

#include <sz_game.hpp>

#include <atomic>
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

}  // namespace

void sz_jvm_probe_reliable(std::ostream& log) {
    using namespace sz::game;
    const auto say = [&log](const std::string& line) { log << line << std::endl; };
    const auto vm = sz_jvm_find_java_vm();
    const auto stub = sz_jvm_find_call_stub();
    const auto thread = sz_jvm_attach_current_thread(vm, "sz_jvm_probe_reliable");
    say("attached");
    int ok = 0, wrong = 0;
    const auto check = [&](const std::string& what, bool good) {
        say(std::string(good ? "  ok: " : "  WRONG: ") + what);
        good ? ++ok : ++wrong;
    };
    try {
        sz_jvm_Runtime runtime;
        sz_jvm_Mapped m(runtime, &stub, thread);
        const auto player = Minecraft::instance(m).player();
        if (!player) throw std::runtime_error("no player: load the probe in a world");
        const auto world = Minecraft::instance(m).world();
        const auto name = player.name().value_or("?");
        say("player \"" + name + "\" " + hex(player.ref.address) + ", world " + hex(world.ref.address));

        // A young object too: players and worlds are old and young GCs do not move them.
        const auto boxed = player.healthEntry().value();
        const auto value_of = runtime.find_method(boxed.klass, "valueOf", "(F)Ljava/lang/Float;", true);
        const sz_jvm_Value arg = 7.5f;
        say("make Float.valueOf(7.5)");
        const auto fresh = std::get<sz_jvm_ObjectRef>(sz_jvm_call(runtime, stub, thread, value_of, {}, {&arg, 1}));

        say("take global handles to the player, the world and the Float " + hex(fresh.address));
        sz_jvm_Global held_player = player.keep(vm);
        sz_jvm_Global held_world = world.keep(vm);
        sz_jvm_Global held_float(runtime, stub, vm, fresh);
        check("handles resolve now", held_player.get().address == player.ref.address
                                     && held_world.get().address == world.ref.address
                                     && held_float.get().address == fresh.address);

        // Meanwhile a second attached thread hammers the shared runtime's caches.
        std::atomic<bool> stop{false};
        std::atomic<int> other_reads{0}, other_errors{0};
        say("start a second thread reading through the same runtime");
        std::thread other([&] {
            try {
                const auto t2 = sz_jvm_attach_current_thread(vm, "sz_jvm_probe_reliable_2");
                sz_jvm_Mapped m2(runtime, &stub, t2);
                while (!stop) {
                    try {
                        const LocalPlayer p{&m2, held_player};
                        (void)p.name();
                        (void)runtime.find_class(runtime.classes().back().name);
                        ++other_reads;
                    } catch (const std::exception&) {
                        ++other_errors;
                    }
                    std::this_thread::sleep_for(std::chrono::milliseconds(50));
                }
                sz_jvm_detach_current_thread(vm);
            } catch (const std::exception&) {
                ++other_errors;
            }
        });

        say("wait up to 60 s; stop after the Float has moved twice");
        const auto start = std::chrono::steady_clock::now();
        auto last_float = fresh.address;
        int moves = 0;
        while (moves < 2 && std::chrono::steady_clock::now() - start < std::chrono::seconds(60)) {
            std::this_thread::sleep_for(std::chrono::seconds(2));
            const auto secs = std::to_string(std::chrono::duration_cast<std::chrono::seconds>(
                std::chrono::steady_clock::now() - start).count());
            const auto f = held_float.get();
            const float v = std::get<float>(runtime.read_field(f, "value", "F"));
            if (f.address != last_float) {
                ++moves;
                say("  " + secs + " s: Float moved " + hex(last_float) + " -> " + hex(f.address));
                check("moved Float still holds " + std::to_string(v), v == 7.5f);
                last_float = f.address;
            }
            const LocalPlayer p{&m, held_player};
            const WorldClient w{&m, held_world};
            const auto live = Minecraft::instance(m);
            if (p.ref.address != live.player().ref.address || w.ref.address != live.world().ref.address) {
                check(secs + " s: handles match the game's player and world", false);
            }
        }
        if (moves == 0) say("  inconclusive: no GC moved the Float within 60 s");

        const LocalPlayer p{&m, held_player};
        check("player through the handle: \"" + p.name().value_or("?") + "\", health "
              + std::to_string(p.getHealth()), p.name().value_or("?") == name);
        const LivingEntity same{&m, Minecraft::instance(m).player().ref};
        check("handles still match the game's player and world",
              p.ref.address == same.ref.address
              && WorldClient{&m, held_world}.ref.address == Minecraft::instance(m).world().ref.address);

        stop = true;
        other.join();
        check("second thread: " + std::to_string(other_reads.load()) + " reads, "
              + std::to_string(other_errors.load()) + " errors", other_reads > 0 && other_errors == 0);

        say("release the handles");
        held_player.reset();
        held_world.reset();
        held_float.reset();
        check("released handles are empty", !held_player && !held_world && !held_float);
    } catch (const std::exception& error) {
        say(std::string("error: ") + error.what());
        ++wrong;
    }
    sz_jvm_detach_current_thread(vm);
    say("detached; " + std::to_string(ok) + " ok, " + std::to_string(wrong) + " wrong");
}
