// Public attach/detach and typed Java calls on top of sz_jvm_call_raw. See
// sz/jvm_attach.hpp and README.md, «Вызов Java».

#include <Windows.h>

#include <atomic>
#include <cstdint>
#include <cstring>
#include <optional>
#include <stdexcept>
#include <string>
#include <string_view>
#include <type_traits>
#include <utility>
#include <variant>
#include <vector>

#include "sz/jvm_attach.hpp"
#include "sz/jvm_bridge.hpp"

// JNIInvokeInterface_ word indexes (JDK 9 jni.h); this table is not permuted.
constexpr std::size_t vm_attach_slot = 4;
constexpr std::size_t vm_detach_slot = 5;
constexpr std::int32_t jni_version_9 = 0x00090000;

struct sz_jvm_AttachArgs {
    std::int32_t version;
    const char* name;
    void* group;
};

static std::uintptr_t invoke_function(const sz_jvm_JavaVm& vm, std::size_t slot) {
    if (!vm.main_vm) {
        throw std::runtime_error("JavaVM has no main_vm object");
    }
    const auto table = *reinterpret_cast<const std::uintptr_t*>(vm.main_vm);
    return *reinterpret_cast<const std::uintptr_t*>(table + 8 * slot);
}

// One field descriptor starting at `at`; returns the index just past it.
static std::size_t descriptor_end(std::string_view d, std::size_t at) {
    while (at < d.size() && d[at] == '[') {
        ++at;
    }
    if (at >= d.size()) {
        throw std::invalid_argument("malformed method descriptor");
    }
    if (d[at] == 'L') {
        at = d.find(';', at);
        if (at == std::string_view::npos) {
            throw std::invalid_argument("malformed method descriptor");
        }
    } else if (std::string_view("ZBCSIJFD").find(d[at]) == std::string_view::npos) {
        throw std::invalid_argument("malformed method descriptor");
    }
    return at + 1;
}

static std::int64_t integral_argument(const sz_jvm_Value& value) {
    return std::visit(
            [](const auto& x) -> std::int64_t {
                using T = std::decay_t<decltype(x)>;
                if constexpr (std::is_integral_v<T>) {
                    return static_cast<std::int64_t>(x);
                } else {
                    throw std::invalid_argument("sz_jvm_call: expected an integral argument");
                }
            },
            value);
}

static double floating_argument(const sz_jvm_Value& value) {
    if (const auto* f = std::get_if<float>(&value)) {
        return *f;
    }
    if (const auto* d = std::get_if<double>(&value)) {
        return *d;
    }
    throw std::invalid_argument("sz_jvm_call: expected a float or double argument");
}

static std::uintptr_t reference_argument(const sz_jvm_Value& value) {
    if (std::holds_alternative<std::monostate>(value)) {
        return 0;
    }
    if (const auto* ref = std::get_if<sz_jvm_ObjectRef>(&value)) {
        return ref->address;
    }
    throw std::invalid_argument("sz_jvm_call: expected an object reference or null"
                                " (pass Strings as objects)");
}

template <typename T>
static std::uintptr_t bits_word(T value) {
    std::uintptr_t word{};
    std::memcpy(&word, &value, sizeof(T));
    return word;
}

static std::string class_name_of(const sz_jvm_Runtime& runtime, const sz_jvm_CallStub& stub,
                                 std::uintptr_t thread, std::uintptr_t klass);

std::uintptr_t sz_jvm_attach_current_thread(const sz_jvm_JavaVm& vm, const char* name) {
    using AttachFn = std::int32_t (*)(std::uintptr_t, std::uintptr_t*, sz_jvm_AttachArgs*);
    std::uintptr_t env{};
    sz_jvm_AttachArgs args{jni_version_9, name, nullptr};
    const auto rc = reinterpret_cast<AttachFn>(invoke_function(vm, vm_attach_slot))(vm.main_vm,
                                                                                    &env, &args);
    if (rc != 0 || !env) {
        throw std::runtime_error("AttachCurrentThread returned " + std::to_string(rc));
    }
    const auto thread = reinterpret_cast<std::uintptr_t>(TlsGetValue(vm.tls_slot));
    if (!thread || env - thread != vm.env_offset) {
        throw std::runtime_error("attached, but the JavaThread in TLS does not match JNIEnv");
    }
    return thread;
}

