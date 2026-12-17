//! The JSON API of the `f3recomp` executable, end to end on a tiny fixture game: disasm, lower, coverage,
//! check-irq, decisions, rom-read, inspect, xref, flow and profile-merge.

#[path = "../api_common/mod.rs"]
mod common;

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use common::*;
use serde_json::{Value, json};
use tempfile::TempDir;

// ---- running the executable ----

struct Outcome {
    status: i32,
    out: Vec<u8>,
    err: Vec<u8>,
}

impl Outcome {
    fn out(&self) -> String {
        String::from_utf8(self.out.clone()).expect("UTF-8 stdout")
    }

    fn err(&self) -> String {
        String::from_utf8_lossy(&self.err).into_owned()
    }
}

fn run_with_input(args: &[&str], input: &str) -> Outcome {
    let mut child = Command::new(F3RECOMP)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn f3recomp");
    child
        .stdin
        .take()
        .expect("piped stdin")
        .write_all(input.as_bytes())
        .expect("write stdin");
    let output = child.wait_with_output().expect("wait for f3recomp");
    Outcome {
        status: output.status.code().unwrap_or(-1),
        out: output.stdout,
        err: output.stderr,
    }
}

fn run(args: &[&str]) -> Outcome {
    run_with_input(args, "")
}

fn succeed(args: &[&str]) -> String {
    let outcome = run(args);
    assert!(
        outcome.status == 0,
        "{} failed ({}): {}",
        args.join(" "),
        outcome.status,
        outcome.err()
    );
    outcome.out()
}

fn fails(containing: &str, args: &[&str]) {
    let outcome = run(args);
    assert_eq!(outcome.status, 1, "exit status");
    assert!(outcome.out.is_empty(), "stdout is empty");
    let err = outcome.err();
    assert!(
        containing.is_empty() || err.contains(containing),
        "expected {containing:?} in {err:?}"
    );
}

fn json_out(args: &[&str]) -> Value {
    parse_json(&succeed(args))
}

// ---- the fixture game ----

struct Fixture {
    dir: TempDir,
    rom: Vec<u8>,
    game: [String; 4],
}

impl Fixture {
    fn new() -> Fixture {
        let dir = scratch("cli");
        let rom = fixture_rom();
        let config = install_fixture(dir.path(), &rom);
        let game = [
            "--config".to_owned(),
            path_str(&config),
            "--rom-dir".to_owned(),
            path_str(dir.path()),
        ];
        Fixture { dir, rom, game }
    }

    fn crc(&self) -> u32 {
        rom_crc(&self.rom)
    }

    fn file(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    /// `before`, then the fixture's `--config`/`--rom-dir`, then `after`.
    fn args<'a>(&'a self, before: &[&'a str], after: &[&'a str]) -> Vec<&'a str> {
        let mut args = before.to_vec();
        args.extend(self.game.iter().map(String::as_str));
        args.extend_from_slice(after);
        args
    }

    fn run(&self, before: &[&str], after: &[&str]) -> Outcome {
        run(&self.args(before, after))
    }

    fn succeed(&self, before: &[&str], after: &[&str]) -> String {
        succeed(&self.args(before, after))
    }

    fn json(&self, before: &[&str], after: &[&str]) -> Value {
        json_out(&self.args(before, after))
    }

    fn fails(&self, containing: &str, before: &[&str], after: &[&str]) {
        fails(containing, &self.args(before, after));
    }

    fn profile_text(&self, hits: &[(u32, u32)]) -> String {
        let crc = self.crc();
        let mut text = format!("F3-BLOCK-PROFILE 1\nrom main {crc:08x} 00000000 00001000\n");
        for (pc, count) in hits {
            text.push_str(&format!("hit main {crc:08x} {pc:08x} {count}\n"));
        }
        text
    }

    fn profile_file(&self, name: &str, hits: &[(u32, u32)]) -> String {
        let path = self.file(name);
        write_file(&path, self.profile_text(hits));
        path_str(&path)
    }
}

fn check_ints(message: &str, expected: &[i64], actual: Vec<i64>) {
    assert_eq!(actual, expected, "{message}");
}

fn text_of_lines(lines: &[Value]) -> Vec<&str> {
    lines
        .iter()
        .map(|line| string(field("text", line)))
        .collect()
}

// ---- disasm ----

#[test]
fn disasm_text() {
    let fx = Fixture::new();
    let out = fx.succeed(&["disasm"], &["--pc", "0x400", "--count", "3"]);
    assert_eq!(
        out,
        "000400:  4bf9 0041 0000           lea $410000,a5\n\
         000406:  6100 0018                bsr $000420\n\
         00040a:  33fc 0001 004a 0000      move.w #1,$4a0000\n",
        "listing"
    );
}

