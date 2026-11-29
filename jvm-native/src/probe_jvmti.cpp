// Probe step "jvmti": is a JVMTI env reachable and its function table intact
// (not scrambled like JNI)? If so, redefine OUR OWN class P2 with
// RedefineClasses -- the correct, deopt-aware way to change a loaded class.
// No game class is touched. Every action is logged before it runs.

#include "sz/jvm_attach.hpp"
#include "sz/jvm_bridge.hpp"

#include <Windows.h>

#include <cstdint>
#include <ostream>
#include <sstream>
#include <string>
#include <variant>


// public final class P2 { public static int v() { return 10; } }  (javap-verified)
constexpr std::uint8_t sz_jvmti_probe_kP2_10[] = {
    0xCA,0xFE,0xBA,0xBE,0x00,0x00,0x00,0x34,0x00,0x08,0x07,0x00,0x02,0x01,0x00,0x02,
    0x50,0x32,0x07,0x00,0x04,0x01,0x00,0x10,0x6A,0x61,0x76,0x61,0x2F,0x6C,0x61,0x6E,
    0x67,0x2F,0x4F,0x62,0x6A,0x65,0x63,0x74,0x01,0x00,0x01,0x76,0x01,0x00,0x03,0x28,
    0x29,0x49,0x01,0x00,0x04,0x43,0x6F,0x64,0x65,0x00,0x31,0x00,0x01,0x00,0x03,0x00,
    0x00,0x00,0x00,0x00,0x01,0x00,0x09,0x00,0x05,0x00,0x06,0x00,0x01,0x00,0x07,0x00,
    0x00,0x00,0x0F,0x00,0x02,0x00,0x00,0x00,0x00,0x00,0x03,0x10,0x0A,0xAC,0x00,0x00,
    0x00,0x00,0x00,0x00,
};
// Same class, v() returns 20 (byte 92 is 0x14 instead of 0x0A).
constexpr std::uint8_t sz_jvmti_probe_kP2_20[] = {
    0xCA,0xFE,0xBA,0xBE,0x00,0x00,0x00,0x34,0x00,0x08,0x07,0x00,0x02,0x01,0x00,0x02,
    0x50,0x32,0x07,0x00,0x04,0x01,0x00,0x10,0x6A,0x61,0x76,0x61,0x2F,0x6C,0x61,0x6E,
    0x67,0x2F,0x4F,0x62,0x6A,0x65,0x63,0x74,0x01,0x00,0x01,0x76,0x01,0x00,0x03,0x28,
    0x29,0x49,0x01,0x00,0x04,0x43,0x6F,0x64,0x65,0x00,0x31,0x00,0x01,0x00,0x03,0x00,
    0x00,0x00,0x00,0x00,0x01,0x00,0x09,0x00,0x05,0x00,0x06,0x00,0x01,0x00,0x07,0x00,
    0x00,0x00,0x0F,0x00,0x02,0x00,0x00,0x00,0x00,0x00,0x03,0x10,0x14,0xAC,0x00,0x00,
    0x00,0x00,0x00,0x00,
};

// One-based JVMTI Function Index values; the C table starts at reserved1, slot zero.
enum { sz_jvmti_probe_kRedefineClasses = 87, sz_jvmti_probe_kGetVersionNumber = 88, sz_jvmti_probe_kGetCapabilities = 89,
       sz_jvmti_probe_kGetPotentialCapabilities = 140, sz_jvmti_probe_kAddCapabilities = 142 };

// jvmtiClassDefinition on win64: jclass, jint (+pad), const unsigned char*.
struct sz_jvmti_probe_ClassDefinition {
    const void* klass;
    std::int32_t class_byte_count;
    std::int32_t pad_;
    const std::uint8_t* class_bytes;
};

using sz_jvmti_probe_Fn1 = std::int32_t (*)(void*, void*);
using sz_jvmti_probe_FnRedef = std::int32_t (*)(void*, std::int32_t, const void*);

std::string sz_jvmti_probe_hex(std::uintptr_t v) {
    std::ostringstream o;
    o << "0x" << std::hex << v;
    return o.str();
}

void* sz_jvmti_probe_table_fn(void* jvmti, int index) {
    return reinterpret_cast<void*>(reinterpret_cast<void**>(*reinterpret_cast<void**>(jvmti))[index - 1]);
}

