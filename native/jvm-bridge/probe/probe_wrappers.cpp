// Probe step "wrappers": game values through the generated game.hpp, and the
// variant of every mapped class family.

#include <optional>
#include <sstream>
#include <string>
#include <type_traits>

#include "probe.hpp"

static std::string sz_probe_text(const std::optional<std::string>& value) {
    return value ? '"' + *value + '"' : "null";
}

static std::string sz_probe_text(const sz_jvm_ObjectRef& value) {
    return value ? "object " + sz_probe_hex(value.address) : "null";
}

static std::string sz_probe_text(const sz_jvm_MappedObject& value) {
    return sz_probe_text(value.ref);
}

template <class T>
    requires(!std::is_base_of_v<sz_jvm_MappedObject, T>)
static std::string sz_probe_text(const T& value) {
    std::ostringstream out;
    out << value;
    return out.str();
}

// Runs one read, logging its label first, then the value or the error.
template <class Read>
static auto sz_probe_read(sz_probe_Report& report, const std::string& label, const Read& read)
        -> std::optional<decltype(read())> {
    report.say(label + " ...");
    try {
        const auto value = read();
        report.say("  " + label + " = " + sz_probe_text(value));
        return value;
    } catch (const std::exception& error) {
        report.fail(label + ": " + error.what());
        return std::nullopt;
    }
}

static void sz_probe_read_player(sz_probe_Report& report, const sz_jvm_Runtime& runtime,
                                 const sz_game_LocalPlayer& player) {
    sz_probe_read(report, "player.name", [&] { return player.name(); });
    sz_probe_read(report, "player.get_name()", [&] { return player.get_name(); });
    sz_probe_read(report, "player.get_health()", [&] { return player.get_health(); });
    sz_probe_read(report, "player.health_entry.value (boxed)",
                  [&] { return sz_probe_boxed_float(runtime, player.health_entry().value()); });
    sz_probe_read(report, "player.x", [&] { return player.x(); });
    sz_probe_read(report, "player.y", [&] { return player.y(); });
    sz_probe_read(report, "player.z", [&] { return player.z(); });
    sz_probe_read(report, "player.pitch", [&] { return player.pitch(); });
    sz_probe_read(report, "player.get_pitch()", [&] { return player.get_pitch(); });
    sz_probe_read(report, "player.yaw", [&] { return player.yaw(); });
    sz_probe_read(report, "player.get_yaw()", [&] { return player.get_yaw(); });
}

static void sz_probe_read_world(sz_probe_Report& report, const sz_jvm_Runtime& runtime,
                                const sz_jvm_Mapped& mapped, const sz_game_WorldClient& world) {
    const auto list = sz_probe_read(report, "world.players", [&] { return world.players(); });
    if (!list || !*list) {
        return;
    }
    sz_probe_read(report, "world.players names", [&] {
        std::string names;
        for (const auto& item : runtime.read_collection(*list)) {
            const sz_game_EntityPlayer player{&mapped, sz_jvm_object_of(item)};
            names += sz_probe_text(player.name()) + " ";
        }
        return names;
    });
}

void sz_probe_wrappers(sz_probe_Report& report) {
    try {
        const sz_probe_Session session(report, "sz_probe_wrappers");
        const sz_jvm_Runtime runtime;
        const sz_jvm_Mapped mapped(runtime, &session.stub, session.thread);

        for (const auto* mapped_class : sz_mappings_classes) {
            const auto label =
                    std::string("variant ") + mapped_class->key + " (" + mapped_class->name + ")";
            sz_probe_read(report, label, [&] { return mapped.variant(*mapped_class); });
        }

        const auto minecraft = sz_probe_read(report, "Minecraft.instance",
                                             [&] { return sz_game_Minecraft::instance(mapped); });
        if (minecraft && *minecraft) {
            const auto player =
                    sz_probe_read(report, "Minecraft.player", [&] { return minecraft->player(); });
            sz_probe_read(report, "Minecraft.get_player()",
                          [&] { return minecraft->get_player(); });
            if (player && *player) {
                sz_probe_read_player(report, runtime, *player);
            }

            const auto world =
                    sz_probe_read(report, "Minecraft.world", [&] { return minecraft->world(); });
            sz_probe_read(report, "Minecraft.get_world()", [&] { return minecraft->get_world(); });
            if (world && *world) {
                sz_probe_read_world(report, runtime, mapped, *world);
            }
        }

        sz_probe_read(report, "ProjectionStack.current.m00",
                      [&] { return sz_game_ProjectionStack::current(mapped).m00(); });
        sz_probe_read(report, "ModelViewStack.current.m00",
                      [&] { return sz_game_ModelViewStack::current(mapped).m00(); });
        sz_probe_read(report, "ViewCapture.view_projection.m00",
                      [&] { return sz_game_ViewCapture::view_projection(mapped).m00(); });
    } catch (const std::exception& error) {
        report.fail(error.what());
    }
}
