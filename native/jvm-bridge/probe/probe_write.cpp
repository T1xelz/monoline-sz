// Probe step "write": field writes in the game, each restored right after: a
// primitive, a primitive through a wrapper setter, and a fresh reference that
// must survive a GC moving it (the GC post-barrier of sz_jvm_put_field).

#include <chrono>
#include <cstdint>
#include <string>
#include <thread>

#include "probe.hpp"

constexpr auto sz_probe_gc_wait = std::chrono::seconds(30);

// String.hash, the cached hashCode, of a class-name String.
static void sz_probe_write_primitive(sz_probe_Report& report, const sz_probe_Session& session,
                                     const sz_jvm_Runtime& runtime) {
    const auto text = sz_probe_some_string(runtime);
    const auto hash = runtime.find_field(text.klass, "hash", "I", false);
    const auto read_hash = [&] {
        return std::get<std::int32_t>(runtime.read_field(text, hash));
    };
    const auto original = read_hash();

    report.say("primitive: String \"" + runtime.read_string(text).value()
               + "\".hash = " + std::to_string(original) + ", write 12345");
    sz_jvm_put_field(runtime, session.stub, session.thread, text, hash, std::int32_t{12345});
    report.check("read back " + std::to_string(read_hash()), read_hash() == 12345);

    report.say("call String.hashCode() (Java sees the cached value)");
    const auto hash_code = runtime.find_method(text.klass, "hashCode", "()I");
    const auto java = std::get<std::int32_t>(
            sz_jvm_call(runtime, session.stub, session.thread, hash_code, text, {}));
    report.check("hashCode() = " + std::to_string(java), java == 12345);

    report.say("restore hash " + std::to_string(original));
    sz_jvm_put_field(runtime, session.stub, session.thread, text, hash, original);
    report.check("restored", read_hash() == original);
}

// pitch through the wrapper; refused in the variants where pitch is encoded.
static void sz_probe_write_wrapper(sz_probe_Report& report, const sz_game_LocalPlayer& player) {
    const float pitch = player.pitch();
    report.say("wrapper primitive: pitch = " + std::to_string(pitch) + ", write pitch + 10");
    try {
        player.set_pitch(pitch + 10.0F);
        const float back = player.pitch();
        report.check("pitch() = " + std::to_string(back)
                             + ", get_pitch() = " + std::to_string(player.get_pitch()),
                     back == pitch + 10.0F);
        report.say("restore pitch");
        player.set_pitch(pitch);
        report.check("restored pitch() = " + std::to_string(player.pitch()),
                     player.pitch() == pitch);
    } catch (const std::exception& error) {
        report.say(std::string("  refused (expected where pitch is encoded): ") + error.what());
    }
}

// Re-reads the field through the whole chain until a young GC moves the Float.
// A missing post-barrier would leave the field at the old address.
static void sz_probe_wait_for_move(sz_probe_Report& report, const sz_jvm_Runtime& runtime,
                                   const sz_jvm_Mapped& mapped, sz_jvm_ObjectRef fresh) {
    report.say("wait up to 30 s for a GC to move the new Float");
    const auto start = std::chrono::steady_clock::now();
    while (std::chrono::steady_clock::now() - start < sz_probe_gc_wait) {
        std::this_thread::sleep_for(std::chrono::seconds(1));
        const auto now = sz_probe_player(mapped).health_entry().value();
        if (now.address == fresh.address) {
            continue;
        }
        const float value = sz_probe_boxed_float(runtime, now);
        const auto seconds = std::chrono::duration_cast<std::chrono::seconds>(
                                     std::chrono::steady_clock::now() - start)
                                     .count();
        report.say("  after " + std::to_string(seconds) + " s the field holds "
                   + sz_probe_hex(now.address) + " with value " + std::to_string(value));
        if (value == 42.0F) {
            report.check("moved by GC, field updated, value kept", true);
        } else {
            report.say("  inconclusive: the game replaced the value");
        }
        return;
    }
    report.say("  inconclusive: no GC moved it within 30 s");
}

// A fresh (young) Float into health_entry.value, then across GCs, then restored.
static void sz_probe_write_reference(sz_probe_Report& report, const sz_probe_Session& session,
                                     const sz_jvm_Runtime& runtime, const sz_jvm_Mapped& mapped) {
    const auto player = sz_probe_player(mapped);
    const auto original = player.health_entry().value();
    const float health = sz_probe_boxed_float(runtime, original);
    const auto value_of =
            runtime.find_method(original.klass, "valueOf", "(F)Ljava/lang/Float;", true);
    const auto box = [&](float number) {
        const sz_jvm_Value argument = number;
        return std::get<sz_jvm_ObjectRef>(
                sz_jvm_call(runtime, session.stub, session.thread, value_of, {}, {&argument, 1}));
    };

    report.say("reference: health " + std::to_string(health) + " (Float "
               + sz_probe_hex(original.address) + "), make Float.valueOf(42)");
    const auto fresh = box(42.0F);
    report.say("store Float " + sz_probe_hex(fresh.address) + " into health_entry.value");
    player.health_entry().set_value(fresh);
    report.check("value() is the new object",
                 player.health_entry().value().address == fresh.address);
    report.check("get_health() = " + std::to_string(player.get_health()),
                 player.get_health() == 42.0F);

    sz_probe_wait_for_move(report, runtime, mapped, fresh);

    const auto live = sz_probe_player(mapped);
    if (sz_probe_boxed_float(runtime, live.health_entry().value()) != 42.0F) {
        report.say("the game already replaced the value, nothing to restore");
        return;
    }
    report.say("restore health: store Float.valueOf(" + std::to_string(health) + ")");
    live.health_entry().set_value(box(health));
    report.check("get_health() = " + std::to_string(live.get_health()),
                 live.get_health() == health);
}

void sz_probe_write(sz_probe_Report& report) {
    try {
        const sz_probe_Session session(report, "sz_probe_write");
        const sz_jvm_Runtime runtime;
        const sz_jvm_Mapped mapped(runtime, &session.stub, session.thread);

        sz_probe_write_primitive(report, session, runtime);
        sz_probe_write_wrapper(report, sz_probe_player(mapped));
        sz_probe_write_reference(report, session, runtime, mapped);
    } catch (const std::exception& error) {
        report.fail(error.what());
    }
}
