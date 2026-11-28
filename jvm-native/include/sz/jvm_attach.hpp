#pragma once

#include <cstdint>
#include <functional>
#include <ostream>
#include <span>
#include <stdexcept>
#include <string>

#include "sz/jvm_bridge.hpp"
#include "sz/jvm_layout.hpp"

// The JavaVM inside the protected jvm.dll. It exports no JNI entry points,
// but its internal JNIInvokeInterface (AttachCurrentThread, GetEnv, ...) is
// intact. Found by shape and checked by behaviour, never by RVA.
struct sz_jvm_JavaVm {
    std::uintptr_t invoke_table{};  // JNIInvokeInterface_: 3 reserved, then 5 functions
    std::uintptr_t main_vm{};       // JavaVM object pointing at the table (0 if not found)
    std::uint32_t tls_slot{};       // TLS index holding the current Thread*
    std::uint32_t env_offset{};     // JNIEnv inside JavaThread
};

// Scans jvm.dll .rdata for tables of three null words followed by exactly
// five pointers into executable sections, and keeps the one whose fourth
// function behaves as GetEnv when emulated on a Java thread: JNI_OK
// with a JNIEnv inside that thread's Thread* for version 9, JNI_EVERSION for
// a bogus version. Throws std::runtime_error if none qualifies.
[[nodiscard]] sz_jvm_JavaVm sz_jvm_find_java_vm();

// The generated HotSpot call stub and the offsets a Java call needs. The entry
// is found by shape in the code cache; the JavaThread offsets were read from
// the stub code of this jvm.dll (see README.md, «Вызов Java»).
struct sz_jvm_CallStub {
    std::uintptr_t entry{};  // _call_stub_entry in the code cache (per launch)
    // From the native wrappers' native->Java transition (state 5, then
    // "cmp [SafepointSynchronize::_state],0; cmp [thread+suspend],0; call
    // check_special_condition_for_native_trans(thread); state 8").
    std::uintptr_t safepoint_state{};   // &SafepointSynchronize::_state (u32, 0 = not synchronized)
    std::uintptr_t check_special{};     // JavaThread::check_special_condition_for_native_trans
    std::uint32_t suspend_flags{};      // JavaThread suspend flags offset (u32)
};

// HotSpot BasicType values used as call_stub result_type.
enum sz_jvm_BasicType : std::int32_t {
    sz_jvm_T_BOOLEAN = 4, sz_jvm_T_CHAR = 5, sz_jvm_T_FLOAT = 6, sz_jvm_T_DOUBLE = 7,
    sz_jvm_T_BYTE = 8, sz_jvm_T_SHORT = 9, sz_jvm_T_INT = 10, sz_jvm_T_LONG = 11,
    sz_jvm_T_OBJECT = 12, sz_jvm_T_VOID = 0,
};

// Scans the code cache for the unique function that saves xmm6..xmm15 and homes
// the four register arguments (call_stub), and for the native wrappers'
// safepoint check (all sites must agree). Throws std::runtime_error if either
// is absent.
[[nodiscard]] sz_jvm_CallStub sz_jvm_find_call_stub();

// Makes the calling native thread a JavaThread through the internal
// JavaVM's AttachCurrentThread and returns its JavaThread*. Attaching an
// already attached thread returns the same JavaThread*. Throws
// std::runtime_error if the VM refuses.
[[nodiscard]] std::uintptr_t sz_jvm_attach_current_thread(const sz_jvm_JavaVm& vm,
                                                          const char* name = "sz_jvm_bridge");
// DetachCurrentThread. Call from the attached thread before it exits.
void sz_jvm_detach_current_thread(const sz_jvm_JavaVm& vm);

// A Java exception thrown out of sz_jvm_call. what() is "class: message".
class sz_jvm_JavaException : public std::runtime_error {
public:
    sz_jvm_JavaException(std::string class_name, std::string message);
    std::string class_name;  // dotted, e.g. java.lang.StringIndexOutOfBoundsException
    std::string message;     // Throwable.detailMessage, empty if null
};