#[test]
fn disasm_json() {
    let fx = Fixture::new();
    let json = fx.json(&["disasm"], &["--pc", "400", "--to", "0x420", "--json"]);
    let lines = items(&json);
    assert_eq!(
        text_of_lines(lines),
        [
            "lea $410000,a5",
            "bsr $000420",
            "move.w #1,$4a0000",
            "move.w $410010,d0",
            "jsr $000430",
            "rts"
        ],
        "text"
    );
    check_ints(
        "pcs",
        &[0x400, 0x406, 0x40a, 0x412, 0x418, 0x41e],
        lines.iter().map(|l| int(field("pc", l))).collect(),
    );
    let bsr = &lines[1];
    assert_eq!(string(field("bytes", bsr)), "61000018", "bytes");
    assert_eq!(string(field("op_name", bsr)), "Bsr", "op_name");
    assert_eq!(string(field("mnemonic", bsr)), "bsr", "mnemonic");
    assert_eq!(string(field("operands", bsr)), "$000420", "operands");
    check_ints("targets", &[0x420], ints(field("targets", bsr)));
    assert!(
        field("falls_through", bsr) != &json!(true),
        "bsr falls_through is reported by the flow graph"
    );
    assert!(field("escape", bsr).is_null(), "escape");
    let rts = &lines[5];
    assert_eq!(string(field("escape", rts)), "return", "rts escape");
    assert_eq!(int(field("length", rts)), 2, "length");
    let mov = &lines[3];
    match items(field("refs", mov)).as_slice() {
        [reference] => {
            assert_eq!(string(field("role", reference)), "read", "role");
            assert_eq!(int(field("target", reference)), 0x410010, "target");
            assert_eq!(int(field("size", reference)), 2, "size");
        }
        _ => panic!("expected one reference"),
    }
}

#[test]
fn disasm_a5() {
    let fx = Fixture::new();
    let json = fx.json(
        &["disasm"],
        &[
            "--pc", "0x420", "--count", "1", "--a5", "0x410000", "--json",
        ],
    );
    match items(field("refs", &items(&json)[0])).as_slice() {
        [reference] => {
            assert_eq!(
                int(field("target", reference)),
                0x410010,
                "resolved through a5"
            );
            assert_eq!(int(field("a5_disp", reference)), 0x10, "displacement kept");
        }
        _ => panic!("expected one reference"),
    }
}

#[test]
fn disasm_default_count() {
    let fx = Fixture::new();
    let out = fx.succeed(&["disasm"], &["--pc", "0x400"]);
    assert_eq!(out.trim().split('\n').count(), 16, "16 lines");
}

#[test]
fn disasm_hex() {
    let json = json_out(&[
        "disasm",
        "--pc",
        "0x1000",
        "--hex",
        "4e75 4afc 0efc00000504",
        "--json",
    ]);
    let lines = items(&json);
    assert_eq!(lines.len(), 3, "three lines");
    let illegal = &lines[1];
    assert_eq!(field("ok", illegal), &json!(false), "illegal is not ok");
    assert_eq!(string(field("reason", illegal)), "illegal-opcode", "reason");
    assert_eq!(int(field("vector", illegal)), 4, "vector");
    assert_eq!(string(field("text", illegal)), "dc.w $4afc", "illegal text");
    assert_eq!(
        string(field("text", &lines[2])),
        "cas2.l d0:d4,d0:d4,(d0):(d0)",
        "CAS2"
    );
    let truncated = json_out(&["disasm", "--pc", "0x1000", "--hex", "4e72", "--json"]);
    assert_eq!(
        string(field("reason", &items(&truncated)[0])),
        "truncated",
        "truncated"
    );
}

#[test]
fn disasm_errors() {
    let fx = Fixture::new();
    fails("--hex, or --config", &["disasm", "--pc", "0x400"]);
    fx.fails(
        "exclusive",
        &["disasm"],
        &["--pc", "0x400", "--count", "2", "--to", "0x410"],
    );
    fx.fails("even", &["disasm"], &["--pc", "0x401"]);
    fx.fails("outside the image", &["disasm"], &["--pc", "0x2000"]);
    let bad = fx.run(&["disasm"], &["--pc", "zz"]);
    assert!(
        bad.status != 0 && bad.status != 1 && bad.out.is_empty(),
        "unparsable addresses are command line errors"
    );
    fx.fails(
        "cannot be combined",
        &["disasm"],
        &["--pc", "0x400", "--hex", "4e75"],
    );
}

// ---- lower ----

