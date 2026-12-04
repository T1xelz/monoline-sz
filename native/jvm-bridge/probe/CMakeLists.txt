# The probe DLL: jvm-bridge checked inside the running game.
# Load it with `sz live load`; what each step checks: docs/jvm-native.md.

add_library(sz_jvm_probe SHARED
    probe.cpp
    probe_call.cpp
    probe_common.cpp
    probe_protected.cpp
    probe_reliable.cpp
    probe_wrappers.cpp
    probe_write.cpp
    probe_write2.cpp)
target_link_libraries(sz_jvm_probe PRIVATE sz_jvm_game)
# /EHa: a hardware fault inside a step is caught by catch (...) instead of
# taking the game down with it.
target_compile_options(sz_jvm_probe PRIVATE ${SZ_JVM_WARNINGS} /EHa)