void sz_jvm_detach_current_thread(const sz_jvm_JavaVm& vm) {
    using DetachFn = std::int32_t (*)(std::uintptr_t);
    const auto rc = reinterpret_cast<DetachFn>(invoke_function(vm, vm_detach_slot))(vm.main_vm);
    if (rc != 0) {
        throw std::runtime_error("DetachCurrentThread returned " + std::to_string(rc));
    }
}

sz_jvm_JavaException::sz_jvm_JavaException(std::string class_name_, std::string message_)
    : std::runtime_error(message_.empty() ? class_name_ : class_name_ + ": " + message_),
      class_name(std::move(class_name_)), message(std::move(message_)) {}

sz_jvm_Value sz_jvm_call(const sz_jvm_Runtime& runtime, const sz_jvm_CallStub& stub,
                         std::uintptr_t thread, const sz_jvm_Method& method,
                         sz_jvm_ObjectRef receiver, std::span<const sz_jvm_Value> args,
                         bool virtual_dispatch) {
    const std::string_view d = method.descriptor;
    if (d.empty() || d.front() != '(') {
        throw std::invalid_argument("malformed method descriptor");
    }

    // Receiver, then each argument as JavaCallArguments lays it out (JNITypes
    // on x64): one word per int/float/reference, long/double in the second of
    // two words.
    std::vector<std::uintptr_t> words;
    sz_jvm_Method target = method;
    if (!method.is_static()) {
        if (!receiver) {
            throw std::invalid_argument("sz_jvm_call: null receiver");
        }
        if (!receiver.klass) {
            receiver = runtime.object(receiver.address);
        }
        words.push_back(receiver.address);
        const bool exact =
                (method.flags & 0x0012U) != 0 || method.name == "<init>";  // private|final
        if (virtual_dispatch && !exact) {
            try {
                target = runtime.find_method(receiver.klass, method.name, method.descriptor, false);
            } catch (const std::out_of_range&) {
                // Not in the receiver's class chain: an interface default method; keep it.
            }
        }
    }
    std::size_t at = 1, index = 0;
    while (at < d.size() && d[at] != ')') {
        const auto end = descriptor_end(d, at);
        if (index >= args.size()) {
            throw std::invalid_argument("sz_jvm_call: too few arguments");
        }
        const auto& arg = args[index++];
        switch (d[at]) {
        case 'J':
            words.push_back(0);
            words.push_back(static_cast<std::uintptr_t>(integral_argument(arg)));
            break;
        case 'D':
            words.push_back(0);
            words.push_back(bits_word(floating_argument(arg)));
            break;
        case 'F':
            words.push_back(bits_word(static_cast<float>(floating_argument(arg))));
            break;
        case 'L':
        case '[':
            words.push_back(reference_argument(arg));
            break;
        default:
            words.push_back(bits_word(static_cast<std::int32_t>(integral_argument(arg))));
            break;
        }
        at = end;
    }
    if (at >= d.size()) {
        throw std::invalid_argument("malformed method descriptor");
    }
    if (index != args.size()) {
        throw std::invalid_argument("sz_jvm_call: too many arguments");
    }
    if (words.size() != target.parameter_slots) {
        throw std::runtime_error("sz_jvm_call: descriptor and size_of_parameters disagree");
    }
    const std::string_view ret = d.substr(at + 1);
    if (ret != "V" && descriptor_end(d, at + 1) != d.size()) {
        throw std::invalid_argument("malformed method descriptor");
    }

    if (target.is_abstract()) {
        throw std::runtime_error("sz_jvm_call: abstract method " + target.name);
    }
    const auto entry = runtime.method_entries(target).from_interpreted;
    if (!entry) {
        throw std::runtime_error("sz_jvm_call: " + target.name
                                 + " has no entry point (class not linked)");
    }

    std::int32_t result_type = sz_jvm_T_INT;  // call_stub stores subword results as int
    switch (ret.front()) {
    case 'V':
        result_type = sz_jvm_T_VOID;
        break;
    case 'J':
        result_type = sz_jvm_T_LONG;
        break;
    case 'F':
        result_type = sz_jvm_T_FLOAT;
        break;
    case 'D':
        result_type = sz_jvm_T_DOUBLE;
        break;
    case 'L':
    case '[':
        result_type = sz_jvm_T_OBJECT;
        break;
    default:
        break;
    }

    sz_jvm_Value value;
    std::uintptr_t exception_klass{};
    std::string exception_message;
    // Runs while still in_Java: objects cannot move until it returns.
    const auto in_java = [&](std::uint64_t raw, std::uintptr_t exception) {
        if (exception) {
            const auto thrown = runtime.object(exception);
            exception_klass = thrown.klass;
            try {
                const auto message =
                        runtime.read_field(thrown, "detailMessage", "Ljava/lang/String;");
                if (const auto* text = std::get_if<std::string>(&message)) {
                    exception_message = *text;
                }
            } catch (const std::exception&) {
                // The class name alone still reports the exception.
            }
            return;
        }
        const auto low = static_cast<std::uint32_t>(raw);
        switch (ret.front()) {
        case 'V':
            value = std::monostate{};
            break;
        case 'Z':
            value = (low & 0xffU) != 0;
            break;
        case 'B':
            value = static_cast<std::int8_t>(low);
            break;
        case 'C':
            value = static_cast<char16_t>(low);
            break;
        case 'S':
            value = static_cast<std::int16_t>(low);
            break;
        case 'I':
            value = static_cast<std::int32_t>(low);
            break;
        case 'J':
            value = static_cast<std::int64_t>(raw);
            break;
        case 'F': {
            float f;
            std::memcpy(&f, &low, sizeof f);
            value = f;
            break;
        }
        case 'D': {
            double v;
            std::memcpy(&v, &raw, sizeof v);
            value = v;
            break;
        }
        default: {
            const auto ref = runtime.object(static_cast<std::uintptr_t>(raw));
            if (!ref) {
                value = std::monostate{};
            } else if (ret == "Ljava/lang/String;") {
                value = *runtime.read_string(ref);
            } else {
                value = ref;
            }
        }
        }
    };
    std::uint64_t raw{};
    const bool ok =
            sz_jvm_call_raw(stub, thread, result_type, target.address, entry, words.data(),
                            static_cast<std::int32_t>(words.size()), &raw, nullptr, in_java);
    if (!ok) {
        throw sz_jvm_JavaException(class_name_of(runtime, stub, thread, exception_klass),
                                   std::move(exception_message));
    }
    return value;
}

