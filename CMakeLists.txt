cmake_minimum_required(VERSION 3.24)

option(F3RT_SDL "Build SDL3 frontend" ON)
option(F3RT_GPU "Build SDL3 GPU presentation (glslang and SPIRV-Cross are built if not installed)" ON)
option(F3RT_HOST_TOOLS "Build f3rt-tool and f3rt-replay" ON)
option(F3RT_TRACE_STACKED_SR "Record work RAM words written by main CPU exception entry" OFF)
option(BUILD_TESTING "Build the unit tests" ON)

project(f3rt VERSION 0.1 LANGUAGES C)

# compile_commands.json for clangd and other LSP servers; `make compdb` links it to the root.
set(CMAKE_EXPORT_COMPILE_COMMANDS ON)
set(CMAKE_C_STANDARD 11)

include(cmake/dependencies.cmake)
include(cmake/corrosion.cmake)
include(cmake/codegen.cmake)

# One feature list: a second `corrosion_set_features` would replace this one.
set(F3RT_ABI_FEATURES "")
if(F3RT_HOST_TOOLS)
    list(APPEND F3RT_ABI_FEATURES tools)
    if(BUILD_TESTING AND F3_GENERATED_DIR)
        list(APPEND F3RT_ABI_FEATURES rom-tests)
    endif()
endif()
if(F3_PROFILE_INSTRUMENT)
    list(APPEND F3RT_ABI_FEATURES profile_instrument)
endif()
if(F3RT_SDL)
    list(APPEND F3RT_ABI_FEATURES sdl)
    if(F3RT_GPU)
        list(APPEND F3RT_ABI_FEATURES gpu)
    endif()
endif()
if(F3RT_TRACE_STACKED_SR)
    list(APPEND F3RT_ABI_FEATURES trace_stacked_sr)
endif()
if(F3_PROFILE_SLIM)
    list(APPEND F3RT_ABI_FEATURES profile_slim)
endif()
if(F3RT_ABI_FEATURES)
    corrosion_set_features(f3rt_abi FEATURES ${F3RT_ABI_FEATURES})
endif()

# --- Core runtime (f3rt) ----------------------------------------------------

corrosion_set_env_vars(f3rt_abi
    "F3RT_DEFAULT_SET=${F3_GAME}"
    "F3RT_DEFAULT_ROM_DIR=${F3_ROM_DIR}"
    "F3_ENHANCEMENTS_RS=${F3_GENERATED_CONFIG_DIR}/enhancements.rs"
    "F3_SPRITE_GROUPS_RS=${F3_SPRITE_GROUPS_RS}"
    "F3RT_ROM_MANIFEST_RS=${F3_GENERATED_CONFIG_DIR}/rom_manifest.rs")

file(GLOB_RECURSE F3_RUST_SOURCES CONFIGURE_DEPENDS "${CMAKE_CURRENT_SOURCE_DIR}/crates/f3rt-*/src/*.rs")
file(GLOB F3_ABI_HEADERS CONFIGURE_DEPENDS "${CMAKE_CURRENT_SOURCE_DIR}/include/f3rt/abi/*.h")
set(F3_SIMULATION_SOURCES
    "${F3_GAME_CONFIG}"
    "${CMAKE_CURRENT_SOURCE_DIR}/Cargo.toml"
    "${CMAKE_CURRENT_SOURCE_DIR}/Cargo.lock"
    ${F3_RUST_SOURCES}
    ${F3_ABI_HEADERS}
    "${CMAKE_CURRENT_SOURCE_DIR}/include/f3rt/cpu_abi.h"
    "${CMAKE_CURRENT_SOURCE_DIR}/include/f3rt/block_profile.h"
    "${CMAKE_CURRENT_SOURCE_DIR}/runtime/main.c"
    "${F3_GENERATED_CONFIG_DIR}/enhancements.rs"
    ${F3_SPRITE_GROUPS_RS}
    "${F3_GENERATED_CONFIG_DIR}/rom_manifest.rs"
)
file(GLOB F3_BOOT_SOURCE CONFIGURE_DEPENDS "${CMAKE_CURRENT_SOURCE_DIR}/games/${F3_GAME}/boot/boot.rs")
if(F3_BOOT_SOURCE)
    corrosion_set_env_vars(f3rt_abi "F3RT_BOOT_RS=${F3_BOOT_SOURCE}")
    list(APPEND F3_SIMULATION_SOURCES "${F3_BOOT_SOURCE}")