#[test]
fn lower_json() {
    let fx = Fixture::new();
    let text = succeed(&["lower", "--pc", "0x1000", "--hex", "4e75"]);
    let json = json_out(&["lower", "--pc", "0x1000", "--hex", "4e75", "--json"]);
    assert_eq!(string(field("live_out", &json)), "XNZVC", "live_out");
    match items(field("instructions", &json)).as_slice() {
        [instruction] => {
            assert_eq!(
                string(field("c", instruction)),
                text,
                "c matches the text form"
            );
            assert_eq!(string(field("mnemonic", instruction)), "rts", "mnemonic");
        }
        _ => panic!("expected one instruction"),
    }
    let from_rom = fx.json(
        &["lower"],
        &[
            "--pc",
            "0x404",
            "--count",
            "2",
            "--json",
            "--live-out",
            "none",
        ],
    );
    assert_eq!(string(field("live_out", &from_rom)), "", "live_out none");
}

#[test]
fn lower_from_rom() {
    let fx = Fixture::new();
    let from_rom = fx.succeed(&["lower"], &["--pc", "0x406", "--live-out", "none"]);
    let from_hex = succeed(&[
        "lower",
        "--pc",
        "0x406",
        "--hex",
        "61000018",
        "--live-out",
        "none",
    ]);
    assert_eq!(from_hex, from_rom, "same C from ROM bytes and hex");
    let json = fx.json(&["lower"], &["--pc", "0x406", "--count", "2", "--json"]);
    assert_eq!(
        text_of_lines(items(field("instructions", &json))),
        ["bsr $000420", "move.w #1,$4a0000"],
        "listing"
    );
    fails("--hex, or --config", &["lower", "--pc", "0x400"]);
    fx.fails(
        "cannot be combined",
        &["lower", "--hex", "4e75"],
        &["--pc", "0x400"],
    );
}

#[test]
fn lower_unsupported() {
    fails("", &["lower", "--pc", "0x1000", "--hex", "06d00000"]);
    let json = json_out(&["lower", "--pc", "0x1000", "--hex", "06d00000", "--json"]);
    match items(field("instructions", &json)).as_slice() {
        [instruction] => {
            assert!(instruction.get("error").is_some(), "has an error");
            assert!(instruction.get("c").is_none(), "no C");
        }
        _ => panic!("expected one instruction"),
    }
}

// ---- coverage, check-irq, decisions ----

#[test]
fn coverage() {
    let fx = Fixture::new();
    assert_eq!(fx.succeed(&["coverage"], &[]), "total\t0\n", "text");
    let json = fx.json(&["coverage"], &["--json"]);
    assert_eq!(string(field("game", &json)), "fixture", "game");
    assert_eq!(field("unsupported", &json), &json!({}), "unsupported");
    assert_eq!(int(field("total", &json)), 0, "total");
}

#[test]
fn check_irq() {
    let fx = Fixture::new();
    assert_eq!(
        fx.succeed(&["check-irq"], &[]),
        "fixture [interrupt_observes=-] 0x500 Proven -\n",
        "text"
    );
    let json = fx.json(&["check-irq"], &["--json"]);
    assert_eq!(string(field("game", &json)), "fixture", "game");
    assert_eq!(
        string(field("interrupt_observes", &json)),
        "",
        "interrupt_observes"
    );
    match items(field("handlers", &json)).as_slice() {
        [handler] => {
            assert_eq!(int(field("handler", handler)), 0x500, "handler");
            assert_eq!(string(field("verdict", handler)), "proven", "verdict");
            assert_eq!(string(field("flags", handler)), "", "flags");
            assert_eq!(field("undeclared", handler), &json!(false), "undeclared");
        }
        _ => panic!("expected one handler"),
    }
}

#[test]
fn decisions() {
    let fx = Fixture::new();
    let text = fx.succeed(&["decisions"], &[]);
    assert!(
        text.starts_with(
            "pc\tdisposition\tlength\tflow\treads\twrites\tlive_out\tidle\tchain_candidates\n"
        ),
        "header first"
    );
    let json = fx.json(&["decisions"], &["--json"]);
    assert_eq!(string(field("game", &json)), "fixture", "game");
    assert_eq!(field("sprite_only", &json), &json!(false), "sprite_only");
    assert_eq!(items(field("columns", &json)).len(), 9, "columns");
    let rows = items(field("rows", &json));
    assert_eq!(
        rows.len(),
        text.trim().split('\n').count() - 1,
        "one row per text line"
    );
    let row = rows
        .iter()
        .find(|row| int(field("pc", row)) == 0x406)
        .expect("row for 0x406");
    assert_eq!(string(field("disposition", row)), "native", "disposition");
    assert_eq!(int(field("length", row)), 4, "length");
    assert_eq!(string(field("flow", row)), "branch:0x000420", "flow");
    assert!(field("idle", row).is_null(), "idle");
    check_ints(
        "chain candidates",
        &[0x420],
        ints(field("chain_candidates", row)),
    );
    let sprite_only = fx.json(&["decisions"], &["--sprite-only", "--json"]);
    assert_eq!(
        field("sprite_only", &sprite_only),
        &json!(true),
        "sprite_only flag"
    );
    assert_eq!(
        field("rows", &sprite_only),
        &json!([]),
        "no sprite writers in the fixture"
    );
}