bool sz_jvmti_probe_in_jvm(std::uintptr_t a) {
    HMODULE m{};
    return GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS
                              | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                              reinterpret_cast<LPCWSTR>(a), &m)
           && m == GetModuleHandleW(L"jvm.dll");
}


void sz_jvm_probe_jvmti(std::ostream& log) {
    const auto say = [&log](const std::string& s) { log << s << std::endl; };
    const auto vm = sz_jvm_find_java_vm();
    const auto stub = sz_jvm_find_call_stub();
    const auto thread = sz_jvm_attach_current_thread(vm, "sz_jvm_probe_jvmti");
    say("attached");
    int ok = 0, wrong = 0;
    try {
        // --- gate: get a jvmtiEnv and prove its table is callable ---
        const auto invoke_table = *reinterpret_cast<std::uintptr_t*>(vm.main_vm);
        const auto get_env = *reinterpret_cast<std::uintptr_t*>(invoke_table + 8 * 6);  // JNI GetEnv
        say("GetEnv function at " + sz_jvmti_probe_hex(get_env));
        using GetEnvFn = std::int32_t (*)(void*, void**, std::int32_t);
        constexpr std::uint32_t jvmti_versions[] = {0x30090000, 0x30010200, 0x30010100, 0x30010000};
        void* jvmti = nullptr;
        std::int32_t rc = -1;
        std::uint32_t found_version = 0;
        for (const auto version : jvmti_versions) {
            jvmti = nullptr;
            say("GetEnv(JVMTI version " + sz_jvmti_probe_hex(version) + ")");
            rc = reinterpret_cast<GetEnvFn>(get_env)(
                reinterpret_cast<void*>(vm.main_vm), &jvmti, static_cast<std::int32_t>(version));
            say("  rc=" + std::to_string(rc) + ", jvmtiEnv=" + sz_jvmti_probe_hex(reinterpret_cast<std::uintptr_t>(jvmti)));
            if (rc == 0 && jvmti) {
                found_version = version;
                break;
            }
        }
        if (found_version != 0) say("  found JVMTI version " + sz_jvmti_probe_hex(found_version));
        if (rc != 0 || !jvmti) throw std::runtime_error("no JVMTI env (GetEnv failed)");

        const auto ver_fn = reinterpret_cast<std::uintptr_t>(sz_jvmti_probe_table_fn(jvmti, sz_jvmti_probe_kGetVersionNumber));
        say("  GetVersionNumber at " + sz_jvmti_probe_hex(ver_fn) + (sz_jvmti_probe_in_jvm(ver_fn) ? " (in jvm.dll)" : " (OUTSIDE jvm.dll!)"));
        std::int32_t version = 0;
        const auto vr = reinterpret_cast<sz_jvmti_probe_Fn1>(ver_fn)(jvmti, &version);
        // A sane JVMTI version (0x30010xxx) means the table is NOT scrambled.
        const bool table_ok = vr == 0 && (static_cast<std::uint32_t>(version) & 0xFFFF0000u) == 0x30010000u;
        say(std::string(table_ok ? "  ok: " : "  WRONG: ") + "GetVersionNumber rc=" + std::to_string(vr)
            + ", version=" + sz_jvmti_probe_hex(static_cast<std::uint32_t>(version)));
        table_ok ? ++ok : ++wrong;
        if (!table_ok) throw std::runtime_error("JVMTI table scrambled or unusable; stop before redefine");

        // Capabilities: 16-byte struct, can_redefine_classes = word0 bit9, can_retransform = word1 bit5.
        std::uint32_t potential[4] = {0};
        reinterpret_cast<sz_jvmti_probe_Fn1>(sz_jvmti_probe_table_fn(jvmti, sz_jvmti_probe_kGetPotentialCapabilities))(jvmti, potential);
        const bool can_redef = (potential[0] & 0x200u) != 0, can_retr = (potential[1] & 0x20u) != 0;
        say(std::string("potential caps: redefine=") + (can_redef ? "yes" : "NO")
            + ", retransform=" + (can_retr ? "yes" : "NO"));

        std::uint32_t want[4] = {0};
        want[0] |= 0x200u;      // can_redefine_classes
        want[1] |= 0x20u;       // can_retransform_classes
        const auto ar = reinterpret_cast<sz_jvmti_probe_Fn1>(sz_jvmti_probe_table_fn(jvmti, sz_jvmti_probe_kAddCapabilities))(jvmti, want);
        std::uint32_t have[4] = {0};
        reinterpret_cast<sz_jvmti_probe_Fn1>(sz_jvmti_probe_table_fn(jvmti, sz_jvmti_probe_kGetCapabilities))(jvmti, have);
        const bool caps_ok = ar == 0 && (have[0] & 0x200u);
        say(std::string(caps_ok ? "  ok: " : "  WRONG: ") + "AddCapabilities rc=" + std::to_string(ar)
            + ", have redefine=" + ((have[0] & 0x200u) ? "yes" : "no")
            + ", retransform=" + ((have[1] & 0x20u) ? "yes" : "no"));
        caps_ok ? ++ok : ++wrong;
        if (!caps_ok) throw std::runtime_error("cannot acquire can_redefine_classes");

        // --- payload: RedefineClasses on our own normal class P2 ---
        sz_jvm_Runtime runtime;
        const auto& L = runtime.layout();
        const auto loader = runtime.system_loader();
        std::uintptr_t klass = 0;
        say("define class P2 (static v() returns 10)");
        try {
            const auto array = sz_jvm_make_byte_array(runtime, stub, thread, sz_jvmti_probe_kP2_10, sizeof(sz_jvmti_probe_kP2_10));
            const auto unsafe = std::get<sz_jvm_ObjectRef>(
                runtime.read_static("org.lwjgl.system.MemoryUtil", "UNSAFE", "Lsun/misc/Unsafe;"));
            const auto define = runtime.find_method(
                unsafe.klass, "defineClass",
                "(Ljava/lang/String;[BIILjava/lang/ClassLoader;Ljava/security/ProtectionDomain;)Ljava/lang/Class;", false);
            const sz_jvm_Value args[] = {sz_jvm_Value{}, array, std::int32_t{0},
                                         std::int32_t{static_cast<std::int32_t>(sizeof(sz_jvmti_probe_kP2_10))}, loader, sz_jvm_Value{}};
            const auto cls = std::get<sz_jvm_ObjectRef>(sz_jvm_call(runtime, stub, thread, define, unsafe, args, false));
            klass = *reinterpret_cast<std::uintptr_t*>(cls.address + L.mirror_klass);
        } catch (const sz_jvm_JavaException& e) {
            // A previous run already defined P2: reuse it.
            say(std::string("  defineClass threw (") + e.class_name + "); reusing existing P2");
            runtime.refresh();
            klass = runtime.find_class("P2").address;
        }
        say("  P2 Klass " + sz_jvmti_probe_hex(klass));

        const auto v = runtime.find_method(klass, "v", "()I", true);
        const auto before = std::get<std::int32_t>(sz_jvm_call(runtime, stub, thread, v, {}, {}));
        say("P2.v() before redefine = " + std::to_string(before));

        // jclass = a fabricated local handle: a word holding the full Class oop address.
        std::uintptr_t slot = *reinterpret_cast<std::uintptr_t*>(klass + L.klass_mirror);
        sz_jvmti_probe_ClassDefinition def{&slot, static_cast<std::int32_t>(sizeof(sz_jvmti_probe_kP2_20)), 0, sz_jvmti_probe_kP2_20};
        say("RedefineClasses(P2 -> v() returns 20)");
        const auto rr = reinterpret_cast<sz_jvmti_probe_FnRedef>(sz_jvmti_probe_table_fn(jvmti, sz_jvmti_probe_kRedefineClasses))(jvmti, 1, &def);
        say("  RedefineClasses rc=" + std::to_string(rr));
        if (rr != 0) throw std::runtime_error("RedefineClasses failed rc=" + std::to_string(rr));

        // Re-resolve v() (its Method* may be new after redefine) and call.
        const auto v2 = runtime.find_method(klass, "v", "()I", true);
        const auto after = std::get<std::int32_t>(sz_jvm_call(runtime, stub, thread, v2, {}, {}));
        say(std::string(after == 20 ? "  ok: " : "  WRONG: ") + "P2.v() after redefine = " + std::to_string(after));
        after == 20 ? ++ok : ++wrong;
    } catch (const std::exception& e) {
        say(std::string("error: ") + e.what());
        ++wrong;
    }
    sz_jvm_detach_current_thread(vm);
    say("detached; " + std::to_string(ok) + " ok, " + std::to_string(wrong) + " wrong");
}
