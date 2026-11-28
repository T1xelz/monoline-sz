// Probe step "write2": an encoded field through its inverse codec (pitch),
// and array element writes on fresh arrays made through Java (not game state).
// Every action is logged before it runs.

#include <sz_game.hpp>

#include <cmath>
#include <cstdint>
#include <ostream>
#include <sstream>
#include <string>

namespace {

std::string hex(std::uintptr_t value) {
    std::ostringstream out;
    out << "0x" << std::hex << value;
    return out.str();
}

}  // namespace

void sz_jvm_probe_write2(std::ostream& log) {
    using namespace sz::game;
    const auto say = [&log](const std::string& line) { log << line << std::endl; };
    const auto vm = sz_jvm_find_java_vm();
    const auto stub = sz_jvm_find_call_stub();
    const auto thread = sz_jvm_attach_current_thread(vm, "sz_jvm_probe_write2");
    say("attached");
    int ok = 0, wrong = 0;
    const auto check = [&](const std::string& what, bool good) {
        say(std::string(good ? "  ok: " : "  WRONG: ") + what);
        good ? ++ok : ++wrong;
    };
    const auto expect_refusal = [&](const std::string& what, const auto& action) {
        say(what);
        try {
            action();
            check("was not refused", false);
        } catch (const std::exception& error) {
            check(std::string("refused: ") + error.what(), true);
        }
    };
    try {
        sz_jvm_Runtime runtime;
        sz_jvm_Mapped m(runtime, &stub, thread);
        const auto player = Minecraft::instance(m).player();
        if (!player) throw std::runtime_error("no player: load the probe in a world");

        // 1. pitch through the wrapper: encoded in most LivingBase variants.
        {
            const auto variant = m.variant(sz::mappings::classes::LivingBase);
            const auto* path = sz::mappings::pathFor(sz::mappings::fields::LivingBase_pitch, variant);
            const bool encoded = path && path->ops[path->opCount - 1].kind == sz::mappings::OpKind::GetEncodedField;
            const float pitch = player.pitch();
            const float target = pitch + 10.0f;
            say("pitch = " + std::to_string(pitch) + " (LivingBase variant " + std::to_string(variant)
                + (encoded ? ", encoded" : ", plain") + "), write " + std::to_string(target));
            player.set_pitch(target);
            const float field = player.pitch(), method = player.getPitch();
            check("pitch() = " + std::to_string(field) + ", getPitch() = " + std::to_string(method),
                  field == target && method == target);
            say("restore pitch " + std::to_string(pitch));
            player.set_pitch(pitch);
            check("restored pitch() = " + std::to_string(player.pitch()), player.pitch() == pitch);
        }

        const auto& L = runtime.layout();
        const auto mirror_of = [&](std::uintptr_t klass) {
            return runtime.object(*reinterpret_cast<const std::uintptr_t*>(klass + L.klass_mirror));
        };
        // A class-name String: its object is reachable directly (read_field would decode it).
        const auto text = runtime.object(static_cast<std::uintptr_t>(*reinterpret_cast<const std::uint32_t*>(
            mirror_of(runtime.classes().front().address).address + L.mirror_name)) << L.narrow_shift);

        // 2. A primitive array: a fresh char[] from String.toCharArray().
        {
            say("make char[] via \"" + runtime.read_string(text).value() + "\".toCharArray()");
            const auto chars = std::get<sz_jvm_ObjectRef>(sz_jvm_call(
                runtime, stub, thread, runtime.find_method(text.klass, "toCharArray", "()[C"), text, {}));
            const auto length = static_cast<std::int32_t>(runtime.read_array(chars).size());
            say("write chars[1] = 'Z' into " + hex(chars.address) + " (length " + std::to_string(length) + ")");
            sz_jvm_put_element(runtime, stub, thread, chars, 1, u'Z');
            const auto back = runtime.read_array(chars);
            check("chars[1] = " + std::to_string(static_cast<unsigned>(std::get<char16_t>(back[1])))
                  + ", chars[0] unchanged",
                  std::get<char16_t>(back[1]) == u'Z' && std::get<char16_t>(back[0]) == runtime.read_string(text).value()[0]);
            expect_refusal("write chars[" + std::to_string(length) + "] (out of bounds)", [&] {
                sz_jvm_put_element(runtime, stub, thread, chars, length, u'Z');
            });
            expect_refusal("write chars[-1] (out of bounds)", [&] {
                sz_jvm_put_element(runtime, stub, thread, chars, -1, u'Z');
            });
        }

        // 3. A reference array: a fresh Object[] copy of the world's player list.
        {
            const auto list = Minecraft::instance(m).world().players();
            say("make Object[] via players.toArray()");
            const auto to_array = runtime.find_method(list.klass, "toArray", "()[Ljava/lang/Object;", false);
            const auto items = std::get<sz_jvm_ObjectRef>(sz_jvm_call(runtime, stub, thread, to_array, list, {}));
            const auto boxed = player.healthEntry().value();
            const auto value_of = runtime.find_method(boxed.klass, "valueOf", "(F)Ljava/lang/Float;", true);
            const sz_jvm_Value arg = 3.25f;
            const auto fresh = std::get<sz_jvm_ObjectRef>(sz_jvm_call(runtime, stub, thread, value_of, {}, {&arg, 1}));
            say("write items[0] = Float(3.25) " + hex(fresh.address) + " into " + hex(items.address));
            sz_jvm_put_element(runtime, stub, thread, items, 0, fresh);
            const auto back = std::get<sz_jvm_ObjectRef>(runtime.read_array(items)[0]);
            check("items[0] is the Float, value " + std::to_string(std::get<float>(runtime.read_field(back, "value", "F"))),
                  back.address == fresh.address && std::get<float>(runtime.read_field(back, "value", "F")) == 3.25f);
            say("write items[0] = null");
            sz_jvm_put_element(runtime, stub, thread, items, 0, sz_jvm_Value{});
            check("items[0] is null", !std::get_if<sz_jvm_ObjectRef>(&runtime.read_array(items)[0]));

            // The element-type check: a Float does not go into a Field[].
            const auto string_mirror = mirror_of(text.klass);
            say("make Field[] via String.class.getDeclaredFields()");
            const auto fields = std::get<sz_jvm_ObjectRef>(sz_jvm_call(
                runtime, stub, thread,
                runtime.find_method(string_mirror.klass, "getDeclaredFields", "()[Ljava/lang/reflect/Field;"),
                string_mirror, {}));
            expect_refusal("write fields[0] = Float (wrong element type)", [&] {
                const auto another = std::get<sz_jvm_ObjectRef>(
                    sz_jvm_call(runtime, stub, thread, value_of, {}, {&arg, 1}));
                sz_jvm_put_element(runtime, stub, thread, fields, 0, another);
            });
        }
    } catch (const std::exception& error) {
        say(std::string("error: ") + error.what());
        ++wrong;
    }
    sz_jvm_detach_current_thread(vm);
    say("detached; " + std::to_string(ok) + " ok, " + std::to_string(wrong) + " wrong");
}