// ---- rom-read ----

#[test]
fn rom_read() {
    let fx = Fixture::new();
    let json = fx.json(
        &["rom-read"],
        &["--region", "rom", "--addr", "0", "--len", "8"],
    );
    assert_eq!(string(field("bytes", &json)), "0041000000000400", "bytes");
    assert_eq!(int(field("size", &json)), 0x1000, "size");
    assert_eq!(string(field("region", &json)), "rom", "region");
    assert_eq!(
        fx.succeed(
            &["rom-read"],
            &[
                "--region", "rom", "--addr", "400", "--len", "6", "--format", "hex"
            ]
        ),
        "4bf900410000\n",
        "hex"
    );
    let raw = fx.run(
        &["rom-read"],
        &[
            "--region", "rom", "--addr", "0x400", "--len", "6", "--format", "raw",
        ],
    );
    assert_eq!(raw.status, 0, "raw status: {}", raw.err());
    assert_eq!(raw.out, fx.rom[0x400..0x406], "raw");
    let empty = fx.json(&["rom-read"], &["--region", "rom", "--len", "0"]);
    assert_eq!(string(field("bytes", &empty)).len(), 0, "empty read");
    fx.fails(
        "outside the region",
        &["rom-read"],
        &["--region", "rom", "--addr", "0xffe", "--len", "8"],
    );
    fx.fails(
        "unknown region",
        &["rom-read"],
        &["--region", "bogus", "--len", "1"],
    );
    fx.fails(
        "outside the region",
        &["rom-read"],
        &["--region", "sound", "--len", "1"],
    );
    assert!(
        fx.run(
            &["rom-read"],
            &["--region", "rom", "--len", "1", "--format", "xml"]
        )
        .status
            != 0,
        "rejects unknown formats"
    );
}

// ---- inspect ----

fn routine_entries(json: &Value) -> Vec<i64> {
    items(field("routines", json))
        .iter()
        .map(|r| int(field("entry", r)))
        .collect()
}

fn routine(json: &Value, entry: i64) -> &Value {
    items(field("routines", json))
        .iter()
        .find(|r| int(field("entry", r)) == entry)
        .unwrap_or_else(|| panic!("no routine at {entry:#x}"))
}

#[test]
fn inspect() {
    let fx = Fixture::new();
    let json = fx.json(&["inspect"], &["--json"]);
    assert_eq!(string(field("game", &json)), "fixture", "game");
    assert_eq!(int(field("rom_size", &json)), 0x1000, "rom_size");
    assert_eq!(
        string(field("rom_sha256", &json)),
        sha256_hex(&fx.rom),
        "rom_sha256"
    );
    assert_eq!(
        string(field("rom_crc32", &json)),
        format!("{:08x}", fx.crc()),
        "rom_crc32"
    );
    assert_eq!(int(field("a5", &json)), 0x410000, "a5 detected");
    assert_eq!(
        string(field("source", field("a5_info", &json))),
        "detected",
        "a5 source"
    );
    let vectors = items(field("vectors", &json));
    assert_eq!(vectors.len(), 63, "63 vectors");
    let named = |name: &str| {
        vectors
            .iter()
            .find(|v| string(field("name", v)) == name)
            .unwrap_or_else(|| panic!("no vector {name}"))
    };
    assert_eq!(int(field("target", named("reset"))), 0x400, "reset");
    assert_eq!(int(field("number", named("reset"))), 1, "reset number");
    assert_eq!(int(field("target", named("irq2"))), 0x500, "irq2");
    assert_eq!(int(field("number", named("irq2"))), 26, "irq2 number");
    assert_eq!(int(field("number", named("trap0"))), 32, "trap0 number");
    assert_eq!(
        field("valid", named("irq1")),
        &json!(false),
        "empty vector is invalid"
    );
    assert_eq!(
        field("valid", named("reset")),
        &json!(true),
        "reset is valid"
    );
    assert_eq!(int(field("routine_count", &json)), 4, "routine_count");
    check_ints(
        "entries",
        &[0x400, 0x420, 0x430, 0x500],
        routine_entries(&json),
    );
    let reset = routine(&json, 0x400);
    assert_eq!(string(field("kind", reset)), "vector", "reset kind");
    assert_eq!(strs(field("vectors", reset)), ["reset"], "reset vectors");
    assert_eq!(int(field("instructions", reset)), 6, "reset instructions");
    assert_eq!(int(field("bytes", reset)), 32, "reset bytes");
    check_ints(
        "reset callees",
        &[0x420, 0x430],
        ints(field("callees", reset)),
    );
    let leaf = routine(&json, 0x420);
    assert_eq!(string(field("kind", leaf)), "call", "call kind");
    check_ints("callers", &[0x400], ints(field("callers", leaf)));
    assert_eq!(field("ranges", leaf), &json!([[0x420, 0x42c]]), "ranges");
    assert_eq!(
        strs(field("vectors", routine(&json, 0x500))),
        ["irq2", "irq3"],
        "irq2 and irq3 share one handler"
    );
    assert!(leaf.get("hits").is_none(), "no profile means no hits");
    assert!(field("profile", &json).is_null(), "profile is null");
    match items(field("unresolved_indirect_sites", &json)).as_slice() {
        [site] => {
            assert_eq!(int(field("pc", site)), 0x434, "site");
            assert_eq!(int(field("routine", site)), 0x430, "routine");
            assert_eq!(string(field("text", site)), "jsr (a0)", "text");
        }
        _ => panic!("expected one unresolved site"),
    }
    assert_eq!(field("ram_code", &json), &json!([]), "ram_code");
    let by_kind = field("by_kind", field("summary", &json));
    assert_eq!(int(field("vector", by_kind)), 2, "summary vectors");
    assert_eq!(int(field("call", by_kind)), 2, "summary calls");
}

