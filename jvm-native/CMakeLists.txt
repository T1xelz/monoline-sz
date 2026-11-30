cmake_minimum_required(VERSION 3.24)
cmake_policy(SET CMP0091 NEW)
set(CMAKE_MSVC_RUNTIME_LIBRARY "MultiThreaded$<$<CONFIG:Debug>:Debug>")
project(sz_jvm_bridge LANGUAGES CXX)

option(SZ_JVM_BRIDGE_STATIC_UNICORN
    "Build Unicorn from source and link it statically into the application" ON)
set(UNICORN_ROOT "" CACHE PATH "Root of a prebuilt Unicorn Engine installation")
if(SZ_JVM_BRIDGE_STATIC_UNICORN)
    set(UNICORN_INCLUDE_DIR "")
    set(UNICORN_LIBRARY "")
    set(UNICORN_RUNTIME_LIBRARY "")
else()
    find_path(UNICORN_INCLUDE_DIR unicorn/unicorn.h
        HINTS "${UNICORN_ROOT}/include")
    find_library(UNICORN_LIBRARY NAMES unicorn unicorn-static
        HINTS "${UNICORN_ROOT}/lib")
endif()

if(UNICORN_INCLUDE_DIR AND UNICORN_LIBRARY)
    find_file(UNICORN_RUNTIME_LIBRARY NAMES unicorn.dll
        HINTS "${UNICORN_ROOT}/lib")
    if(UNICORN_RUNTIME_LIBRARY)
        add_library(sz_jvm_unicorn SHARED IMPORTED)
        set_target_properties(sz_jvm_unicorn PROPERTIES
            IMPORTED_IMPLIB "${UNICORN_LIBRARY}"
            IMPORTED_LOCATION "${UNICORN_RUNTIME_LIBRARY}"
            INTERFACE_INCLUDE_DIRECTORIES "${UNICORN_INCLUDE_DIR}")
    else()
        add_library(sz_jvm_unicorn UNKNOWN IMPORTED)
        set_target_properties(sz_jvm_unicorn PROPERTIES
            IMPORTED_LOCATION "${UNICORN_LIBRARY}"
            INTERFACE_INCLUDE_DIRECTORIES "${UNICORN_INCLUDE_DIR}")
    endif()
    set(sz_jvm_unicorn sz_jvm_unicorn)
else()
    include(FetchContent)
    set(sz_jvm_saved_build_shared_libs "${BUILD_SHARED_LIBS}")
    set(BUILD_SHARED_LIBS OFF)
    set(UNICORN_BUILD_TESTS OFF CACHE BOOL "Disable Unicorn's own tests" FORCE)
    set(UNICORN_INSTALL OFF CACHE BOOL "Disable Unicorn installation" FORCE)
    set(UNICORN_ARCH "x86" CACHE STRING "Only build Unicorn x86 support" FORCE)
    FetchContent_Declare(unicorn_source
        URL https://github.com/unicorn-engine/unicorn/archive/refs/tags/2.1.4.tar.gz
        DOWNLOAD_EXTRACT_TIMESTAMP TRUE)
    FetchContent_MakeAvailable(unicorn_source)
    set(BUILD_SHARED_LIBS "${sz_jvm_saved_build_shared_libs}")
    set(sz_jvm_unicorn unicorn)
endif()

add_library(sz_jvm_bridge STATIC src/fields.cpp src/metadata.cpp src/emulator.cpp src/attach.cpp src/attach_call.cpp src/call.cpp src/define.cpp src/probe_call.cpp
    src/layout.cpp)
add_library(sz::jvm_bridge ALIAS sz_jvm_bridge)
if(NOT MSVC OR NOT CMAKE_SIZEOF_VOID_P EQUAL 8)
    message(FATAL_ERROR "sz_jvm_bridge currently supports only Windows x64 with MSVC")
endif()

