mod common;
mod support;

use std::path::{Path, PathBuf};
use std::process::ExitStatus;

use f3recomp::base::image::Image;
use f3recomp::base::pc::PcMap;
use f3recomp::discover::selection::Tier;
use f3recomp::emit::decisions;
use f3recomp::emit::layout::{self, Func, Transfer};
use sha1::{Digest, Sha1};
use support::process;

#[test]
fn ram_certificate() {
    let is_ram = |pc: u32| pc >= 0x400000;
    let func = |pcs: Vec<u32>| Func {
        name: "test".to_string(),
        tier: Tier::Hot,
        pcs,
    };
    let check = |functions: &[Func], transfers: &PcMap<Transfer>| {
        layout::check(is_ram, functions, transfers)
    };
    let functions = [func(vec![0x1000]), func(vec![0x400000])];
    let chain = Transfer {
        direct: vec![0x400000],
        ..Transfer::default()
    };
    assert!(
        check(&functions, &PcMap::from([(0x1000, chain)])).is_err(),
        "chain to RAM"
    );
    let switch = Transfer {
        indirect: vec![0x400000],
        ..Transfer::default()
    };
    assert!(
        check(&functions, &PcMap::from([(0x1000, switch)])).is_err(),
        "switch to RAM"
    );
    assert!(
        check(&[func(vec![0x400000, 0x400002])], &PcMap::new()).is_err(),
        "multiple RAM instructions"
    );
    assert!(
        check(&[func(vec![0x400000])], &PcMap::new()).is_ok(),
        "single RAM instruction"
    );
}

fn emit(dir: &Path, args: &[String]) -> (ExitStatus, String) {
    let mut arguments = vec![
        "emit".to_string(),
        "--rom-dir".to_string(),
        dir.display().to_string(),
        "--output".to_string(),
        dir.join("out").display().to_string(),
    ];
    arguments.extend(args.iter().cloned());
    process::logged(env!("CARGO_BIN_EXE_f3recomp"), &arguments)
}

fn expect_error((status, output): (ExitStatus, String), diagnostic: &str) {
    assert!(!status.success(), "expected failure; {output}");
    assert!(output.contains(diagnostic), "{output}");
}

fn expect_success((status, output): &(ExitStatus, String)) {
    assert!(status.success(), "{output}");
}

fn strings(args: &[&str]) -> Vec<String> {
    process::strings(args)
}

#[test]
fn argument_errors() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    expect_error(emit(dir, &[]), "--config");
    let missing = dir.join("missing.toml").display().to_string();
    let config = vec!["--config".to_string(), missing];
    expect_error(emit(dir, &config), "missing.toml");
    let with = |extra: &[&str]| [config.clone(), strings(extra)].concat();
    expect_error(
        emit(dir, &with(&["--max-block-instructions", "0"])),
        "must be positive",
    );
    expect_error(
        emit(
            dir,
            &with(&["--profile-tiers", "tiers", "--profile-slim", "slim"]),
        ),
        "mutually exclusive",
    );
}

/// A ROM of vector table plus `instructions` at 0x400, and the config describing it.
struct Fixture {
    config: PathBuf,
    size: usize,
    crc: u32,
    sha: String,
}