#[test]
fn inspect_only_infers_a5_from_known_addresses() {
    let mut fx = Fixture::new();
    // MOVEA.L $410000,A5 loads an unknown pointer, not the address of its slot.
    fx.rom[0x400..0x402].copy_from_slice(&0x2a79u16.to_be_bytes());
    install_fixture(fx.dir.path(), &fx.rom);
    let indirect = fx.json(&["inspect"], &["--json"]);
    assert_eq!(field("a5", &indirect), &Value::Null);
    assert_eq!(pcs(&xref(&fx, "410010")), [0x412]);

    // LEA $1e(PC),A5; NOP
    fx.rom[0x400..0x406].copy_from_slice(&words(&[0x4bfa, 0x001e, 0x4e71]));
    install_fixture(fx.dir.path(), &fx.rom);
    let relative = fx.json(&["inspect"], &["--json"]);
    assert_eq!(int(field("a5", &relative)), 0x420);
}

#[test]
fn inspect_options() {
    let fx = Fixture::new();
    let summary = fx.json(&["inspect"], &["--json", "--summary"]);
    assert!(summary.get("routines").is_none(), "no routines");
    assert_eq!(int(field("routine_count", &summary)), 4, "count remains");
    let a5 = fx.json(&["inspect"], &["--json", "--a5", "0x400100", "--summary"]);
    assert_eq!(int(field("a5", &a5)), 0x400100, "explicit a5");
    assert_eq!(
        string(field("source", field("a5_info", &a5))),
        "explicit",
        "source"
    );
    let profile = fx.profile_file(
        "inspect.profile",
        &[(0x400, 1), (0x420, 3), (0x426, 4), (0x42a, 3)],
    );
    let with_profile = fx.json(&["inspect"], &["--json", "--profile-tiers", &profile]);
    let leaf = routine(&with_profile, 0x420);
    assert_eq!(field("entry_hits", leaf), &json!(3), "entry hits");
    assert_eq!(field("hits", leaf), &json!(10), "routine hits");
    assert_eq!(
        field("hits", routine(&with_profile, 0x500)),
        &json!(0),
        "unexecuted routine"
    );
    assert_eq!(
        int(field("identities", field("profile", &with_profile))),
        1,
        "profile identities"
    );
    let slim = fx.json(&["inspect"], &["--json", "--profile-slim", &profile]);
    assert_eq!(slim, with_profile, "slim reads the same profile");
    fx.fails(
        "mutually exclusive",
        &["inspect"],
        &["--profile-tiers", &profile, "--profile-slim", &profile],
    );
    let other = fx.file("other.profile");
    write_file(
        &other,
        "F3-BLOCK-PROFILE 1\nrom main 00000001 00000000 00001000\nhit main 00000001 00000400 1\n",
    );
    fx.fails(
        "lacks matching main ROM",
        &["inspect"],
        &["--profile-tiers", &path_str(&other)],
    );
}

#[test]
fn inspect_saturates_routine_hits() {
    let fx = Fixture::new();
    let profile = fx.file("max.profile");
    let mut text = fx.profile_text(&[(0x426, 1)]);
    text.push_str(&format!(
        "hit main {:08x} 00000420 {}\n",
        fx.crc(),
        u64::MAX
    ));
    write_file(&profile, text);
    let report = fx.json(
        &["inspect"],
        &["--json", "--profile-tiers", &path_str(&profile)],
    );
    let leaf = routine(&report, 0x420);
    assert_eq!(int(field("hits", leaf)), i64::MAX);
}

#[test]
fn inspect_text() {
    let fx = Fixture::new();
    let out = fx.succeed(&["inspect"], &[]);
    for expected in [
        "game\tfixture",
        "a5\t0x410000",
        "26\tirq2\t0x000500",
        "0x000420\tcall\t3",
    ] {
        assert!(
            out.contains(expected),
            "expected {expected:?} in the text form"
        );
    }
}