// Klass metadata does not move, so the name can be read back in native.
static std::string class_name_of(const sz_jvm_Runtime& runtime, const sz_jvm_CallStub& stub,
                                 std::uintptr_t thread, std::uintptr_t klass) {
    if (!klass) {
        return "unknown exception";
    }
    try {
        return runtime.class_name(klass);
    } catch (const std::exception&) {
    }
    // Boot classes cache their name in the mirror only once Class.getName()
    // ran, so ask Java for it.
    try {
        const auto mirror = runtime.object(
                *reinterpret_cast<const std::uintptr_t*>(klass + runtime.layout().klass_mirror));
        const auto get_name =
                runtime.find_method(mirror.klass, "getName", "()Ljava/lang/String;", false);
        const auto name = sz_jvm_call(runtime, stub, thread, get_name, mirror, {}, false);
        if (const auto* text = std::get_if<std::string>(&name)) {
            return *text;
        }
    } catch (const std::exception&) {
    }
    return "unknown exception";
}

// --- field writes --------------------------------------------------------------------

template <typename T>
static void store(std::uintptr_t address, T value) {
    std::memcpy(reinterpret_cast<void*>(address), &value, sizeof(T));
}

// Primitives: G1 has no barrier for them, a plain store is what putfield does.
// Returns false for a reference type.
static bool store_primitive(std::uintptr_t at, char type, const sz_jvm_Value& value) {
    switch (type) {
    case 'Z':
        store<std::uint8_t>(at, integral_argument(value) != 0);
        return true;
    case 'B':
        store(at, static_cast<std::int8_t>(integral_argument(value)));
        return true;
    case 'C':
        store(at, static_cast<std::uint16_t>(integral_argument(value)));
        return true;
    case 'S':
        store(at, static_cast<std::int16_t>(integral_argument(value)));
        return true;
    case 'I':
        store(at, static_cast<std::int32_t>(integral_argument(value)));
        return true;
    case 'J':
        store(at, static_cast<std::int64_t>(integral_argument(value)));
        return true;
    case 'F':
        store(at, static_cast<float>(floating_argument(value)));
        return true;
    case 'D':
        store(at, floating_argument(value));
        return true;
    default:
        return false;
    }
}