include(CTest)
if(BUILD_TESTING)
    add_executable(sz_jvm_metadata_tests tests/metadata_tests.cpp)
    target_link_libraries(sz_jvm_metadata_tests PRIVATE sz::jvm_bridge)
    target_include_directories(sz_jvm_metadata_tests PRIVATE src)
    target_compile_features(sz_jvm_metadata_tests PRIVATE cxx_std_20)
    if(UNICORN_RUNTIME_LIBRARY AND EXISTS "${UNICORN_RUNTIME_LIBRARY}")
        add_custom_command(TARGET sz_jvm_metadata_tests POST_BUILD
            COMMAND ${CMAKE_COMMAND} -E copy_if_different
                "${UNICORN_RUNTIME_LIBRARY}" "$<TARGET_FILE_DIR:sz_jvm_metadata_tests>")
    endif()
    if(MSVC)
        target_compile_options(sz_jvm_metadata_tests PRIVATE /W4 /permissive-)
    endif()
    add_test(NAME sz_jvm_metadata_tests COMMAND sz_jvm_metadata_tests)
endif()

target_compile_features(sz_jvm_bridge PUBLIC cxx_std_20)
target_include_directories(sz_jvm_bridge PUBLIC include PRIVATE "${UNICORN_INCLUDE_DIR}")
target_compile_definitions(sz_jvm_bridge PRIVATE WIN32_LEAN_AND_MEAN NOMINMAX)
target_link_libraries(sz_jvm_bridge PUBLIC ${sz_jvm_unicorn})

if(MSVC)
    target_compile_options(sz_jvm_bridge PRIVATE
        $<$<COMPILE_LANGUAGE:CXX>:/W4>
        $<$<COMPILE_LANGUAGE:CXX>:/permissive->)
else()
    target_compile_options(sz_jvm_bridge PRIVATE -Wall -Wextra -Wpedantic)
endif()

# Typed game wrappers (sz_game.hpp), generated at build time from the
# remapper's output, which is not in git. Skipped when that output is missing.
set(SZ_JVM_MAPPINGS_DIR "${CMAKE_CURRENT_SOURCE_DIR}/../remapper/out/global"
    CACHE PATH "Directory written by 'remapper map --out'")
find_package(Python3 COMPONENTS Interpreter)
if(Python3_FOUND AND EXISTS "${SZ_JVM_MAPPINGS_DIR}/mappings.json"
        AND EXISTS "${SZ_JVM_MAPPINGS_DIR}/mappings.hpp")
    set(sz_jvm_generated "${CMAKE_CURRENT_BINARY_DIR}/generated")
    add_custom_command(OUTPUT "${sz_jvm_generated}/sz_game.hpp"
        COMMAND ${CMAKE_COMMAND} -E make_directory "${sz_jvm_generated}"
        COMMAND Python3::Interpreter "${CMAKE_CURRENT_SOURCE_DIR}/tools/gen_wrappers.py"
            "${SZ_JVM_MAPPINGS_DIR}/mappings.json" "${sz_jvm_generated}/sz_game.hpp"
        DEPENDS tools/gen_wrappers.py "${SZ_JVM_MAPPINGS_DIR}/mappings.json"
        COMMENT "Generating sz_game.hpp from mappings.json")
    add_custom_target(sz_jvm_game_header DEPENDS "${sz_jvm_generated}/sz_game.hpp")
    add_library(sz_jvm_game INTERFACE)
    add_library(sz::jvm_game ALIAS sz_jvm_game)
    add_dependencies(sz_jvm_game sz_jvm_game_header)
    target_include_directories(sz_jvm_game INTERFACE "${sz_jvm_generated}" "${SZ_JVM_MAPPINGS_DIR}")
    target_link_libraries(sz_jvm_game INTERFACE sz::jvm_bridge)

    # Inverse codecs: decode(encode(x)) == x over every program the remapper knows.
    # codec_cases.hpp comes from the remapper's own generator.
    set(sz_jvm_codec_gen "${CMAKE_CURRENT_SOURCE_DIR}/../remapper/src/test/cpp/gen_codec_cases.py")
    if(BUILD_TESTING AND EXISTS "${SZ_JVM_MAPPINGS_DIR}/codec_tests.json" AND EXISTS "${sz_jvm_codec_gen}")
        add_custom_command(OUTPUT "${sz_jvm_generated}/codec_cases.hpp"
            COMMAND ${CMAKE_COMMAND} -E make_directory "${sz_jvm_generated}"
            COMMAND Python3::Interpreter "${sz_jvm_codec_gen}"
                "${SZ_JVM_MAPPINGS_DIR}/codec_tests.json" "${sz_jvm_generated}/codec_cases.hpp"
            DEPENDS "${sz_jvm_codec_gen}" "${SZ_JVM_MAPPINGS_DIR}/codec_tests.json"
            COMMENT "Generating codec_cases.hpp from codec_tests.json")
        add_executable(sz_jvm_codec_tests tests/codec_tests.cpp "${sz_jvm_generated}/codec_cases.hpp")
        target_include_directories(sz_jvm_codec_tests PRIVATE include "${sz_jvm_generated}" "${SZ_JVM_MAPPINGS_DIR}")
        target_compile_features(sz_jvm_codec_tests PRIVATE cxx_std_20)
        target_compile_options(sz_jvm_codec_tests PRIVATE /W4 /permissive- /bigobj)
        add_test(NAME sz_jvm_codec_tests COMMAND sz_jvm_codec_tests)
    endif()
