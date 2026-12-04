// Probe step "write2": an encoded field through its inverse codec (pitch), and
// array element writes on fresh arrays made through Java, not game state.

#include <cstdint>
#include <functional>
#include <string>

#include "probe.hpp"

static void sz_probe_expect_refusal(sz_probe_Report& report, const std::string& what,
                                    const std::function<void()>& action) {
    report.say(what);
    try {
        action();
        report.check("was not refused", false);
    } catch (const std::exception& error) {
        report.check(std::string("refused: ") + error.what(), true);
    }
}

// pitch through the wrapper: encoded in most LivingBase variants.
static void sz_probe_write_encoded(sz_probe_Report& report, const sz_jvm_Mapped& mapped,
                                   const sz_game_LocalPlayer& player) {
    const auto variant = mapped.variant(sz_mappings_class_LivingBase);
    const auto* path = sz_mappings_path_for(sz_mappings_field_LivingBase_pitch, variant);
    const bool encoded =
            path != nullptr
            && path->ops[path->op_count - 1].kind == sz_mappings_OpKind::get_encoded_field;

    const float pitch = player.pitch();
    const float target = pitch + 10.0F;
    report.say("pitch = " + std::to_string(pitch) + " (LivingBase variant "
               + std::to_string(variant) + (encoded ? ", encoded" : ", plain") + "), write "
               + std::to_string(target));
    player.set_pitch(target);
    const float field = player.pitch();
    const float method = player.get_pitch();
    report.check("pitch() = " + std::to_string(field) + ", get_pitch() = " + std::to_string(method),
                 field == target && method == target);

    report.say("restore pitch " + std::to_string(pitch));
    player.set_pitch(pitch);
    report.check("restored pitch() = " + std::to_string(player.pitch()), player.pitch() == pitch);
}

// A fresh char[] from String.toCharArray(): in-bounds writes land, out-of-bounds are refused.
static void sz_probe_write_chars(sz_probe_Report& report, const sz_probe_Session& session,
                                 const sz_jvm_Runtime& runtime, sz_jvm_ObjectRef text) {
    const auto content = runtime.read_string(text).value();
    report.say("make char[] via \"" + content + "\".toCharArray()");
    const auto to_chars = runtime.find_method(text.klass, "toCharArray", "()[C");
    const auto chars = std::get<sz_jvm_ObjectRef>(
            sz_jvm_call(runtime, session.stub, session.thread, to_chars, text, {}));
    const auto length = static_cast<std::int32_t>(runtime.read_array(chars).size());
    const auto put = [&](std::int32_t index) {
        sz_jvm_put_element(runtime, session.stub, session.thread, chars, index, u'Z');
    };

    report.say("write chars[1] = 'Z' into " + sz_probe_hex(chars.address) + " (length "
               + std::to_string(length) + ")");
    put(1);
    const auto back = runtime.read_array(chars);
    const auto second = std::get<char16_t>(back[1]);
    report.check("chars[1] = " + std::to_string(static_cast<unsigned>(second))
                         + ", chars[0] unchanged",
                 second == u'Z' && std::get<char16_t>(back[0]) == content[0]);

    sz_probe_expect_refusal(report, "write chars[" + std::to_string(length) + "] (out of bounds)",
                            [&] { put(length); });
    sz_probe_expect_refusal(report, "write chars[-1] (out of bounds)", [&] { put(-1); });
}

// A fresh Object[] copy of the world's player list: a reference, null, and a
// wrong element type (a Float into a Field[]).
static void sz_probe_write_references(sz_probe_Report& report, const sz_probe_Session& session,
                                      const sz_jvm_Runtime& runtime, const sz_jvm_Mapped& mapped,
                                      sz_jvm_ObjectRef text) {
    const auto call = [&](const sz_jvm_Method& method, sz_jvm_ObjectRef receiver,
                          std::span<const sz_jvm_Value> arguments = {}) {
        return std::get<sz_jvm_ObjectRef>(
                sz_jvm_call(runtime, session.stub, session.thread, method, receiver, arguments));
    };
    const auto put = [&](sz_jvm_ObjectRef array, const sz_jvm_Value& value) {
        sz_jvm_put_element(runtime, session.stub, session.thread, array, 0, value);
    };

    const auto list = sz_game_Minecraft::instance(mapped).world().players();
    report.say("make Object[] via players.toArray()");
    const auto items =
            call(runtime.find_method(list.klass, "toArray", "()[Ljava/lang/Object;", false), list);

    const auto boxed_class = sz_probe_player(mapped).health_entry().value().klass;
    const auto value_of = runtime.find_method(boxed_class, "valueOf", "(F)Ljava/lang/Float;", true);
    const sz_jvm_Value argument = 3.25F;
    const auto fresh = call(value_of, {}, {&argument, 1});

    report.say("write items[0] = Float(3.25) " + sz_probe_hex(fresh.address) + " into "
               + sz_probe_hex(items.address));
    put(items, fresh);
    const auto back = std::get<sz_jvm_ObjectRef>(runtime.read_array(items)[0]);
    const float value = sz_probe_boxed_float(runtime, back);
    report.check("items[0] is the Float, value " + std::to_string(value),
                 back.address == fresh.address && value == 3.25F);

    report.say("write items[0] = null");
    put(items, sz_jvm_Value{});
    report.check("items[0] is null", !std::get_if<sz_jvm_ObjectRef>(&runtime.read_array(items)[0]));

    const auto mirror = runtime.object(
            *reinterpret_cast<const std::uintptr_t*>(text.klass + runtime.layout().klass_mirror));
    report.say("make Field[] via String.class.getDeclaredFields()");
    const auto get_fields =
            runtime.find_method(mirror.klass, "getDeclaredFields", "()[Ljava/lang/reflect/Field;");
    const auto fields = call(get_fields, mirror);
    sz_probe_expect_refusal(report, "write fields[0] = Float (wrong element type)",
                            [&] { put(fields, call(value_of, {}, {&argument, 1})); });
}

void sz_probe_write2(sz_probe_Report& report) {
    try {
        const sz_probe_Session session(report, "sz_probe_write2");
        const sz_jvm_Runtime runtime;
        const sz_jvm_Mapped mapped(runtime, &session.stub, session.thread);
        const auto text = sz_probe_some_string(runtime);

        sz_probe_write_encoded(report, mapped, sz_probe_player(mapped));
        sz_probe_write_chars(report, session, runtime, text);
        sz_probe_write_references(report, session, runtime, mapped, text);
    } catch (const std::exception& error) {
        report.fail(error.what());
    }
}