static void put_reference(const sz_jvm_Runtime& runtime, const sz_jvm_CallStub& stub,
                          std::uintptr_t thread, sz_jvm_ObjectRef base, std::int64_t offset,
                          const sz_jvm_Value& value);

// Throws unless `value` is null or an instance of `klass`: superclass chain first,
// then Java's Class.isInstance (interfaces).
static void check_instance(const sz_jvm_Runtime& runtime, const sz_jvm_CallStub& stub,
                           std::uintptr_t thread, std::uintptr_t klass, const sz_jvm_Value& value) {
    const auto target = reference_argument(value);
    if (!target) {
        return;
    }
    const auto object = runtime.object(target);
    for (auto k = object.klass; k;
         k = *reinterpret_cast<const std::uintptr_t*>(k + runtime.layout().klass_super)) {
        if (k == klass) {
            return;
        }
    }
    const auto mirror = runtime.object(
            *reinterpret_cast<const std::uintptr_t*>(klass + runtime.layout().klass_mirror));
    const auto is_instance =
            runtime.find_method(mirror.klass, "isInstance", "(Ljava/lang/Object;)Z", false);
    const sz_jvm_Value arg = object;
    if (!std::get<bool>(
                sz_jvm_call(runtime, stub, thread, is_instance, mirror, {&arg, 1}, false))) {
        throw std::invalid_argument("value is not a " + runtime.class_name(klass));
    }
}

// Throws unless `value` may go into a field of type `descriptor`.
static void check_reference(const sz_jvm_Runtime& runtime, const sz_jvm_CallStub& stub,
                            std::uintptr_t thread, std::string_view descriptor,
                            const sz_jvm_Value& value) {
    const auto target = reference_argument(value);
    if (!target || descriptor == "Ljava/lang/Object;") {
        return;
    }
    if (descriptor.front() != 'L') {
        // shortcut: array-typed fields are refused (no array Klass lookup by name); add one if
        // needed.
        throw std::invalid_argument("put_field: array-typed reference fields are not supported");
    }
    std::string wanted(descriptor.substr(1, descriptor.size() - 2));
    for (auto& c : wanted) {
        if (c == '/') {
            c = '.';
        }
    }
    const auto object = runtime.object(target);
    // Classes: the value's superclass chain names the field type.
    for (auto klass = object.klass; klass;
         klass = *reinterpret_cast<const std::uintptr_t*>(klass + runtime.layout().klass_super)) {
        try {
            if (runtime.class_name(klass) == wanted) {
                return;
            }
        } catch (const std::exception&) {
        }
    }
    // Interfaces (and anything else): ask Java, Class.isInstance on the field type.
    std::uintptr_t type_klass{};
    try {
        type_klass = runtime.find_klass(wanted);
    } catch (const std::exception&) {
        throw std::invalid_argument("put_field: cannot check the value against " + wanted
                                    + " (not a system-loader class)");
    }
    check_instance(runtime, stub, thread, type_klass, value);
}

// base: the object, or the class mirror for static fields (JDK 9 keeps statics there).
static void put(const sz_jvm_Runtime& runtime, const sz_jvm_CallStub& stub, std::uintptr_t thread,
                sz_jvm_ObjectRef base, const sz_jvm_Field& field, const sz_jvm_Value& value) {
    if (!base) {
        throw std::invalid_argument("put_field: null object");
    }
    const std::string_view d = field.descriptor;
    if (store_primitive(base.address + field.offset, d.front(), value)) {
        return;
    }
    check_reference(runtime, stub, thread, d, value);
    put_reference(runtime, stub, thread, base, field.offset, value);
}