// ---- xref ----

fn xref_with(fx: &Fixture, target: &str, extra: &[&str]) -> Value {
    let mut after = vec!["--target", target, "--json"];
    after.extend_from_slice(extra);
    fx.json(&["xref"], &after)
}

fn xref(fx: &Fixture, target: &str) -> Value {
    xref_with(fx, target, &[])
}

fn refs(json: &Value) -> &Vec<Value> {
    items(field("refs", json))
}

fn pcs(json: &Value) -> Vec<i64> {
    refs(json).iter().map(|r| int(field("pc", r))).collect()
}

#[test]
fn xref_targets() {
    let fx = Fixture::new();
    let io = xref(&fx, "io");
    check_ints("io region", &[0x40a], pcs(&io));
    let row = &refs(&io)[0];
    assert_eq!(string(field("role", row)), "write", "role");
    assert_eq!(string(field("op_name", row)), "Move", "op_name");
    assert_eq!(string(field("text", row)), "move.w #1,$4a0000", "text");
    assert_eq!(int(field("target", row)), 0x4a0000, "target");
    assert_eq!(int(field("routine", row)), 0x400, "routine");
    assert!(row.get("hits").is_none(), "no profile no hits");
    check_ints("absolute address", &[0x40a], pcs(&xref(&fx, "4a0000")));
    check_ints(
        "dollar address inside a word access",
        &[0x40a],
        pcs(&xref(&fx, "$4a0001")),
    );
    check_ints(
        "a5 offset resolves through the detected base",
        &[0x412, 0x420, 0x426],
        pcs(&xref(&fx, "a5+0x10")),
    );
    check_ints(
        "a5 offset with spaces and dollar",
        &[0x412, 0x420, 0x426],
        pcs(&xref(&fx, "a5 + $10")),
    );
    check_ints(
        "absolute address of the same variable",
        &[0x412, 0x420, 0x426],
        pcs(&xref(&fx, "0x410010")),
    );
    check_ints(
        "work RAM mirror",
        &[0x412, 0x420, 0x426],
        pcs(&xref(&fx, "0x430010")),
    );
    check_ints(
        "range",
        &[0x400, 0x412, 0x420, 0x426, 0x430],
        pcs(&xref(&fx, "410000-41ffff")),
    );
    check_ints(
        "named ram region",
        &[0x400, 0x412, 0x420, 0x426, 0x430],
        pcs(&xref(&fx, "ram")),
    );
    check_ints("code addresses", &[0x406], pcs(&xref(&fx, "0x420")));
    check_ints("unreferenced", &[], pcs(&xref(&fx, "0x4a0100")));
    check_ints(
        "a5 hex address is not an offset",
        &[],
        pcs(&xref(&fx, "a50000")),
    );
}

#[test]
fn xref_distinguishes_hex_ranges_from_a5_offsets() {
    let fx = Fixture::new();
    let range = xref(&fx, "a50000-a5ffff");
    assert_eq!(
        range["match"],
        json!({"kind":"range", "start":0xa50000, "end":0xa5ffff})
    );
    assert_eq!(xref(&fx, "a5-10")["match"]["offset"], -16);
}

#[test]
fn xref_roles() {
    let fx = Fixture::new();
    let roles = |target: &str, role: &str| -> Vec<String> {
        refs(&xref_with(&fx, target, &["--role", role]))
            .iter()
            .map(|r| string(field("role", r)).to_owned())
            .collect()
    };
    assert_eq!(roles("a5+0x10", "read"), ["read", "read"], "read");
    assert_eq!(roles("a5+0x10", "write"), ["write"], "write");
    assert_eq!(roles("0x420", "call"), ["call"], "call");
    assert_eq!(roles("0x420", "branch"), Vec::<String>::new(), "branch");
    assert_eq!(roles("0x430", "call"), ["call"], "call to jsr");
    assert_eq!(roles("410000", "lea"), ["lea"], "lea");
    assert_eq!(
        roles("ram", "all"),
        ["lea", "read", "write", "read", "read"],
        "all"
    );
    assert_eq!(
        roles("a5+0x10", "rmw"),
        Vec::<String>::new(),
        "rmw is separate"
    );
    fx.fails(
        "unknown --role",
        &["xref"],
        &["--target", "io", "--role", "bogus"],
    );
}

#[test]
fn xref_matches_each_byte_across_work_ram_mirrors() {
    let fx = Fixture::new();
    assert_eq!(
        pcs(&xref(&fx, "41ffff-430010")),
        [0x400, 0x412, 0x420, 0x426]
    );
    // The word at $10(A5) spans $41ffff and $420000, aliasing $400000.
    assert_eq!(
        pcs(&xref_with(&fx, "400000", &["--a5", "41ffef"])),
        [0x420, 0x426]
    );
}

