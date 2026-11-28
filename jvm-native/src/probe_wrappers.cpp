// Probe step "wrappers": reads game values through the generated sz_game.hpp.
// Each read is logged before it runs, so a crash names it.

#include <sz_game.hpp>

#include <cstdint>
#include <functional>
#include <optional>
#include <ostream>
#include <sstream>
#include <string>
#include <type_traits>

namespace {

std::string text(const std::optional<std::string>& v) { return v ? '"' + *v + '"' : "null"; }
std::string text(const sz_jvm_ObjectRef& v) {
    std::ostringstream out;
    if (v) out << "object 0x" << std::hex << v.address; else out << "null";
    return out.str();
}
std::string text(const sz_jvm_MappedObject& v) { return text(v.ref); }
template <class T> requires (!std::is_base_of_v<sz_jvm_MappedObject, T>)
std::string text(const T& v) { std::ostringstream out; out << v; return out.str(); }

}  // namespace

void sz_jvm_probe_wrappers(std::ostream& log) {
    using namespace sz::game;
    const auto say = [&log](const std::string& line) { log << line << std::endl; };
    const auto vm = sz_jvm_find_java_vm();
    const auto stub = sz_jvm_find_call_stub();
    const auto thread = sz_jvm_attach_current_thread(vm, "sz_jvm_probe_wrappers");
    say("attached");
    // Runs one read; logs the label first, then the value or the error.
    const auto show = [&](const std::string& label, const auto& read) {
        say(label + " ...");
        try {
            const auto value = read();
            say("  " + label + " = " + text(value));
            return std::optional<decltype(read())>{value};
        } catch (const std::exception& error) {
            say("  " + label + " FAILED: " + error.what());
            return std::optional<decltype(read())>{};
        }
    };
    try {
        sz_jvm_Runtime runtime;
        sz_jvm_Mapped m(runtime, &stub, thread);
        for (const auto* c : sz::mappings::classes::all) {
            show(std::string("variant ") + c->key + " (" + c->name + ")", [&] { return m.variant(*c); });
        }

        const auto mc = show("Minecraft.instance", [&] { return Minecraft::instance(m); });
        if (mc && *mc) {
            const auto player = show("Minecraft.player", [&] { return mc->player(); });
            show("Minecraft.getPlayer()", [&] { return mc->getPlayer(); });
            if (player && *player) {
                show("player.name", [&] { return player->name(); });
                show("player.getName()", [&] { return player->getName(); });
                show("player.getHealth()", [&] { return player->getHealth(); });
                show("player.healthEntry.value (boxed)", [&] {
                    const auto boxed = player->healthEntry().value();
                    return std::get<float>(runtime.read_field(boxed, "value", "F"));  // java.lang.Float
                });
                show("player.x", [&] { return player->x(); });
                show("player.y", [&] { return player->y(); });
                show("player.z", [&] { return player->z(); });
                show("player.pitch", [&] { return player->pitch(); });
                show("player.getPitch()", [&] { return player->getPitch(); });
                show("player.yaw", [&] { return player->yaw(); });
                show("player.getYaw()", [&] { return player->getYaw(); });
            }
            const auto world = show("Minecraft.world", [&] { return mc->world(); });
            show("Minecraft.getWorld()", [&] { return mc->getWorld(); });
            if (world && *world) {
                const auto list = show("world.players", [&] { return world->players(); });
                if (list && *list) {
                    show("world.players names", [&] {
                        std::string names;
                        for (const auto& item : runtime.read_collection(*list)) {
                            const EntityPlayer p{&m, sz_jvm_object_of(item)};
                            names += text(p.name()) + " ";
                        }
                        return names;
                    });
                }
            }
        }
        show("ProjectionStack.current.m00", [&] { return ProjectionStack::current(m).m00(); });
        show("ModelViewStack.current.m00", [&] { return ModelViewStack::current(m).m00(); });
        show("ViewCapture.viewProjection.m00", [&] { return ViewCapture::viewProjection(m).m00(); });
    } catch (const std::exception& error) {
        say(std::string("error: ") + error.what());
    }
    sz_jvm_detach_current_thread(vm);
    say("detached");
}
