# jvm-bridge: a static C++ library for code running inside the game process.
# How to build and test: docs/jvm-native.md.

cmake_minimum_required(VERSION 3.25)
cmake_policy(SET CMP0091 NEW)
set(CMAKE_MSVC_RUNTIME_LIBRARY "MultiThreaded$<$<CONFIG:Debug>:Debug>")
project(sz_jvm_bridge LANGUAGES CXX)

if(NOT MSVC OR NOT CMAKE_SIZEOF_VOID_P EQUAL 8)
    message(FATAL_ERROR "jvm-bridge supports only Windows x64 with MSVC")
endif()

# ---- Unicorn: emulates jvm.dll helpers; built from source and linked statically

include(FetchContent)
set(BUILD_SHARED_LIBS OFF)
set(UNICORN_BUILD_TESTS OFF CACHE BOOL "" FORCE)
set(UNICORN_INSTALL OFF CACHE BOOL "" FORCE)
set(UNICORN_ARCH "x86" CACHE STRING "" FORCE)
FetchContent_Declare(unicorn
    URL https://github.com/unicorn-engine/unicorn/archive/refs/tags/2.1.4.tar.gz
    DOWNLOAD_EXTRACT_TIMESTAMP TRUE
    SYSTEM)
FetchContent_MakeAvailable(unicorn)

# ---- the library

set(SZ_JVM_WARNINGS /W4 /WX /permissive- /utf-8)

add_library(sz_jvm_bridge STATIC
    src/attach.cpp
    src/attach_call.cpp
    src/call.cpp
    src/codec.cpp
    src/collections.cpp
    src/emulator.cpp
    src/java_bytes.cpp
    src/layout.cpp
    src/layout_fields.cpp
    src/layout_klasses.cpp
    src/layout_methods.cpp
    src/mapped.cpp
    src/mappings.cpp
    src/members.cpp
    src/metadata.cpp
    src/method_swap.cpp
    src/runtime.cpp)
target_compile_features(sz_jvm_bridge PUBLIC cxx_std_20)
target_include_directories(sz_jvm_bridge PUBLIC include)
target_compile_definitions(sz_jvm_bridge PUBLIC WIN32_LEAN_AND_MEAN NOMINMAX)
target_compile_options(sz_jvm_bridge PRIVATE ${SZ_JVM_WARNINGS})
target_link_libraries(sz_jvm_bridge PUBLIC unicorn)

# ---- the remapper's output: mappings.hpp, game.hpp, codec_cases.hpp

set(SZ_JVM_MAPPINGS_DIR "${CMAKE_CURRENT_SOURCE_DIR}/../../out/global/mappings"
    CACHE PATH "Directory written by 'sz remap' (out/<client>/mappings)")
if(EXISTS "${SZ_JVM_MAPPINGS_DIR}/mappings.hpp" AND EXISTS "${SZ_JVM_MAPPINGS_DIR}/game.hpp")
    add_library(sz_jvm_game INTERFACE)
    target_include_directories(sz_jvm_game INTERFACE "${SZ_JVM_MAPPINGS_DIR}")
    target_link_libraries(sz_jvm_game INTERFACE sz_jvm_bridge)
    add_subdirectory(probe)
else()
    message(STATUS "No mappings in ${SZ_JVM_MAPPINGS_DIR}: run 'sz remap'; probe and game tests skipped")
endif()

# ---- tests: no game needed

include(CTest)
if(BUILD_TESTING)
    function(sz_jvm_add_test name)
        add_executable(${name} tests/${name}.cpp)
        target_link_libraries(${name} PRIVATE ${ARGN})
        target_compile_options(${name} PRIVATE ${SZ_JVM_WARNINGS} /bigobj)
        add_test(NAME ${name} COMMAND ${name})
    endfunction()

    sz_jvm_add_test(metadata_tests sz_jvm_bridge)
    target_include_directories(metadata_tests PRIVATE src)

    if(TARGET sz_jvm_game)
        sz_jvm_add_test(mappings_tests sz_jvm_game)
        if(EXISTS "${SZ_JVM_MAPPINGS_DIR}/codec_cases.hpp")
            sz_jvm_add_test(codec_tests sz_jvm_game)
        endif()
    endif()
endif()

# ---- formatting: cmake --build <dir> --target format | format-check

# Visual Studio ships clang-format in VC/Tools/Llvm, five levels above cl.exe.
get_filename_component(sz_compiler_dir "${CMAKE_CXX_COMPILER}" DIRECTORY)
find_program(SZ_CLANG_FORMAT clang-format
    HINTS "${sz_compiler_dir}/../../../../../Llvm/x64/bin")
if(SZ_CLANG_FORMAT)
    file(GLOB_RECURSE sz_jvm_sources CONFIGURE_DEPENDS
        include/*.hpp src/*.cpp src/*.hpp tests/*.cpp probe/*.cpp probe/*.hpp)
    add_custom_target(format
        COMMAND "${SZ_CLANG_FORMAT}" -i ${sz_jvm_sources}
        WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}")
    add_custom_target(format-check
        COMMAND "${SZ_CLANG_FORMAT}" --dry-run --Werror ${sz_jvm_sources}
        WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}")
endif()