#[test]
fn xref_limit() {
    let fx = Fixture::new();
    let limited = xref_with(&fx, "a5+0x10", &["--limit", "1"]);
    assert_eq!(int(field("total", &limited)), 3, "total");
    assert_eq!(field("truncated", &limited), &json!(true), "truncated");
    assert_eq!(refs(&limited).len(), 1, "returned");
    let all = xref(&fx, "a5+0x10");
    assert_eq!(field("truncated", &all), &json!(false), "not truncated");
}

#[test]
fn xref_hits_and_a5() {
    let fx = Fixture::new();
    let profile = fx.profile_file("xref.profile", &[(0x40a, 9), (0x420, 2)]);
    let json = fx.json(
        &["xref"],
        &["--target", "io", "--json", "--profile-slim", &profile],
    );
    assert_eq!(field("hits", &refs(&json)[0]), &json!(9), "hits");
    // Without a base register only displacement operands can match an a5 offset.
    let unknown = fx.json(&["xref"], &["--target", "a5+0x10", "--json", "--a5", "0"]);
    check_ints("explicit zero base", &[0x420, 0x426], pcs(&unknown));
    let moved = fx.json(
        &["xref"],
        &["--target", "a5+0x10", "--json", "--a5", "0x400000"],
    );
    check_ints(
        "explicit base moves the resolved address",
        &[0x420, 0x426],
        pcs(&moved),
    );
    let text = fx.succeed(&["xref"], &["--target", "io"]);
    assert_eq!(
        text,
        "pc\troutine\trole\ttarget\thits\ttext\n0x00040a\t0x000400\twrite\t0x4a0000\t-\tmove.w #1,$4a0000\n",
        "text form"
    );
    fx.fails("cannot read", &["xref"], &["--target", "nonsense"]);
    fx.fails("below its start", &["xref"], &["--target", "500-400"]);
}

// ---- flow ----

fn flow_with(fx: &Fixture, target: &str, extra: &[&str]) -> Value {
    let mut after = vec!["--target", target, "--json"];
    after.extend_from_slice(extra);
    fx.json(&["flow"], &after)
}

fn flow(fx: &Fixture, target: &str) -> Value {
    flow_with(fx, target, &[])
}

fn sites(json: &Value, key: &str) -> Vec<i64> {
    items(field(key, json))
        .iter()
        .map(|e| int(field("site", e)))
        .collect()
}

fn routines(json: &Value, key: &str) -> Vec<i64> {
    items(field(key, json))
        .iter()
        .map(|e| int(field("routine", e)))
        .collect()
}

fn unresolved_pcs(json: &Value) -> Vec<i64> {
    items(field("unresolved", json))
        .iter()
        .map(|s| int(field("pc", s)))
        .collect()
}

#[test]
fn flow_json() {
    let fx = Fixture::new();
    let reset = flow(&fx, "reset");
    assert_eq!(int(field("entry", &reset)), 0x400, "entry");
    assert_eq!(field("exact", &reset), &json!(true), "exact");
    assert_eq!(string(field("kind", &reset)), "vector", "kind");
    check_ints("callers", &[], routines(&reset, "callers"));
    check_ints("callees", &[0x420, 0x430], routines(&reset, "callees"));
    check_ints("call sites", &[0x406, 0x418], sites(&reset, "callees"));
    let callee = &items(field("callees", &reset))[0];
    assert_eq!(string(field("kind", callee)), "call", "edge kind");
    assert_eq!(field("repeated", callee), &json!(false), "repeated");
    assert_eq!(
        field("children", callee),
        &json!([]),
        "leaf has no children"
    );
    match items(field("unresolved", &reset)).as_slice() {
        [site] => assert_eq!(
            int(field("pc", site)),
            0x434,
            "unresolved site reached through the callee tree"
        ),
        _ => panic!("expected one unresolved site"),
    }
    let shallow = flow_with(&fx, "reset", &["--depth", "1"]);
    check_ints(
        "depth 1 still lists the unresolved callee",
        &[0x434],
        unresolved_pcs(&shallow),
    );
    let none = flow_with(&fx, "0x400", &["--depth", "0"]);
    check_ints("depth 0", &[], routines(&none, "callees"));
    check_ints(
        "depth 0 unresolved is limited to the routine",
        &[],
        unresolved_pcs(&none),
    );
    let own = flow_with(&fx, "0x430", &["--depth", "0"]);
    check_ints(
        "depth 0 keeps the routine's own unresolved sites",
        &[0x434],
        unresolved_pcs(&own),
    );
}

