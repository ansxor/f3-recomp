# All runtime crates share one staticlib so the executable links one copy of Rust's std.
CPMAddPackage(NAME Corrosion GITHUB_REPOSITORY corrosion-rs/corrosion VERSION 0.6.1)

get_filename_component(F3RT_CARGO_MANIFEST "${CMAKE_CURRENT_LIST_DIR}/../Cargo.toml" ABSOLUTE)

# Imports the target `f3rt_abi`.
corrosion_import_crate(MANIFEST_PATH "${F3RT_CARGO_MANIFEST}" CRATES f3rt-abi)

# The renderer links SDL3 directly (sdl3-sys with `no-link`); CMake provides the library so every
# binary linked against f3rt_abi resolves SDL_*. Corrosion does not propagate Rust
# `native-static-libs`, so the Objective-C frameworks used by the display-link pacer are named
# explicitly.
# Cargo features are collected in CMakeLists.txt after codegen defines F3_PROFILE_SLIM, so no
# `corrosion_set_features` call overwrites another.
if(F3RT_SDL)
    target_link_libraries(f3rt_abi INTERFACE SDL3::SDL3)
    if(F3RT_GPU AND APPLE)
        target_link_libraries(f3rt_abi INTERFACE "-framework AppKit" "-framework QuartzCore" "-framework CoreFoundation")
    endif()
endif()

