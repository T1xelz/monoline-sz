# Runtime JNI array gate

This isolated probe uses the existing bridge via `add_subdirectory`. It installs
no hooks and does not modify native entries. The worker attaches through
`sz_jvm_attach_current_thread`, inventories the standard JNI slots and detaches.
The first run deliberately performs no JNI table calls: executable memory alone
does not establish a callable function boundary in this JVM.

## Result: standard slots are unusable

2026-11-28, PID **13336**, JVM SHA-256
`39719e60586819b11dee9dc04ed64077da8f7d09ad1025a0b148d7b9f78a44cb`.
The requested historical PID 14968 no longer existed; the process was resolved
again by its `stalzonew` name immediately before loading.

Input: `sz_runtime_jni_gate_20261128.dll`, built with MSVC 19.51.36260,
Unicorn 2.1.4, JNI headers from local JDK 17. Only the declarations and
standard slot indices come from those headers; no desktop `jvm.lib` is linked.

Expected gate: six callable JNI entrypoints, an 8-byte zero-filled array,
round-trip of `00 7f 80 ff` at offset 2, intact neighbouring zero bytes, local
reference deletion, no pending exceptions and successful detach.

Actual: attach and detach succeeded, **array calls NOT_RUN**. The final DLL automatically rejects the two measured instruction-interior signatures before any JNI call, even if the execution marker exists. Live Capstone
inspection rejected the table before execution:

| API | Slot | RVA | Evidence |
|---|---:|---|---|
| DeleteLocalRef | 23 | `0x1d850e0` | One byte inside `48 89 f1` (`mov rcx,rsi`, starts at RVA `0x1d850df`) |
| GetArrayLength | 171 | `0x1d870c0` | Interior block followed by `add rsp,0xb0`, saved-register pops and return; depends on an existing frame |
| NewByteArray | 176 | `0x1d840f0` | Interior code uses existing `rbp`, `rbx`, `rdi`, `r14`, `r15`; not established as callable |
| GetByteArrayRegion | 200 | `0x1da3870` | Interior code consumes `al`, `rsi` and an existing frame; not established as callable |
| SetByteArrayRegion | 208 | `0x1d9fe80` | Five bytes inside `66 44 0f 7f 5c 24 60` (`movdqa [rsp+0x60],xmm11`, starts at RVA `0x1d9fe7b`) |
| ExceptionCheck | 228 | `0x1d95880` | Starts with `rol dword ptr [rcx],1`, followed by arithmetic on pre-existing registers; calling this would modify memory at the supplied env |

JVM base was `0x70890000`; absolute addresses are process-specific. The exact
byte windows, decoded instructions and hash are in generated
`build/jni-slots-current.json`. DLL logs are beside the DLL. No call to any of
these six slots was attempted in the game. A matching instruction-interior
signature is a rejection, not an automatic reconstruction of the real entry.

## Build and reproduce

From the repository root, reusing the already available Unicorn source:

```powershell
cmake -S jvm-native/runtime-jni-probe -B jvm-native/runtime-jni-probe/build -DJAVA_HOME="<JDK 17 home>" -DFETCHCONTENT_SOURCE_DIR_UNICORN_SOURCE="$PWD/jvm-native/build/_deps/unicorn_source-src"
cmake --build jvm-native/runtime-jni-probe/build --config Release --target sz_runtime_jni_probe sz_runtime_jni_selfcheck -j 4
ctest --test-dir jvm-native/runtime-jni-probe/build -C Release --output-on-failure
jvm-tools/.venv/Scripts/python.exe jvm-native/runtime-jni-probe/inspect_slots.py --self-check
```

Both local self-checks passed. The native check executes the complete array
sequence against a fake JNI table, verifies that a pending exception stops
after exactly one call, and verifies SEH interception of an invalid env. The
Python check verifies exact instruction-interior signature recognition and
negative examples.

Copy the DLL to a fresh filename for each load; do not replace an already loaded
DLL. With `execute-jni.txt` absent beside the DLL, the following performs only
attachment and slot inventory:

```powershell
$jniTarget = Get-Process stalzonew
Copy-Item jvm-native/runtime-jni-probe/build/Release/sz_runtime_jni_probe.dll jvm-native/runtime-jni-probe/build/Release/sz_runtime_jni_gate_20261128.dll
./jvm-native/tools/load-probe.ps1 -ProcessId $jniTarget.Id -DllPath jvm-native/runtime-jni-probe/build/Release/sz_runtime_jni_gate_20261128.dll
jvm-tools/.venv/Scripts/python.exe jvm-native/runtime-jni-probe/inspect_slots.py jvm-native/runtime-jni-probe/build/Release/sz_runtime_jni_gate_20261128.log --out jvm-native/runtime-jni-probe/build/jni-slots-current.json
```

The inspector opens the process read-only and checks its executable name,
module containment and JVM hash. Exit 2 means a known invalid target was found;
exit 0 with `unverified` does **not** establish callable boundaries. Disassembly
at an arbitrary offset alone cannot establish an instruction boundary.

## Execution gate and cleanup

The complete JNI round-trip implementation is present behind the explicit
`execute-jni.txt` marker. Do **not** create this marker for the measured table
above. Recover actual entrypoints or the actual active JNIEnv table first.
The marker is a manual precondition following read-only boundary inspection,
not a runtime validation of ABI or function identity.

For a separately validated table, every JNI operation is SEH guarded and followed
by ExceptionCheck. The first SEH fault or pending exception stops all further
JNI/VM calls, including detach; this intentionally leaves that worker attached
instead of attempting VM calls from a possibly damaged state. It is logged as
an abandoned attachment. A content/length mismatch without fault/exception
deletes the local reference and detaches. The normal path deletes the reference
and detaches. No hook, array conversion or whole-JVM compatibility is claimed.