endif()
if(F3_GENERATED_DIR)
    list(APPEND F3_SIMULATION_SOURCES
        "${F3_GENERATED_DIR}/program.c"
        "${F3_GENERATED_DIR}/program.bin"
    )
endif()

string(REPLACE ";" "\n" _inputs_txt "${F3_SIMULATION_SOURCES}")
file(CONFIGURE OUTPUT "${CMAKE_CURRENT_BINARY_DIR}/build_identity_inputs.txt" CONTENT "${_inputs_txt}\n" @ONLY)

set(F3_BUILD_IDENTITY_ARGS
    -DSOURCE_DIR=${CMAKE_CURRENT_SOURCE_DIR}
    -DBINARY_DIR=${CMAKE_CURRENT_BINARY_DIR}
    -DGAME_ID=${F3_GAME}
    -DINPUT_FILES_LIST=${CMAKE_CURRENT_BINARY_DIR}/build_identity_inputs.txt
    -DTEMPLATE_FILE=${CMAKE_CURRENT_SOURCE_DIR}/cmake/build_identity.h.in
    -DOUTPUT_FILE=${F3_GENERATED_CONFIG_DIR}/build_identity.h
    -P ${CMAKE_CURRENT_SOURCE_DIR}/cmake/generate_build_identity.cmake
)
add_custom_command(
    OUTPUT "${F3_GENERATED_CONFIG_DIR}/build_identity.h"
    COMMAND ${CMAKE_COMMAND} ${F3_BUILD_IDENTITY_ARGS}
    DEPENDS
        ${F3_SIMULATION_SOURCES}
        ${CMAKE_CURRENT_SOURCE_DIR}/cmake/generate_build_identity.cmake
        ${CMAKE_CURRENT_SOURCE_DIR}/cmake/build_identity.h.in
        ${CMAKE_CURRENT_BINARY_DIR}/build_identity_inputs.txt
    VERBATIM
)

# --- Recompiled game --------------------------------------------------------

if(F3_GENERATED_DIR)
    add_subdirectory(recomp)
endif()

# --- Host tools -------------------------------------------------------------

if(F3RT_HOST_TOOLS)
    add_executable(f3rt-tool tools/tool.c)
    target_include_directories(f3rt-tool PRIVATE include)
    if(TARGET f3_recompiled)
        target_link_libraries(f3rt-tool PRIVATE f3_recompiled)
    endif()
    target_link_libraries(f3rt-tool PRIVATE f3rt_abi)

    add_executable(f3rt-replay tools/replay.c)
    target_link_libraries(f3rt-replay PRIVATE f3rt_abi)
endif()

# --- Frontend & GPU ---------------------------------------------------------

if(F3_GENERATED_DIR)
    add_executable(${F3_GAME_EXECUTABLE} runtime/main.c "${F3_GENERATED_CONFIG_DIR}/build_identity.h")
    target_link_libraries(${F3_GAME_EXECUTABLE} PRIVATE f3_recompiled f3rt_abi)
    target_compile_definitions(${F3_GAME_EXECUTABLE} PRIVATE
        F3RT_DEFAULT_SET="${F3_GAME}"
        F3RT_DEFAULT_ROM_DIR="${F3_ROM_DIR}"
    )
endif()

# The GPU shader blobs are compiled into the Rust video crate, so only the SDL3 GPU build needs them.
if(F3RT_SDL AND F3RT_GPU)
    find_program(UV_EXECUTABLE NAMES uv REQUIRED)
    set(VIDEO_SHADER_RS "${CMAKE_CURRENT_BINARY_DIR}/generated/video_shaders.rs")
    add_custom_command(
        OUTPUT "${VIDEO_SHADER_RS}"
        COMMAND "${UV_EXECUTABLE}" run --project "${CMAKE_CURRENT_SOURCE_DIR}" --locked --no-default-groups python "${CMAKE_CURRENT_SOURCE_DIR}/runtime/renderer/shaders/compile.py"
            --source-dir "${CMAKE_CURRENT_SOURCE_DIR}/runtime/renderer/shaders"
            --output "${VIDEO_SHADER_RS}"
            --glslang "${F3_GLSLANG}"
            --spirv-cross "${F3_SPIRV_CROSS}"
        DEPENDS
            runtime/renderer/shaders/compile.py
            runtime/renderer/shaders/scene.glsl
            runtime/renderer/shaders/fullscreen.vert
            runtime/renderer/shaders/egui.vert
            runtime/renderer/shaders/egui.frag
            runtime/renderer/shaders/sprite.vert
            runtime/renderer/shaders/sprite.frag
            runtime/renderer/shaders/scene.frag
            runtime/renderer/shaders/scene_interp.frag
            runtime/renderer/shaders/scene_body.glsl
            runtime/renderer/shaders/rotate.frag
            runtime/renderer/shaders/postprocess.frag
            runtime/renderer/gpu/scene_layout.h
            ${F3_SHADER_TOOL_TARGETS}
        VERBATIM
    )
    add_custom_target(f3rt_video_shaders DEPENDS "${VIDEO_SHADER_RS}")
    add_dependencies(cargo-prebuild_f3rt_abi f3rt_video_shaders)
    corrosion_set_env_vars(f3rt_abi "F3_VIDEO_SHADERS_RS=${VIDEO_SHADER_RS}")