// Calls `method` on THIS attached thread with typed arguments.
//
//   receiver          ignored for static methods; required otherwise
//   args              one per descriptor parameter: integral values (bool,
//                     int8..int64, char16_t) for Z/B/C/S/I/J, float/double for
//                     F/D, sz_jvm_ObjectRef or null (monostate) for references.
//                     Java Strings must be passed as objects, not std::string.
//   virtual_dispatch  true: invokevirtual, the method is looked up again by
//                     name and descriptor in the receiver's own class (not for
//                     private, final or <init>). false: invokespecial, exactly
//                     `method`.
//
// Returns the result like read_field: monostate for void and null, std::string
// for String results (copied before leaving Java), sz_jvm_ObjectRef for other
// objects (raw: valid until the next safepoint). Throws sz_jvm_JavaException
// if the method threw. The declaring class of a static method must already be
// initialized; this call does not run <clinit>.
sz_jvm_Value sz_jvm_call(const sz_jvm_Runtime& runtime, const sz_jvm_CallStub& stub,
                         std::uintptr_t thread, const sz_jvm_Method& method,
                         sz_jvm_ObjectRef receiver, std::span<const sz_jvm_Value> args,
                         bool virtual_dispatch = true);

// A reference that survives GC, usable from any attached thread.
//
// The root is an entry in the system class loader's parallelLockMap (a
// ConcurrentHashMap that lives as long as the process; the JDK only looks up
// class names in it). The key is the String "-<id>", which can never be a class
// name. Making, resolving and releasing are Java calls (String.valueOf, then
// put/get/remove) on the calling thread, which must be attached; the
// destructor of a handle on an unattached thread leaks the entry.
// get() returns a raw reference again: use it right away, re-get after a pause.
class sz_jvm_Global {
public:
    sz_jvm_Global() = default;
    sz_jvm_Global(const sz_jvm_Runtime& runtime, const sz_jvm_CallStub& stub,
                  const sz_jvm_JavaVm& vm, sz_jvm_ObjectRef object);
    sz_jvm_Global(sz_jvm_Global&& other) noexcept;
    sz_jvm_Global& operator=(sz_jvm_Global&& other) noexcept;
    sz_jvm_Global(const sz_jvm_Global&) = delete;
    sz_jvm_Global& operator=(const sz_jvm_Global&) = delete;
    ~sz_jvm_Global();

    // The object now (null for an empty handle).
    [[nodiscard]] sz_jvm_ObjectRef get() const;
    // Releases the entry now; the handle becomes empty.
    void reset();
    explicit operator bool() const noexcept { return id_ != 0; }

private:
    const sz_jvm_Runtime* runtime_{};
    sz_jvm_CallStub stub_{};
    std::uint32_t tls_slot_{};
    std::int64_t id_{};
};

// Build and root a compact Latin-1 Java String from bytes (for ASCII names,
// classfile data, and the protected record bytes used by the probe).
[[nodiscard]] sz_jvm_Global sz_jvm_make_latin1_string(const sz_jvm_Runtime& runtime,
                                                       const sz_jvm_CallStub& stub,
                                                       const sz_jvm_JavaVm& vm,
                                                       std::uintptr_t thread,
                                                       const std::uint8_t* bytes,
                                                       std::size_t len);

// Writes a field on THIS attached thread. Primitives are plain stores (G1, the
// game's GC, has no barrier for them). References go through
// sun.misc.Unsafe.putObject, so the JVM's own G1 SATB and card barriers run;
// the value must be null or an instance of the field type (checked first).
// Strings are passed as objects, like call arguments.
void sz_jvm_put_field(const sz_jvm_Runtime& runtime, const sz_jvm_CallStub& stub,
                      std::uintptr_t thread, sz_jvm_ObjectRef object,
                      const sz_jvm_Field& field, const sz_jvm_Value& value);
void sz_jvm_put_static(const sz_jvm_Runtime& runtime, const sz_jvm_CallStub& stub,
                       std::uintptr_t thread, const sz_jvm_Field& field, const sz_jvm_Value& value);

// Writes array[index] (bounds-checked). Primitive elements are plain stores;
// reference elements go through Unsafe.putObject after an element-type check,
// like sz_jvm_put_field.
void sz_jvm_put_element(const sz_jvm_Runtime& runtime, const sz_jvm_CallStub& stub,
                        std::uintptr_t thread, sz_jvm_ObjectRef array, std::int32_t index,
                        const sz_jvm_Value& value);