// References need G1's SATB pre-barrier and card post-barrier. Unsafe.putObject runs the
// JVM's own store with both, so no GC internals are reimplemented here.
static void put_reference(const sz_jvm_Runtime& runtime, const sz_jvm_CallStub& stub,
                          std::uintptr_t thread, sz_jvm_ObjectRef base, std::int64_t offset,
                          const sz_jvm_Value& value) {
    // shortcut: the Unsafe instance comes from LWJGL (org.lwjgl.system.MemoryUtil.UNSAFE),
    // present in this game; find another holder if LWJGL ever goes.
    const auto holder =
            runtime.read_static("org.lwjgl.system.MemoryUtil", "UNSAFE", "Lsun/misc/Unsafe;");
    const auto* unsafe_ref = std::get_if<sz_jvm_ObjectRef>(&holder);
    if (!unsafe_ref || !*unsafe_ref) {
        throw std::runtime_error("put_field: MemoryUtil.UNSAFE is null");
    }
    const auto unsafe = *unsafe_ref;
    const auto put_object = runtime.find_method(unsafe.klass, "putObject",
                                                "(Ljava/lang/Object;JLjava/lang/Object;)V", false);
    const sz_jvm_Value args[] = {base, offset, value};
    (void)sz_jvm_call(runtime, stub, thread, put_object, unsafe, args, false);
}

void sz_jvm_put_field(const sz_jvm_Runtime& runtime, const sz_jvm_CallStub& stub,
                      std::uintptr_t thread, sz_jvm_ObjectRef object, const sz_jvm_Field& field,
                      const sz_jvm_Value& value) {
    if (field.is_static()) {
        throw std::invalid_argument("put_field: field is static");
    }
    put(runtime, stub, thread, object, field, value);
}

void sz_jvm_put_static(const sz_jvm_Runtime& runtime, const sz_jvm_CallStub& stub,
                       std::uintptr_t thread, const sz_jvm_Field& field,
                       const sz_jvm_Value& value) {
    if (!field.is_static()) {
        throw std::invalid_argument("put_static: field is not static");
    }
    const auto mirror = *reinterpret_cast<const std::uintptr_t*>(field.declaring_class
                                                                 + runtime.layout().klass_mirror);
    put(runtime, stub, thread, runtime.object(mirror), field, value);
}

// --- global references -----------------------------------------------------------------

static std::uintptr_t attached_thread(std::uint32_t tls_slot) {
    const auto thread = reinterpret_cast<std::uintptr_t>(TlsGetValue(tls_slot));
    if (!thread) {
        throw std::runtime_error("sz_jvm_Global: this thread is not attached");
    }
    return thread;
}

static sz_jvm_ObjectRef handle_map(const sz_jvm_Runtime& runtime) {
    const auto loader = runtime.system_loader();
    const auto map = runtime.read_field(loader, "parallelLockMap",
                                        "Ljava/util/concurrent/ConcurrentHashMap;");
    const auto* ref = std::get_if<sz_jvm_ObjectRef>(&map);
    if (!ref || !*ref) {
        throw std::runtime_error("sz_jvm_Global: system loader has no parallelLockMap");
    }
    return *ref;
}

// The key String "-<id>". Called raw: sz_jvm_call would hand back a std::string.
static sz_jvm_ObjectRef handle_key(const sz_jvm_Runtime& runtime, const sz_jvm_CallStub& stub,
                                   std::uintptr_t thread, std::int64_t id) {
    const auto value_of =
            runtime.find_method(runtime.string_klass(), "valueOf", "(J)Ljava/lang/String;", true);
    const std::uintptr_t words[2] = {
            0, static_cast<std::uintptr_t>(-id)};  // long: value in the second word
    std::uint64_t raw{};
    if (!sz_jvm_call_raw(stub, thread, sz_jvm_T_OBJECT, value_of.address,
                         runtime.method_entries(value_of).from_interpreted, words, 2, &raw)) {
        throw std::runtime_error("sz_jvm_Global: String.valueOf threw");
    }
    return runtime.object(static_cast<std::uintptr_t>(raw));
}

// map.<name>(key[, value]) on the handle map.
static sz_jvm_Value map_call(const sz_jvm_Runtime& runtime, const sz_jvm_CallStub& stub,
                             std::uint32_t tls_slot, std::int64_t id, const char* name,
                             const char* descriptor, std::optional<sz_jvm_ObjectRef> value = {}) {
    const auto thread = attached_thread(tls_slot);
    const auto map = handle_map(runtime);
    const auto method = runtime.find_method(map.klass, name, descriptor, false);
    const auto key = handle_key(runtime, stub, thread, id);
    std::vector<sz_jvm_Value> args{key};
    if (value) {
        args.emplace_back(*value);
    }
    return sz_jvm_call(runtime, stub, thread, method, map, args, false);
}

