# Measured raw class-definition boundary

Read-only Capstone analysis, 2026-11-28, PID 13336. JVM SHA-256:
`39719e60586819b11dee9dc04ed64077da8f7d09ad1025a0b148d7b9f78a44cb`.
The measurements below concern one live JVM build and the `defineClass1` route.
No hook or native-function replacement was installed.

## Actual env and nonstandard JNI indices

The measured `java/lang/ClassLoader.defineClass1` is static native, descriptor:

```text
(Ljava/lang/ClassLoader;Ljava/lang/String;[BIILjava/security/ProtectionDomain;Ljava/lang/String;)Ljava/lang/Class;
```

Its Method* was `0x1576865a308`, native implementation `jvm+0xb924c2`,
compiled wrapper `0x15755c63858`. The wrapper prepares normal JNI handles and:

```text
0x15755c63979  lea rcx,[r15+0x1d8]
0x15755c63980  mov dword ptr [r15+0x250],4
0x15755c6398b  movabs r10,0x714224c2
0x15755c63995  call r10
```

This is the same env construction as the attachment probe, not a replacement
JNIEnv at this callsite. The wrapper embeds the native implementation address;
writing Method.native_function alone does not update that existing wrapper.

The native implementation uses an expanded/reordered JNI table. It copies input
bytes with RCX=env, RDX=array handle, R8D=offset, R9D=length, fifth argument=malloc
buffer, then calls `[env->functions+0xcc0]`. This is GetByteArrayRegion, slot
**408**, not standard slot 200. Its following call at table offset `0x1aa0`
(slot **852**) returns the pending exception object, matching ExceptionOccurred.

The table at `0x74608440` was independently found read-only by searching for the
standard-slot pointer sequence and checking several entries. Measured targets:

| Meaning inferred from caller ABI | Table offset | Slot | Target RVA |
|---|---|---:|---|
| GetByteArrayRegion | `0xcc0` | 408 | `0x1d9cea0` |
| ExceptionOccurred | `0x1aa0` | 852 | `0x1d7bd70` |

Both targets have full prologues and recover JavaThread as env minus `0x1d8`.
These functions were inspected, **not called by the probe**. Other operations,
including allocation and reference deletion, have not been mapped. The standard
slots remain rejected as documented in README.

## Outer wrapper accepts native bytes before entering VM state

`defineClass1` copies the Java byte range into native malloc memory before
calling **jvm+0x1de61a0**. The caller passes:

```text
RCX       JNIEnv*
RDX       native UTF-8 class-name pointer
R8        ClassLoader JNI handle
R9        native input bytes
[rsp+20]  jint byte length
[rsp+28]  ProtectionDomain JNI handle
[rsp+30]  native UTF-8 source-location pointer
```

These are stack offsets **at the caller, before call**, per Windows x64 ABI.
The outer wrapper's entry-relative arg5/6/7 locations are +0x28/+0x30/+0x38.
This agrees with the upstream JDK 9 `JVM_DefineClassWithSource` signature:

```cpp
jclass JNICALL JVM_DefineClassWithSource(
    JNIEnv* env, const char* name, jobject loader,
    const jbyte* bytes, jsize length, jobject protectionDomain,
    const char* source);
```

[Upstream JVM definition](https://github.com/openjdk/jdk9u/blob/master/hotspot/src/share/vm/prims/jvm.cpp)
is supporting reference; the argument placement above comes from live code.

The outer entry is a regular prologue. First 16 bytes:

```text
55 41 57 41 56 41 55 41 54 56 57 53 48 83 ec 58
push rbp; push r15; push r14; push r13; push r12; push rsi; push rdi; push rbx
sub rsp,0x58
```

There are no relative control transfers or RIP-relative data accesses in this
16-byte prefix. That establishes a relocatable instruction prefix; it does not
implement installation concurrency, unwind registration, or a tested detour.

At outer+0x63, `call jvm+0x11008e0` constructs the transition scope. The measured
callee stores thread state **5**, checks safepoints/suspension, then stores **6**.
Thus the outer **entry** is before the native-to-VM transition. Waiting in a
replacement before invoking the original entry can keep state **4**.

At outer+0x93 it calls inner **jvm+0x1de3890**, forwarding the same seven
arguments and adding JavaThread* as argument eight. On return, the outer calls
`jvm+0x110e8f0` with transition-scope pointer, EDX=6, R8D=4. That helper stores
state **7**, checks safepoints, then restores **4**.

The outer prologue stores env/name/loader/buffer in nonvolatile registers and
reads length/PD/source unchanged. The resulting boundary needs no JNI byte-array
allocation: a converter can own an encrypted native vector for the duration of
the original call and substitute only buffer and length. Loader/PD remain JNI
handles owned by the original native call, rather than unrooted oops.

## Next execution gate

For a replacement at the outer entry, verify state 4 on entry and reject JVM hash
or byte-signature mismatches before installation. Start with one generated class
that produces exactly one E629 record; run the existing failing serializable
lambda fixture. The external encoder must already be running and must never
call back into the target while its class-loading thread waits for IPC.

Call the original only after releasing converter/IPC mutexes: resolving the
class can load dependencies and re-enter the boundary. Pass through existing
encrypted inputs. Keep the vector and original native name/source storage alive
until the original returns. Let the original propagate its Java exception.

This does not yet prove null-name handling, helpers requiring lazy definition,
`Unsafe.defineClass0`, anonymous classes with CP patches, JNI DefineClass,
direct ByteBuffer paths or all other callers. Do not claim that intercepting
this one wrapper covers those paths until their actual call graph is measured.
