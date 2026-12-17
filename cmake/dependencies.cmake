# Third-party dependencies via CPM.cmake (cmake/CPM.cmake, vendored v0.43.2).
# Installed packages win: CPMFindPackage tries find_package(<name> <VERSION>) first, so
# system / Homebrew / distro builds are linked as prebuilt binaries. Only missing (or too
# old) packages are fetched at the pinned GIT_TAG and built from source as subprojects.
# Sources are cached in CPM_SOURCE_CACHE (default ~/.cache/CPM), shared by all build dirs.
# Force everything from source with -DCPM_DOWNLOAD_ALL=ON (or per package: -DCPM_DOWNLOAD_<name>=ON).
if(NOT DEFINED CPM_SOURCE_CACHE AND NOT DEFINED ENV{CPM_SOURCE_CACHE})
    if(DEFINED ENV{XDG_CACHE_HOME})
        set(CPM_SOURCE_CACHE "$ENV{XDG_CACHE_HOME}/CPM" CACHE PATH "CPM.cmake source cache")
    elseif(DEFINED ENV{HOME})
        set(CPM_SOURCE_CACHE "$ENV{HOME}/.cache/CPM" CACHE PATH "CPM.cmake source cache")
    endif()
endif()
include("${CMAKE_CURRENT_LIST_DIR}/CPM.cmake")

# Source fallbacks build as static libraries and stay out of `install`.
set(BUILD_SHARED_LIBS OFF)

if(F3RT_SDL)
    CPMFindPackage(NAME SDL3 GITHUB_REPOSITORY libsdl-org/SDL GIT_TAG release-3.4.12 VERSION 3.4.0
        OPTIONS "SDL_SHARED OFF" "SDL_STATIC ON" "SDL_TEST_LIBRARY OFF" "SDL_EXAMPLES OFF"
            "SDL_TESTS OFF" "SDL_INSTALL OFF")

    if(F3RT_GPU)
        # Offline shader tools: installed binaries (Vulkan SDK, distro packages) first.
        find_program(F3_GLSLANG NAMES glslangValidator glslang)
        find_program(F3_SPIRV_CROSS spirv-cross)
        if(NOT F3_GLSLANG)
            CPMAddPackage(NAME glslang GITHUB_REPOSITORY KhronosGroup/glslang GIT_TAG 16.4.0
                EXCLUDE_FROM_ALL YES
                OPTIONS "ENABLE_OPT OFF" "ENABLE_HLSL OFF" "ENABLE_SPVREMAPPER OFF"
                    "GLSLANG_TESTS OFF" "GLSLANG_ENABLE_INSTALL OFF" "BUILD_EXTERNAL OFF")
            set(F3_GLSLANG "$<TARGET_FILE:glslang-standalone>")
            set(F3_SHADER_TOOL_TARGETS glslang-standalone)
        endif()
        if(NOT F3_SPIRV_CROSS)
            CPMAddPackage(NAME spirv_cross GITHUB_REPOSITORY KhronosGroup/SPIRV-Cross
                GIT_TAG vulkan-sdk-1.4.350.1 EXCLUDE_FROM_ALL YES
                OPTIONS "SPIRV_CROSS_CLI ON" "SPIRV_CROSS_ENABLE_TESTS OFF" "SPIRV_CROSS_SHARED OFF"
                    "SPIRV_CROSS_SKIP_INSTALL ON" "SPIRV_CROSS_ENABLE_C_API OFF")
            set(F3_SPIRV_CROSS "$<TARGET_FILE:spirv-cross>")
            list(APPEND F3_SHADER_TOOL_TARGETS spirv-cross)
        endif()
    endif()
endif()

