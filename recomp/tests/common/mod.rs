#![allow(dead_code)]

use std::path::PathBuf;
use std::process::Command;

use f3recomp::config::Config;

pub fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("recomp lives in the repository")
        .to_path_buf()
}

pub fn games_dir() -> PathBuf {
    repo_root().join("games")
}

fn pick<'a>(overrides: &[(&str, &'a str)], key: &str, default: &'a str) -> &'a str {
    overrides
        .iter()
        .find(|(name, _)| *name == key)
        .map_or(default, |(_, value)| value)
}

/// A minimal valid config. Overrides: `rom_size`, `rom_extra`, `lane_extra`, `regions`, `extra`.
pub fn fixture(overrides: &[(&str, &str)]) -> String {
    let regions = pick(overrides, "regions", "");
    let rom_size = pick(overrides, "rom_size", "0x1000");
    format!(
        "[game]\nid = \"fixture\"\n[rom]\nsize = {rom_size}\ninterleave = 1\n{}\
         [[rom.lanes]]\nfile = \"program\"\nsize = {rom_size}\ncrc = \"12345678\"\n\
         sha1 = \"0123456789abcdef0123456789abcdef01234567\"\n{}\
         [sprites_hi]\nsize = 0\n[tiles]\nsize = 0\n[tiles_hi]\nsize = 0\n[sound]\nsize = 0\n[samples]\nsize = 0\n{}{}",
        pick(overrides, "rom_extra", ""),
        pick(overrides, "lane_extra", ""),
        if regions.is_empty() {
            "[sprites]\nsize = 0\n"
        } else {
            regions
        },
        pick(overrides, "extra", ""),
    )
}

pub fn parse(source: &str) -> f3recomp::Result<Config> {
    Config::of_string("fixture/config.toml", source)
}

pub fn message(error: &f3recomp::Error) -> String {
    format!("{}: {}", error.where_, error.what)
}

pub fn assert_rejected<T: std::fmt::Debug>(result: f3recomp::Result<T>, expected: &str) {
    match result {
        Ok(value) => panic!("expected an error containing {expected:?}, got {value:?}"),
        Err(error) => {
            let message = message(&error);
            assert!(
                message.contains(expected),
                "expected {expected:?} in {message:?}"
            );
        }
    }
}

pub fn assert_config_rejected(source: &str, expected: &str) {
    assert_rejected(parse(source), expected);
}

pub fn unit_record(overrides: &[(&str, &str)]) -> String {
    format!(
        "[[video.emit_units]]\nname = {}\nstart = {}\nend = {}\n{} size = {}\n{}",
        pick(overrides, "name", "\"objects\""),
        pick(overrides, "start", "0x400"),
        pick(overrides, "stop", "0x40a"),
        pick(overrides, "register", "unit = \"a6\"\n"),
        pick(overrides, "size", "0x80"),
        pick(overrides, "extra", ""),
    )
}

pub const SPRITE_QUEUE: &str =
    "[[video.emit_units]]\nname = \"queue\"\nstart = [2, 4]\nend = [6, 8]\nunit = \"d0\"\n";

pub fn hold(overrides: &[(&str, &str)]) -> String {
    format!(
        "[[enhancements.flicker_hold]]\nname = {:?}\ngroup_writer = {}\nanchor_writer = {}\nperiod = {}\nfollow = {:?}\n",
        pick(overrides, "name", "object-shadow"),
        pick(overrides, "group_writer", "0x4010"),
        pick(overrides, "anchor_writer", "0x4020"),
        pick(overrides, "period", "2"),
        pick(overrides, "follow", "self"),
    )
}

pub fn enhancements_fixture(counter: &str, holds: &str) -> String {
    fixture(&[(
        "extra",
        &format!("[enhancements]\ngame_frame_counter = {counter}\n{holds}"),
    )])
}

/// Syntax-check C++ against the generated headers; `CXX` overrides the compiler (default `g++`).
pub fn compile_header(headers: &[(String, String)], source: &str, valid: bool) {
    let dir = tempfile::tempdir().unwrap();
    let mut files = vec![("check.cpp".to_string(), source.to_string())];
    files.extend(headers.iter().cloned());
    f3recomp::base::output::write(dir.path(), &files).unwrap();
    let compiler = std::env::var("CXX").unwrap_or_else(|_| "g++".to_string());
    let status = Command::new(compiler)
        .args(["-std=c++20", "-Werror", "-fsyntax-only", "-I"])
        .arg(repo_root().join("include"))
        .arg(dir.path().join("check.cpp"))
        .status()
        .expect("C++ compiler must be installed");
    assert_eq!(status.success(), valid, "C++ compilation");
}