#[test]
fn flow_marks_repeated_callees_at_the_depth_limit() {
    let mut fx = Fixture::new();
    // Redirect the second call to the same routine as the first.
    fx.rom[0x41a..0x41e].copy_from_slice(&0x420u32.to_be_bytes());
    install_fixture(fx.dir.path(), &fx.rom);
    let tree = flow_with(&fx, "reset", &["--depth", "1"]);
    assert_eq!(routines(&tree, "callees"), [0x420, 0x420]);
    let edges = items(field("callees", &tree));
    assert_eq!(field("repeated", &edges[0]), &json!(false));
    assert_eq!(field("repeated", &edges[1]), &json!(true));
}

#[test]
fn flow_callers() {
    let fx = Fixture::new();
    let leaf = flow(&fx, "0x420");
    check_ints("callers", &[0x400], routines(&leaf, "callers"));
    check_ints("caller site", &[0x406], sites(&leaf, "callers"));
    let inside = flow(&fx, "0x426");
    assert_eq!(int(field("entry", &inside)), 0x420, "owning routine");
    assert_eq!(field("exact", &inside), &json!(false), "not exact");
    assert_eq!(int(field("pc", &inside)), 0x426, "pc");
    let handler = flow(&fx, "irq2");
    assert_eq!(int(field("entry", &handler)), 0x500, "irq2");
    assert_eq!(
        strs(field("vectors", &handler)),
        ["irq2", "irq3"],
        "vector names"
    );
    assert_eq!(
        int(field("entry", &flow(&fx, "Vector:RESET"))),
        0x400,
        "case-insensitive vector:"
    );
}

#[test]
fn flow_dispatch() {
    let fx = Fixture::new();
    let json = flow(&fx, "?dispatch");
    assert_eq!(field("dispatch", &json), &json!(true), "dispatch");
    check_ints(
        "callers are the unresolved sites",
        &[0x434],
        sites(&json, "callers"),
    );
    check_ints("owning routine", &[0x430], routines(&json, "callers"));
    check_ints("no dispatch-only routines", &[], routines(&json, "callees"));
    assert_eq!(
        string(field("text", &items(field("unresolved", &json))[0])),
        "jsr (a0)",
        "text"
    );
    let profile = fx.profile_file("flow.profile", &[(0x400, 1), (0x500, 1), (0x440, 1)]);
    let hit = fx.json(
        &["flow"],
        &[
            "--target",
            "?dispatch",
            "--json",
            "--profile-tiers",
            &profile,
        ],
    );
    check_ints(
        "routines entered only through dispatch",
        &[0x440],
        routines(&hit, "callees"),
    );
}

#[test]
fn flow_errors() {
    let fx = Fixture::new();
    fx.fails(
        "not inside any discovered routine",
        &["flow"],
        &["--target", "0x800"],
    );
    fx.fails("cannot read", &["flow"], &["--target", "nonsense"]);
    fx.fails("negative", &["flow"], &["--target", "reset", "--depth=-1"]);
}

#[test]
fn flow_text() {
    let fx = Fixture::new();
    let out = fx.succeed(&["flow"], &["--target", "reset"]);
    assert_eq!(
        out,
        "target reset entry 0x000400 kind vector\ncallers\ncallees\n  0x000420 call at 0x000406\n  0x000430 call at 0x000418\nunresolved\n  0x000434 in 0x000430 jsr (a0)\n",
        "text"
    );
}

// ---- profile-merge ----

#[test]
fn profile_merge() {
    let fx = Fixture::new();
    let left = fx.profile_file("left.profile", &[(0x400, 2), (0x420, 1)]);
    let right = fx.profile_file("right.profile", &[(0x420, 4), (0x500, 1)]);
    let output_path = fx.file("merged.profile");
    let output = path_str(&output_path);
    let json = json_out(&[
        "profile-merge",
        "--output",
        &output,
        &left,
        &right,
        "--json",
    ]);
    assert_eq!(string(field("output", &json)), output, "output");
    assert_eq!(int(field("inputs", &json)), 2, "inputs");
    assert_eq!(int(field("roms", &json)), 1, "roms");
    assert_eq!(int(field("ever_executed", &json)), 3, "ever_executed");
    assert_eq!(int(field("cold_misses", &json)), 0, "cold_misses");
    assert_eq!(
        read_file(&output_path),
        fx.profile_text(&[(0x400, 2), (0x420, 5), (0x500, 1)]),
        "file"
    );
    let merged = fx.json(&["inspect"], &["--json", "--profile-tiers", &output]);
    assert_eq!(
        field("entry_hits", routine(&merged, 0x420)),
        &json!(5),
        "usable as a profile"
    );
    assert_eq!(
        succeed(&["profile-merge", "--output", &output, &left, &right]),
        format!("merged 2 profiles into {output}\n"),
        "text form"
    );
    fails(
        "duplicate input",
        &["profile-merge", "--output", &output, &left, &left],
    );
    let garbage = fx.file("garbage.profile");
    write_file(&garbage, "garbage\n");
    fails(
        "unsupported block profile",
        &["profile-merge", "--output", &output, &path_str(&garbage)],
    );
}
