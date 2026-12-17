use std::path::Path;

fn main() {
    println!("cargo:rustc-check-cfg=cfg(f3_has_boot)");
    println!("cargo:rerun-if-env-changed=F3RT_BOOT_RS");
    if let Some(path) = std::env::var_os("F3RT_BOOT_RS").filter(|path| !path.is_empty()) {
        println!("cargo:rerun-if-changed={}", Path::new(&path).display());
        println!("cargo:rustc-env=F3RT_BOOT_RS={}", path.to_string_lossy());
        println!("cargo:rustc-cfg=f3_has_boot");
    }
}