else()
    message(STATUS "sz_jvm_game skipped: no Python or no mappings in ${SZ_JVM_MAPPINGS_DIR}")
endif()

# Probe DLL: its encrypted E629 record is built from a fixture or supplied .class.
option(SZ_JVM_BRIDGE_BUILD_PROBE "Build the in-game probe DLL" ON)
if(SZ_JVM_BRIDGE_BUILD_PROBE)
    add_library(sz_jvm_println_probe SHARED src/probe_println.cpp)
    target_link_libraries(sz_jvm_println_probe PRIVATE sz::jvm_bridge)
    target_compile_definitions(sz_jvm_println_probe PRIVATE WIN32_LEAN_AND_MEAN NOMINMAX)
    target_compile_options(sz_jvm_println_probe PRIVATE /W4 /permissive- /EHa)

    add_library(sz_jvm_probe SHARED src/probe.cpp)
    set(SZ_JVM_PROBE_TAG "v112" CACHE STRING "probe DLL name suffix")
    set(SZ_JVM_PROBE_CLASS "" CACHE FILEPATH "Ordinary .class file to convert and embed in the probe")
    set(SZ_JVM_PROBE_BYTECODE_PATCH "" CACHE STRING
        "Length-preserving bytecode patch: method,descriptor,offset,hex-bytes,- or method,descriptor,offset,hex-bytes,verify-method,expected-int")
    set(SZ_JVM_PROBE_BYTECODE_EDIT "" CACHE STRING
        "ASM constant edit: method,descriptor,instruction-index,kind,value,verify-method,expected-int")
    set(SZ_JVM_PROBE_BYTECODE_EDITS_FILE "" CACHE FILEPATH
        "JSON file with multiple ASM bytecode edits")
    if(NOT Python3_FOUND)
        find_package(Python3 COMPONENTS Interpreter REQUIRED)
    endif()
    set(sz_jvm_protected_generated "${CMAKE_CURRENT_BINARY_DIR}/generated-protected/${SZ_JVM_PROBE_TAG}")
    set(sz_jvm_protected_header "${sz_jvm_protected_generated}/probe_protected_record.hpp")
    set(sz_jvm_probe_class_dependency)
    set(sz_jvm_encoder_args --tag "${SZ_JVM_PROBE_TAG}" --output "${sz_jvm_protected_header}")
    if(SZ_JVM_PROBE_CLASS)
        if(NOT EXISTS "${SZ_JVM_PROBE_CLASS}")
            message(FATAL_ERROR "SZ_JVM_PROBE_CLASS does not exist: ${SZ_JVM_PROBE_CLASS}")
        endif()
        set(sz_jvm_probe_class_dependency "${SZ_JVM_PROBE_CLASS}")
        list(APPEND sz_jvm_encoder_args --class-file "${SZ_JVM_PROBE_CLASS}")
    endif()
    if(SZ_JVM_PROBE_BYTECODE_PATCH)
        if(NOT SZ_JVM_PROBE_CLASS)
            message(FATAL_ERROR "SZ_JVM_PROBE_BYTECODE_PATCH requires SZ_JVM_PROBE_CLASS")
        endif()
        list(APPEND sz_jvm_encoder_args --patch "${SZ_JVM_PROBE_BYTECODE_PATCH}")
    endif()
    if(SZ_JVM_PROBE_BYTECODE_EDIT)
        if(NOT SZ_JVM_PROBE_CLASS)
            message(FATAL_ERROR "SZ_JVM_PROBE_BYTECODE_EDIT requires SZ_JVM_PROBE_CLASS")
        endif()
        list(APPEND sz_jvm_encoder_args --edit-constant "${SZ_JVM_PROBE_BYTECODE_EDIT}")
    endif()
    if(SZ_JVM_PROBE_BYTECODE_EDITS_FILE)
        if(NOT SZ_JVM_PROBE_CLASS)
            message(FATAL_ERROR "SZ_JVM_PROBE_BYTECODE_EDITS_FILE requires SZ_JVM_PROBE_CLASS")
        endif()
        if(SZ_JVM_PROBE_BYTECODE_PATCH OR SZ_JVM_PROBE_BYTECODE_EDIT)
            message(FATAL_ERROR "Use only one bytecode editing configuration per probe")
        endif()
        if(NOT EXISTS "${SZ_JVM_PROBE_BYTECODE_EDITS_FILE}")
            message(FATAL_ERROR "SZ_JVM_PROBE_BYTECODE_EDITS_FILE does not exist: ${SZ_JVM_PROBE_BYTECODE_EDITS_FILE}")
        endif()
        list(APPEND sz_jvm_encoder_args --edits-json "${SZ_JVM_PROBE_BYTECODE_EDITS_FILE}")
        list(APPEND sz_jvm_probe_class_dependency "${SZ_JVM_PROBE_BYTECODE_EDITS_FILE}")
    endif()
    add_custom_command(OUTPUT "${sz_jvm_protected_header}"
        COMMAND ${CMAKE_COMMAND} -E make_directory "${sz_jvm_protected_generated}"
        COMMAND Python3::Interpreter "${CMAKE_CURRENT_SOURCE_DIR}/tools/gen_e629_probe.py"
            ${sz_jvm_encoder_args}
        DEPENDS tools/gen_e629_probe.py ${sz_jvm_probe_class_dependency}
            "${CMAKE_CURRENT_SOURCE_DIR}/../class-repairing/szdeob/encoder.py"
            "${CMAKE_CURRENT_SOURCE_DIR}/../class-repairing/szdeob/java_tools.py"
            "${CMAKE_CURRENT_SOURCE_DIR}/../class-repairing/szdeob/java/src/szdeob/DynamicCallSiteLowerer.java"
            "${CMAKE_CURRENT_SOURCE_DIR}/../class-repairing/szdeob/decoder/class_archive.py"
            "${CMAKE_CURRENT_SOURCE_DIR}/../class-repairing/szdeob/decoder/restore_class.py"
            "${CMAKE_CURRENT_SOURCE_DIR}/../class-repairing/data/jvm_tables.json"
        COMMENT "Encoding the probe class as an encrypted E629 record")
    add_custom_target(sz_jvm_protected_record DEPENDS "${sz_jvm_protected_header}")
    target_sources(sz_jvm_probe PRIVATE src/probe_protected_class.cpp "${sz_jvm_protected_header}")
    add_dependencies(sz_jvm_probe sz_jvm_protected_record)
    target_include_directories(sz_jvm_probe PRIVATE "${sz_jvm_protected_generated}")
    # A versioned file name so a rebuild does not collide with a copy still
    # loaded in the game. Bump SZ_JVM_PROBE_TAG to force a new name.
    set_target_properties(sz_jvm_probe PROPERTIES OUTPUT_NAME "sz_jvm_probe_${SZ_JVM_PROBE_TAG}")
    target_link_libraries(sz_jvm_probe PRIVATE sz::jvm_bridge)
    if(TARGET sz_jvm_game)
        target_sources(sz_jvm_probe PRIVATE src/probe_wrappers.cpp src/probe_write.cpp src/probe_reliable.cpp src/probe_write2.cpp src/probe_define.cpp src/probe_jvmti.cpp)
        target_link_libraries(sz_jvm_probe PRIVATE sz::jvm_game)
        target_compile_definitions(sz_jvm_probe PRIVATE SZ_JVM_PROBE_WRAPPERS)
    endif()
    target_compile_definitions(sz_jvm_probe PRIVATE WIN32_LEAN_AND_MEAN NOMINMAX)
    # /EHa: a hardware fault inside a step is reported by catch (...) instead
    # of taking the game down with it.
    target_compile_options(sz_jvm_probe PRIVATE /W4 /permissive- /EHa)
endif()