fn fixture(dir: &Path, instructions: &[u16]) -> Fixture {
    let size = 0x400 + instructions.len() * 2;
    let mut bytes = vec![0u8; size];
    for vector in [26, 27] {
        bytes[4 * vector..4 * vector + 4].copy_from_slice(&0x400u32.to_be_bytes());
    }
    for (index, opcode) in instructions.iter().enumerate() {
        bytes[0x400 + index * 2..0x402 + index * 2].copy_from_slice(&opcode.to_be_bytes());
    }
    let crc = Image::new(0, bytes.clone()).crc32();
    let sha = Sha1::digest(&bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    std::fs::write(dir.join("program"), &bytes).unwrap();
    Fixture {
        config: dir.join("config.toml"),
        size,
        crc,
        sha,
    }
}

impl Fixture {
    fn config(&self, cpu: &str) -> Vec<String> {
        let Fixture { size, crc, sha, .. } = self;
        std::fs::write(
            &self.config,
            format!(
                r#"[game]
id = "fixture"
[rom]
size = {size}
interleave = 1
[[rom.lanes]]
file = "program"
size = {size}
crc = "{crc:08x}"
sha1 = "{sha}"
[sprites]
size = 0
[sprites_hi]
size = 0
[tiles]
size = 0
[tiles_hi]
size = 0
[sound]
size = 0
[samples]
size = 0
[cpu]
{cpu}
"#
            ),
        )
        .unwrap();
        vec!["--config".to_string(), self.config.display().to_string()]
    }
}

#[test]
fn interrupt_contract() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let fixture = fixture(dir, &[0x4ed0]);
    let run = |cpu: &str| emit(dir, &fixture.config(cpu));
    let result = run("");
    expect_error(result.clone(), "Unproven interrupt handlers");
    expect_error(result, "handler 0x400, site 0x400:");
    let result = run(r#"interrupt_handlers_trusted = "fixture evidence""#);
    expect_success(&result);
    assert!(
        result.1.contains("fixture evidence"),
        "summary includes evidence"
    );
    expect_error(
        run(r#"interrupt_handlers_trusted = """#),
        "expected non-empty evidence",
    );
    let result = run("interrupt_observes = []");
    expect_success(&result);
    assert!(
        result.1.contains("interrupt_observes = none"),
        "summary includes explicit empty set"
    );
}

#[test]
fn eager_flags_and_parity_certificates() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let fixture = fixture(dir, &[0x7000, 0x7200, 0x60fe]);
    let path = dir.join("decisions.tsv");
    let write = |out: &str, idle: &str| {
        let mut text = format!("{}\n", decisions::HEADER);
        for word in 0..0x200 {
            text.push_str(&format!(
                "0x{:06x}\tnative\t-\t-\t-\t-\tXNZVC\t-\t-\n",
                2 * word
            ));
        }
        text.push_str(&format!(
            "0x000400\tnative\t2\tnext\t-\tNZVC\t{out}\t-\t0x000402\n"
        ));
        text.push_str("0x000402\tnative\t2\tnext\t-\tNZVC\t-\t-\t0x000404\n");
        text.push_str(&format!(
            "0x000404\tnative\t2\tbranch:0x000404\t-\t-\t-\t{idle}\t0x000404\n"
        ));
        text.push_str("0x000400\tsprite-reset\t-\t-\t-\t-\t-\t-\t-\n");
        std::fs::write(&path, text).unwrap();
    };
    let succeeds = |args: Vec<String>, diagnostics: &[&str]| {
        let (status, log) = emit(dir, &args);
        assert!(
            status.success() && diagnostics.iter().all(|text| log.contains(text)),
            "{log}"
        );
    };
    let with = |config: Vec<String>, extra: &[&str]| [config, strings(extra)].concat();
    succeeds(
        with(fixture.config(""), &["--flags", "eager"]),
        &["Flag producers elided: 0 emitted"],
    );
    let parity = ["--parity-from", path.to_str().unwrap()];
    write("XNZVC", "spin");
    succeeds(
        with(fixture.config(""), &parity),
        &["Idle loops: 1 spin", "Flag producers elided: 1 emitted"],
    );
    write("-", "-");
    succeeds(
        with(fixture.config(""), &parity),
        &["Idle loops: 0 spin", "Flag producers elided: 2 emitted"],
    );
    let observed = fixture.config(r#"interrupt_observes = ["Z"]"#);
    expect_error(
        emit(dir, &with(observed, &parity)),
        "missing boundary flags at 0x400",
    );
    write("XNZVC", "poll");
    expect_error(
        emit(dir, &with(fixture.config(""), &parity)),
        "at 0x404: imported poll, expected spin",
    );
    expect_error(
        emit(
            dir,
            &with(
                fixture.config(""),
                &["--parity-from", path.to_str().unwrap(), "--flags", "eager"],
            ),
        ),
        "mutually exclusive",
    );
}

#[test]
fn sprite_artifacts_from_emit() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let fixture = fixture(
        dir,
        &[
            0x49f9, 0x0060, 0x0340, 0x425c, 0x425c, 0x322b, 0x000c, 0x7404, 0x0803, 0x0000, 0x6704,
            0xd242, 0x6002, 0x9242, 0x38c1, 0x4e75,
        ],
    );
    let (status, output) = emit(
        dir,
        &fixture.config(r#"interrupt_handlers_trusted = "synthetic handler""#),
    );
    assert!(status.success(), "{output}");
    let out = dir.join("out");
    assert!(
        out.join("sprite_groups.json").exists(),
        "sprite JSON written"
    );
    assert!(
        !out.join("sprite_groups.hpp").exists(),
        "retired C++ sprite header not written"
    );
    let rust = out.join("sprite_groups.rs");
    assert!(rust.exists(), "native Rust sprite table written");
    let rust = std::fs::read_to_string(&rust).unwrap();
    assert!(rust.contains("pc: 0x0000041c"), "{rust}");
    let check = format!(
        r#"#![allow(dead_code)]
mod groups {{
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct SpriteGroupWrite {{
        pub pc: u32,
        pub base: u8,
        pub lane: u8,
        pub group_class: u8,
        pub shift: u8,
        pub x_offset: u16,
        pub y_offset: u16,
    }}

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct SpriteGroupReset {{
        pub pc: u32,
        pub base: u8,
        pub offset: u16,
    }}
}}
{rust}
fn main() {{
    assert_eq!(WRITES.len(), 1);
    assert_eq!(WRITES[0].pc, 0x41c);
    assert_eq!(WRITES[0].lane, 1);
    assert_eq!(WRITES[0].x_offset, 0x0c);
}}
"#
    );
    common::run_rust(&check);
}