static std::atomic<std::int64_t> next_handle_id{1};

sz_jvm_Global::sz_jvm_Global(const sz_jvm_Runtime& runtime, const sz_jvm_CallStub& stub,
                             const sz_jvm_JavaVm& vm, sz_jvm_ObjectRef object)
    : runtime_(&runtime), stub_(stub), tls_slot_(vm.tls_slot) {
    if (!object) {
        return;  // ConcurrentHashMap takes no null values; an empty handle is null
    }
    const auto id = next_handle_id++;
    (void)map_call(runtime, stub_, tls_slot_, id, "put",
                   "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;", object);
    id_ = id;
}

sz_jvm_Global::sz_jvm_Global(sz_jvm_Global&& other) noexcept
    : runtime_(other.runtime_), stub_(other.stub_), tls_slot_(other.tls_slot_),
      id_(std::exchange(other.id_, 0)) {}

sz_jvm_Global& sz_jvm_Global::operator=(sz_jvm_Global&& other) noexcept {
    if (this != &other) {
        try {
            reset();
        } catch (...) {
        }
        runtime_ = other.runtime_;
        stub_ = other.stub_;
        tls_slot_ = other.tls_slot_;
        id_ = std::exchange(other.id_, 0);
    }
    return *this;
}

sz_jvm_Global::~sz_jvm_Global() {
    try {
        reset();
    } catch (...) {
        // Unattached thread or a Java error: the entry leaks, nothing else breaks.
    }
}

sz_jvm_ObjectRef sz_jvm_Global::get() const {
    if (!id_) {
        return {};
    }
    const auto value = map_call(*runtime_, stub_, tls_slot_, id_, "get",
                                "(Ljava/lang/Object;)Ljava/lang/Object;");
    // shortcut: a held java.lang.String comes back decoded by sz_jvm_call and is reported
    // as an error here; hold Strings through their owner object instead.
    const auto* ref = std::get_if<sz_jvm_ObjectRef>(&value);
    if (!ref || !*ref) {
        throw std::runtime_error("sz_jvm_Global: entry is gone or holds a String");
    }
    return *ref;
}

void sz_jvm_Global::reset() {
    if (!id_) {
        return;
    }
    const auto id = std::exchange(id_, 0);
    (void)map_call(*runtime_, stub_, tls_slot_, id, "remove",
                   "(Ljava/lang/Object;)Ljava/lang/Object;");
}

// --- array elements --------------------------------------------------------------------

void sz_jvm_put_element(const sz_jvm_Runtime& runtime, const sz_jvm_CallStub& stub,
                        std::uintptr_t thread, sz_jvm_ObjectRef array, std::int32_t index,
                        const sz_jvm_Value& value) {
    if (!array) {
        throw std::invalid_argument("put_element: null array");
    }
    if (!array.klass) {
        array = runtime.object(array.address);
    }
    // JDK 9 array layout helper (Klass+8): tag << 30 | header << 16 | BasicType << 8 | log2 size.
    const auto helper = *reinterpret_cast<const std::uint32_t*>(array.klass + 8);
    const auto tag = helper >> 30, header = (helper >> 16) & 0xffU, type = (helper >> 8) & 0xffU,
               log2 = helper & 0xffU;
    if (tag != 2 && tag != 3) {
        throw std::invalid_argument("put_element: not an array");
    }
    const auto length = *reinterpret_cast<const std::int32_t*>(array.address + 12);
    if (index < 0 || index >= length) {
        throw std::out_of_range("put_element: index " + std::to_string(index) + " outside length "
                                + std::to_string(length));
    }
    const auto offset =
            static_cast<std::int64_t>(header) + (static_cast<std::int64_t>(index) << log2);
    if (tag == 3) {
        static constexpr char types[] = "????ZCFDBSIJ";  // BasicType 4..11
        if (type < 4 || type > 11 || !store_primitive(array.address + offset, types[type], value)) {
            throw std::runtime_error("put_element: unexpected primitive array type");
        }
        return;
    }
    const auto element = *reinterpret_cast<const std::uintptr_t*>(
            array.klass + runtime.layout().klass_array_element);
    check_instance(runtime, stub, thread, element, value);
    put_reference(runtime, stub, thread, array, offset, value);
}
