//! Builds the Dear ImGui SDL3 platform/renderer backends and our thin C ABI adapter.
//!
//! Nothing is compiled unless the `sdl` feature is enabled, so the default headless build has no
//! C++ compilation and no SDL3/ImGui link requirements.

use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rustc-check-cfg=cfg(has_imgui_sdl3_backend)");
    println!("cargo:rerun-if-changed=csrc/imgui_sdl3_adapter.cpp");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=SDL3_INCLUDE_DIR");
    println!("cargo:rerun-if-env-changed=CARGO_FEATURE_SDL");
    println!("cargo:rerun-if-env-changed=CARGO_FEATURE_GPU");
    println!("cargo:rerun-if-env-changed=DEP_DEAR_IMGUI_THIRD_PARTY");
    println!("cargo:rerun-if-env-changed=DEP_DEAR_IMGUI_IMGUI_INCLUDE_PATH");
    println!("cargo:rerun-if-env-changed=DEP_DEAR_IMGUI_IMGUI_BACKENDS_PATH");

    if env::var_os("CARGO_FEATURE_SDL").is_none() {
        return;
    }
    let gpu = env::var_os("CARGO_FEATURE_GPU").is_some();

    let Some(imgui_root) = imgui_root() else {
        println!(
            "cargo:warning=f3rt-frontend: Dear ImGui sources not available; \
             the SDL3 ImGui backend is disabled"
        );
        return;
    };
    let backends = env::var_os("DEP_DEAR_IMGUI_IMGUI_BACKENDS_PATH")
        .map(PathBuf::from)
        .unwrap_or_else(|| imgui_root.join("backends"));

    if !backends.join("imgui_impl_sdl3.h").exists()
        || !backends.join("imgui_impl_sdlrenderer3.h").exists()
    {
        println!(
            "cargo:warning=f3rt-frontend: Dear ImGui SDL3 backend headers missing under {}; \
             the SDL3 ImGui backend is disabled",
            backends.display()
        );
        return;
    }
    if gpu && !backends.join("imgui_impl_sdlgpu3.h").exists() {
        println!(
            "cargo:warning=f3rt-frontend: Dear ImGui SDLGPU3 backend headers missing under {}; \
             the SDL3 ImGui backend is disabled",
            backends.display()
        );
        return;
    }

    let Some(sdl_include) = sdl3_include() else {
        println!(
            "cargo:warning=f3rt-frontend: SDL3 headers not found (set SDL3_INCLUDE_DIR or install \
             SDL3 pkg-config); the SDL3 ImGui backend is disabled"
        );
        return;
    };

    for path in [
        backends.join("imgui_impl_sdl3.cpp"),
        backends.join("imgui_impl_sdl3.h"),
        backends.join("imgui_impl_sdlrenderer3.cpp"),
        backends.join("imgui_impl_sdlrenderer3.h"),
    ] {
        println!("cargo:rerun-if-changed={}", path.display());
    }
    if gpu {
        for name in [
            "imgui_impl_sdlgpu3.cpp",
            "imgui_impl_sdlgpu3.h",
            "imgui_impl_sdlgpu3_shaders.h",
        ] {
            println!("cargo:rerun-if-changed={}", backends.join(name).display());
        }
    }

    let mut build = cc::Build::new();
    build.cpp(true).std("c++17").warnings(false);
    for (key, value) in env::vars() {
        if let Some(define) = key.strip_prefix("DEP_DEAR_IMGUI_DEFINE_") {
            build.define(define, value.as_str());
            println!("cargo:rerun-if-env-changed={key}");
        }
    }
    build.include(&imgui_root);
    if let Some(parent) = backends.parent() {
        build.include(parent);
    }
    build.include(&backends);
    if let Some(cimgui) = env::var_os("DEP_DEAR_IMGUI_CIMGUI_INCLUDE_PATH") {
        build.include(cimgui);
    }
    build.include(&sdl_include);

    build.file(backends.join("imgui_impl_sdl3.cpp"));
    build.file(backends.join("imgui_impl_sdlrenderer3.cpp"));
    if gpu {
        build.define("F3RT_IMGUI_GPU", "1");
        build.file(backends.join("imgui_impl_sdlgpu3.cpp"));
    }
    build.file("csrc/imgui_sdl3_adapter.cpp");
    build.compile("f3rt_imgui_sdl3_adapter");

    println!("cargo:rustc-cfg=has_imgui_sdl3_backend");
}

fn imgui_root() -> Option<PathBuf> {
    let raw = env::var_os("DEP_DEAR_IMGUI_THIRD_PARTY")
        .or_else(|| env::var_os("DEP_DEAR_IMGUI_IMGUI_INCLUDE_PATH"))?;
    let path = PathBuf::from(raw);
    path.join("imgui.h").exists().then_some(path)
}

/// Locates an include root that contains `SDL3/SDL.h`.
///
/// CMake may pass several `;`-joined directories (the joined `SDL3::SDL3` interface include
/// directories); accept the first entry that is an include root.
fn sdl3_include() -> Option<PathBuf> {
    if let Some(raw) = env::var_os("SDL3_INCLUDE_DIR") {
        let raw = raw.to_string_lossy();
        let unix = !cfg!(windows);
        for entry in raw.split(move |c: char| c == ';' || (unix && c == ':')) {
            let entry = entry.trim();
            if entry.is_empty() {
                continue;
            }
            if let Some(root) = as_include_root(Path::new(entry)) {
                return Some(root);
            }
        }
    }
    let output = Command::new("pkg-config")
        .args(["--variable=includedir", "sdl3"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let dir = String::from_utf8(output.stdout).ok()?;
    as_include_root(Path::new(dir.trim()))
}

fn as_include_root(dir: &Path) -> Option<PathBuf> {
    if dir.join("SDL3").join("SDL.h").exists() {
        return Some(dir.to_path_buf());
    }
    // `SDL3_INCLUDE_DIR` is also commonly set to the directory holding `SDL.h` directly.
    if dir.join("SDL.h").exists() {
        return dir.parent().map(Path::to_path_buf);
    }
    None
}