endif()

# --- Tests ------------------------------------------------------------------

include(CTest)
if(BUILD_TESTING)
    add_test(NAME game-geometry-literals
        COMMAND ${CMAKE_COMMAND} -DSOURCE_DIR=${CMAKE_CURRENT_SOURCE_DIR}
            -P ${CMAKE_CURRENT_SOURCE_DIR}/cmake/check_game_geometry_literals.cmake
    )

    foreach(crate IN ITEMS video sprites machine frontend input rom fdp abi)
        set(features "")
        if(crate STREQUAL "machine" AND F3RT_TRACE_STACKED_SR)
            set(features --features trace_stacked_sr)
        elseif(crate STREQUAL "abi" AND F3RT_HOST_TOOLS)
            set(features --features tools)
        endif()
        add_test(NAME f3rt-${crate}-cargo-test
            COMMAND ${CMAKE_COMMAND} -E env "CC=${CMAKE_C_COMPILER}"
                "F3RT_DEFAULT_SET=${F3_GAME}"
                "F3_ENHANCEMENTS_RS=${F3_GENERATED_CONFIG_DIR}/enhancements.rs"
                "F3_SPRITE_GROUPS_RS=${F3_SPRITE_GROUPS_RS}"
                "F3RT_ROM_MANIFEST_RS=${F3_GENERATED_CONFIG_DIR}/rom_manifest.rs"
                cargo test --locked -p f3rt-${crate} ${features}
            WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}")
    endforeach()

endif()

if(BUILD_TESTING AND F3RT_HOST_TOOLS)
    # MCP tests (f3recomp mcp, f3rt-tool mcp and the bridge between them) run as the Rust `mcp`
    # integration test of the f3recomp package. f3-mcp-smoke is ROM-free (protocol, tool list,
    # pre-init errors, bad init, fixture-game bridge errors) and runs wherever f3rt-tool is built;
    # F3RT_REQUIRE_TOOL makes a missing binary a failure instead of a skip. f3-mcp-e2e runs every case,
    # including the ones that boot the game, and needs F3_ROM_DIR.
    add_test(NAME f3-mcp-smoke COMMAND cargo test --locked -p f3recomp --test mcp -- f3recomp_ smoke_
        WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}")
    set_tests_properties(f3-mcp-smoke PROPERTIES
        ENVIRONMENT "F3RT_TOOL=$<TARGET_FILE:f3rt-tool>;F3RT_REQUIRE_TOOL=1;F3RT_ROM_DIR=;F3RT_TEST_GAME=${F3_GAME}")
    if(F3_ROM_DIR)
        add_test(NAME f3-mcp-e2e COMMAND cargo test --locked -p f3recomp --test mcp
            WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}")
        set_tests_properties(f3-mcp-e2e PROPERTIES
            ENVIRONMENT "F3RT_TOOL=$<TARGET_FILE:f3rt-tool>;F3RT_ROM_DIR=${F3_ROM_DIR};F3RT_TEST_GAME=${F3_GAME}")
    endif()

    if(TARGET f3_recompiled)
        foreach(case IN ITEMS sprite-groups sprite-motion oracle lazy save-load indexed bench)
            add_test(NAME runtime-${case} COMMAND f3rt-tool rom-test ${case})
            set_tests_properties(runtime-${case} PROPERTIES SKIP_REGULAR_EXPRESSION "SKIP:")
        endforeach()
    endif()
endif()
