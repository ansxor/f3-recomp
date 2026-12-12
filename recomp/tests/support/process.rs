//! Locating the repository and running compilers and compiled fixtures.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};

/// The repository root: the first ancestor holding the runtime headers.
pub fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .find(|dir| dir.join("include/f3rt/cpu_abi.h").is_file())
        .expect("cannot locate runtime headers")
        .to_path_buf()
}

/// The `recomp/` crate directory, which holds `cpu_ops.h` and `bitfield.h`.
pub fn recomp_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).to_path_buf()
}

pub fn tests_dir() -> PathBuf {
    recomp_dir().join("tests")
}

/// The C compiler for refinement and lowering syntax checks (`CC`, default `cc`).
pub fn cc() -> String {
    std::env::var("CC").unwrap_or_else(|_| "cc".to_string())
}

/// Run `command` to completion, with its stdout and stdin optionally redirected, and fail the
/// test if it exits unsuccessfully.
pub fn run(command: &str, args: &[String], stdin: Option<File>, stdout: Option<File>) {
    let mut process = Command::new(command);
    process.args(args);
    if let Some(stdin) = stdin {
        process.stdin(Stdio::from(stdin));
    }
    if let Some(stdout) = stdout {
        process.stdout(Stdio::from(stdout));
    }
    let status = process
        .status()
        .unwrap_or_else(|error| panic!("cannot run {command}: {error}"));
    assert!(
        status.success(),
        "Command failed: {command} {}",
        args.join(" ")
    );
}

pub fn strings(args: &[&str]) -> Vec<String> {
    args.iter().map(|arg| (*arg).to_string()).collect()
}

/// Run `command` capturing standard output; standard error is inherited.
pub fn output(command: &str, args: &[String]) -> (ExitStatus, String) {
    let output = Command::new(command)
        .args(args)
        .stderr(Stdio::inherit())
        .output()
        .unwrap_or_else(|error| panic!("cannot run {command}: {error}"));
    (
        output.status,
        String::from_utf8_lossy(&output.stdout).into_owned(),
    )
}

/// Run `command` capturing standard output and standard error together, as one log.
pub fn logged(command: &str, args: &[String]) -> (ExitStatus, String) {
    let output = Command::new(command)
        .args(args)
        .output()
        .unwrap_or_else(|error| panic!("cannot run {command}: {error}"));
    let mut log = String::from_utf8_lossy(&output.stdout).into_owned();
    log.push_str(&String::from_utf8_lossy(&output.stderr));
    (output.status, log)
}
