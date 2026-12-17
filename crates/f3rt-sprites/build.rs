use std::env;
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rustc-check-cfg=cfg(f3_sprite_groups)");
    println!("cargo:rustc-check-cfg=cfg(f3_enhancements)");
    for (variable, cfg) in [
        ("F3_SPRITE_GROUPS_RS", "f3_sprite_groups"),
        ("F3_ENHANCEMENTS_RS", "f3_enhancements"),
    ] {
        println!("cargo:rerun-if-env-changed={variable}");
        let Some(path) = env::var_os(variable).filter(|path| !path.is_empty()) else {
            continue;
        };
        let path = PathBuf::from(path);
        let path = if path.is_absolute() {
            path
        } else {
            env::current_dir()
                .expect("resolve generated Rust table path against cwd")
                .join(path)
        };
        println!("cargo:rustc-env={variable}={}", path.display());
        println!("cargo:rerun-if-changed={}", path.display());
        println!("cargo:rustc-cfg={cfg}");
    }
}
