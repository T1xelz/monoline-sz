// Probe step "reliable": global handles across GCs, and one runtime shared by
// two attached threads.

#include <atomic>
#include <chrono>
#include <string>
#include <thread>

#include "probe.hpp"

constexpr auto sz_probe_handle_wait = std::chrono::seconds(60);

// Reads through the shared runtime on a second attached thread until stopped.
class sz_probe_SecondThread {
public:
    sz_probe_SecondThread(const sz_jvm_Runtime& runtime, const sz_probe_Session& session,
                          const sz_jvm_Global& player)
        : worker_([this, &runtime, &session, &player] { run(runtime, session, player); }) {}

    // Stops the thread and joins it.
    void stop() {
        stop_ = true;
        if (worker_.joinable()) {
            worker_.join();
        }
    }

    ~sz_probe_SecondThread() {
        stop();
    }

    sz_probe_SecondThread(const sz_probe_SecondThread&) = delete;
    sz_probe_SecondThread& operator=(const sz_probe_SecondThread&) = delete;

    std::atomic<int> reads{0};
    std::atomic<int> errors{0};

private:
    void run(const sz_jvm_Runtime& runtime, const sz_probe_Session& session,
             const sz_jvm_Global& player) {
        try {
            const auto thread = sz_jvm_attach_current_thread(session.vm, "sz_probe_reliable_2");
            const sz_jvm_Mapped mapped(runtime, &session.stub, thread);
            while (!stop_) {
                try {
                    const sz_game_LocalPlayer local{&mapped, player};
                    (void)local.name();
                    (void)runtime.find_class(runtime.classes().back().name);
                    ++reads;
                } catch (const std::exception&) {
                    ++errors;
                }
                std::this_thread::sleep_for(std::chrono::milliseconds(50));
            }
            sz_jvm_detach_current_thread(session.vm);
        } catch (const std::exception&) {
            ++errors;
        }
    }

    std::atomic<bool> stop_{false};
    std::thread worker_;
};

// Waits until the held Float has moved twice; the handles must follow the game's objects.
static void sz_probe_watch_handles(sz_probe_Report& report, const sz_jvm_Runtime& runtime,
                                   const sz_jvm_Mapped& mapped, const sz_jvm_Global& player,
                                   const sz_jvm_Global& world, const sz_jvm_Global& boxed) {
    report.say("wait up to 60 s; stop after the Float has moved twice");
    const auto start = std::chrono::steady_clock::now();
    auto last_address = boxed.get().address;
    int moves = 0;
    while (moves < 2 && std::chrono::steady_clock::now() - start < sz_probe_handle_wait) {
        std::this_thread::sleep_for(std::chrono::seconds(2));
        const auto seconds = std::to_string(std::chrono::duration_cast<std::chrono::seconds>(
                                                    std::chrono::steady_clock::now() - start)
                                                    .count());
        const auto now = boxed.get();
        if (now.address != last_address) {
            ++moves;
            report.say("  " + seconds + " s: Float moved " + sz_probe_hex(last_address) + " -> "
                       + sz_probe_hex(now.address));
            const float value = sz_probe_boxed_float(runtime, now);
            report.check("moved Float still holds " + std::to_string(value), value == 7.5F);
            last_address = now.address;
        }

        const auto game = sz_game_Minecraft::instance(mapped);
        if (player.get().address != game.player().ref.address
            || world.get().address != game.world().ref.address) {
            report.check(seconds + " s: handles match the game's player and world", false);
        }
    }
    if (moves == 0) {
        report.say("  inconclusive: no GC moved the Float within 60 s");
    }
}

void sz_probe_reliable(sz_probe_Report& report) {
    try {
        const sz_probe_Session session(report, "sz_probe_reliable");
        const sz_jvm_Runtime runtime;
        const sz_jvm_Mapped mapped(runtime, &session.stub, session.thread);

        const auto player = sz_probe_player(mapped);
        const auto world = sz_game_Minecraft::instance(mapped).world();
        const auto name = player.name().value_or("?");
        report.say("player \"" + name + "\" " + sz_probe_hex(player.ref.address) + ", world "
                   + sz_probe_hex(world.ref.address));

        // A young object too: players and worlds are old, and young GCs do not move them.
        const auto value_of = runtime.find_method(player.health_entry().value().klass, "valueOf",
                                                  "(F)Ljava/lang/Float;", true);
        const sz_jvm_Value argument = 7.5F;
        report.say("make Float.valueOf(7.5)");
        const auto fresh = std::get<sz_jvm_ObjectRef>(
                sz_jvm_call(runtime, session.stub, session.thread, value_of, {}, {&argument, 1}));

        report.say("take global handles to the player, the world and the Float "
                   + sz_probe_hex(fresh.address));
        sz_jvm_Global held_player = player.keep(session.vm);
        sz_jvm_Global held_world = world.keep(session.vm);
        sz_jvm_Global held_float(runtime, session.stub, session.vm, fresh);
        report.check("handles resolve now", held_player.get().address == player.ref.address
                                                    && held_world.get().address == world.ref.address
                                                    && held_float.get().address == fresh.address);

        report.say("start a second thread reading through the same runtime");
        sz_probe_SecondThread second(runtime, session, held_player);
        sz_probe_watch_handles(report, runtime, mapped, held_player, held_world, held_float);

        const sz_game_LocalPlayer through_handle{&mapped, held_player};
        report.check("player through the handle: \"" + through_handle.name().value_or("?")
                             + "\", health " + std::to_string(through_handle.get_health()),
                     through_handle.name().value_or("?") == name);

        second.stop();
        report.check("second thread: " + std::to_string(second.reads.load()) + " reads, "
                             + std::to_string(second.errors.load()) + " errors",
                     second.reads > 0 && second.errors == 0);

        report.say("release the handles");
        held_player.reset();
        held_world.reset();
        held_float.reset();
        report.check("released handles are empty", !held_player && !held_world && !held_float);
    } catch (const std::exception& error) {
        report.fail(error.what());
    }
}
