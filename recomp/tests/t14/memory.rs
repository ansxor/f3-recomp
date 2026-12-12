use crate::support::process;

/// Compare the inline load/store fast paths against the bus accessors over 400,000 random
/// accesses, including top-byte aliases, ROM/RAM edges, and write attribution.
#[test]
fn inline_memory_paths_match_the_bus() {
    let dir = tempfile::tempdir().expect("temporary directory");
    let binary = dir.path().join("memory.exe");
    let root = process::repo_root();
    process::run(
        "gcc",
        &[
            "-std=c11".to_string(),
            "-O2".to_string(),
            "-Wall".to_string(),
            "-Wextra".to_string(),
            "-Werror".to_string(),
            "-I".to_string(),
            root.join("include").display().to_string(),
            "-I".to_string(),
            process::recomp_dir().display().to_string(),
            process::tests_dir()
                .join("t14/memory.c")
                .display()
                .to_string(),
            "-o".to_string(),
            binary.display().to_string(),
        ],
        None,
        None,
    );
    process::run(binary.to_str().expect("UTF-8 path"), &[], None, None);
}
