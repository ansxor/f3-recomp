use std::env;
use std::path::PathBuf;

fn main() {
    println!("cargo:rustc-check-cfg=cfg(has_rom_manifest)");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=F3RT_ROM_MANIFEST_RS");
    let Some(path) = env::var_os("F3RT_ROM_MANIFEST_RS").filter(|value| !value.is_empty()) else {
        return;
    };
    let path = PathBuf::from(path);
    let path = if path.is_absolute() {
        path
    } else {
        env::current_dir()
            .expect("resolve F3RT_ROM_MANIFEST_RS against cwd")
            .join(path)
    };
    println!("cargo:rerun-if-changed={}", path.display());
    println!("cargo:rustc-env=F3RT_ROM_MANIFEST_RS={}", path.display());
    println!("cargo:rustc-cfg=has_rom_manifest");
}