// A Java byte[] holding `bytes`, built through call_stub (no array API): a
// compact Latin-1 String's own value array. For passing bytes to Java methods.
[[nodiscard]] sz_jvm_ObjectRef sz_jvm_make_byte_array(const sz_jvm_Runtime& runtime, const sz_jvm_CallStub& stub,
                                                      std::uintptr_t thread, const std::uint8_t* bytes, std::size_t len);

// Defines a class into the running VM from `bytes` (a classfile) as a
// VM-anonymous class, via sun.misc.Unsafe.defineAnonymousClass through
// call_stub -- no JNI, no JVMTI. Returns the new class's Klass* (stable
// metaspace). Call only from an attached thread.
[[nodiscard]] std::uintptr_t sz_jvm_define_class(const sz_jvm_Runtime& runtime, const sz_jvm_CallStub& stub,
                                                 std::uintptr_t thread, const std::uint8_t* bytes, std::size_t len);

// Address of a method's bytecode, found by matching `expected` opcodes just
// past its ConstMethod (the layout has no code offset and code_size is
// scrambled). 0 if not found. `len` bytes must be enough to be unique.
[[nodiscard]] std::uintptr_t sz_jvm_find_bytecode(const sz_jvm_Runtime& runtime, const sz_jvm_Method& method,
                                                  const std::uint8_t* expected, std::size_t len);

// Overwrites `len` bytes of bytecode at `address` in place (same length only).
// The interpreter re-reads bytecode each dispatch, so the change is live; a
// JIT-compiled method keeps running its compiled code until deoptimized.
void sz_jvm_patch_code(std::uintptr_t address, const std::uint8_t* bytes, std::size_t len);

// Calls a Java method through call_stub on THIS thread, which must already be a
// JavaThread (attached). Does the native->vm->Java->vm->native thread-state
// transitions and sets the last-Java-frame anchor by hand.
//
//   result_type  sz_jvm_BasicType of the return
//   method       Method* (from declared_methods / find_method)
//   entry_point  method.method_entries().from_interpreted (interpreter) or
//                from_compiled
//   args         parameter words as JavaCallArguments lays them out: receiver
//                first for non-static, one word per int/float/reference, two
//                for long/double with the value in the second word;
//                arg_words = size_of_parameters
//   result       8 bytes written with the raw return (int in low 4 bytes)
//
// The native->Java transition is the one HotSpot's native wrappers do
// (in_native_trans, fence, block in check_special_condition_for_native_trans
// while a safepoint or suspend is pending), and the entry frame gets a real
// JavaCallWrapper, so a GC walking this thread's stack during the call stops
// cleanly at the entry frame. Returns false if a Java exception is pending
// afterwards (cleared while still in Java). Call only from a thread you
// attached. Object results and oop arguments are raw: they are only valid
// until the next safepoint after the call returns.
//
// `in_java`, if given, runs right after the call while the thread is still
// in_Java, so no GC can move objects meanwhile: it gets the raw result and the
// pending exception oop (0 if none). Keep it short; it holds up safepoints.
bool sz_jvm_call_raw(const sz_jvm_CallStub& stub, std::uintptr_t thread,
                     std::int32_t result_type, std::uintptr_t method,
                     std::uintptr_t entry_point,
                     const std::uintptr_t* args, std::int32_t arg_words,
                     std::uint64_t* result, std::ostream* log = nullptr,
                     const std::function<void(std::uint64_t result, std::uintptr_t exception)>&
                         in_java = {});

// Experiment for the JNI path. On a new native thread: GetEnv before attach,
// AttachCurrentThread, GetEnv, the thread-state candidates, then a few JNI
// functions at their standard JDK 9 slots (ExceptionCheck, FindClass,
// GetStaticMethodID, CallStaticLongMethodA on System.currentTimeMillis),
// and DetachCurrentThread. Every step is written and flushed to `log` before
// it runs, so the last line names the step if the process dies. Calls are
// guarded by SEH, but a fatal JVM error or abort() inside the protector
// cannot be caught and ends the game.
// Returns true if the Java call returned a plausible time.
bool sz_jvm_probe_jni(std::ostream& log);

// Checks sz_jvm_call on a new native thread: attach, then String.length(),
// String.valueOf(int/long/double), String.hashCode() through Object.hashCode
// (virtual dispatch), Object.toString() as invokespecial, and String.charAt
// out of range (must report StringIndexOutOfBoundsException), then detach.
// Logs each step before it runs. Returns true if every result was expected.
bool sz_jvm_probe_call(std::ostream& log);
