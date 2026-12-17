mod common;

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::LazyLock;

use f3recomp::analyse::sprite::groups::{
    ABSENT, Classification, ClassificationKind, Groups, Lane, SHIFT, Writer,
};
use f3recomp::analyse::sprite::trace::{self, Seed};
use f3recomp::analyse::sprite::value::Field;
use f3recomp::base::image::Image;
use f3recomp::base::pc::{PcMap, PcSet};
use f3recomp::config::{Config, Game};
use f3recomp::discover::code_space::CodeSpace;
use f3recomp::discover::discovery;
use f3recomp::discover::program::{Program, Seeds};
use f3recomp::emit::decisions;
use f3recomp::m68k::decode::{self, Decoded};

fn root() -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("repository root")
        .to_path_buf();
    assert!(
        root.join("games/landmakrj/config.toml").exists(),
        "repository root unavailable"
    );
    root
}

fn config_path(id: &str) -> String {
    root()
        .join(format!("games/{id}/config.toml"))
        .to_str()
        .expect("UTF-8 path")
        .to_string()
}

fn rom_dir(id: &str) -> PathBuf {
    let base =
        std::env::var_os("F3_RECOMP_ROM_ROOT").map_or_else(|| root().join("roms"), PathBuf::from);
    base.join(id)
}

fn fixture(hex: &str) -> impl Fn(&[Seed]) -> Groups {
    let code: Vec<u8> = (0..hex.len() / 2)
        .map(|index| u8::from_str_radix(&hex[index * 2..index * 2 + 2], 16).unwrap())
        .collect();
    let entry = 0x400u32;
    let mut bytes = vec![0u8; entry as usize];
    bytes.extend(code);
    let rom = Image::new(0, bytes);
    let mut decoded = PcMap::new();
    let mut pc = entry;
    while rom.contains(pc) {
        match decode::at(&rom, pc) {
            Decoded::Insn(insn) => {
                pc += insn.length;
                decoded.insert(insn.pc, Decoded::Insn(insn));
            }
            other => panic!("invalid fixture instruction at {pc:#x}: {other:?}"),
        }
    }
    let config = Config::load(&config_path("landmakrj")).expect("landmakrj config");
    let game = Game {
        config: config.clone(),
        rom,
        exclusions: Vec::new(),
    };
    let functions: PcSet = [entry].into_iter().collect();
    let program = Program {
        space: CodeSpace::of_game(&game, Vec::new()),
        game,
        decoded,
        functions: functions.clone(),
        tables: PcMap::new(),
        seeds: Seeds {
            vectors: functions,
            configured: PcSet::new(),
            ram_entries: PcSet::new(),
            ram_exits: PcSet::new(),
        },
    };
    move |writers: &[Seed]| trace::run(&program, &config, writers).expect("trace")
}

fn check_writers(expected: &[(u32, (u32, i64, i64))], groups: &Groups) {
    let actual: Vec<(u32, (u32, i64, i64))> = groups
        .writers
        .iter()
        .map(|w| (w.pc, (w.lane.bits(), w.x_offset, w.y_offset)))
        .collect();
    assert_eq!(expected, actual.as_slice(), "writer PCs and lanes");
}

fn check_writer(groups: &Groups, base: u8, cursor: u8, class: u32, rigid: bool, pc: u32) {
    let w = groups
        .writer(pc)
        .unwrap_or_else(|| panic!("missing writer at {pc:#x}"));
    assert_eq!(
        (base, cursor, class),
        (w.base, w.cursor_reg, w.group_class),
        "base, cursor, class"
    );
    assert_eq!(rigid, w.rigid, "rigid");
}

#[test]
fn branch_and_cursor_union() {
    let result = fixture("49f900600340425c425c322b000c7404080300006704d2426002924238c14e75")(&[]);
    check_writers(&[(0x41c, (1, 0x0c, ABSENT))], &result);
    check_writer(&result, 11, 12, 1, true, 0x41c);
    assert_eq!(Some(1), result.stat("resolved_writers"));
    let rows: String = result
        .decision_rows()
        .into_iter()
        .map(|(_, row)| row)
        .collect();
    assert!(rows.contains("0x00041c\tsprite-writer"), "{rows}");
}

#[test]
fn forced_lane() {
    let trace = fixture("322b000c32c14e75");
    check_writers(&[], &trace(&[]));
    check_writers(
        &[(0x404, (1, 0x0c, ABSENT))],
        &trace(&[Seed {
            pc: 0x404,
            lane: Some(Lane::X),
        }]),
    );
}

fn load_seeds(text: &str) -> f3recomp::Result<Vec<Seed>> {
    let dir = tempfile::tempdir().expect("scratch directory");
    let path = dir.path().join("seeds.json");
    std::fs::write(&path, text).expect("write seeds");
    trace::load_writer_seeds(path.to_str().expect("UTF-8 path"))
}

#[test]
fn writer_seed_json() {
    let pcs: Vec<u32> = load_seeds("[1052, 1054]")
        .unwrap()
        .iter()
        .map(|seed| seed.pc)
        .collect();
    assert_eq!(vec![0x41c, 0x41e], pcs, "array PCs");
    let seeds = load_seeds(r#"{"writers": [{"pc": 1052, "lane": "xy"}]}"#).unwrap();
    assert_eq!(
        vec![Seed {
            pc: 0x41c,
            lane: Some(Lane::XY)
        }],
        seeds
    );
    let rejected = |data: &str, message: &str| match load_seeds(data) {
        Err(error) => assert!(
            error.what.contains(message),
            "{} lacks {message}",
            error.what
        ),
        Ok(_) => panic!("invalid seed was accepted"),
    };
    rejected("[1049]", "even");
    rejected(r#"{"writers": ["x"]}"#, "invalid sprite writer");
}

const RUST_TYPES: &str = "#![allow(dead_code)]
mod groups {
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct SpriteGroupWrite {
        pub pc: u32,
        pub base: u8,
        pub lane: u8,
        pub group_class: u8,
        pub shift: u8,
        pub x_offset: u16,
        pub y_offset: u16,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct SpriteGroupReset {
        pub pc: u32,
        pub base: u8,
        pub offset: u16,
    }
}
";

/// Compile the native Rust table and check every rendered value.
fn compile_rust_table(result: &Groups) {
    let mut assertions = format!(
        "assert_eq!(WRITES.len(), {});\nassert_eq!(RESETS.len(), {});\n",
        result.writers.len(),
        result.resets.len()
    );
    for (i, w) in result.writers.iter().enumerate() {
        assertions.push_str(&format!(
            "assert_eq!((i64::from(WRITES[{i}].pc), i64::from(WRITES[{i}].base), i64::from(WRITES[{i}].lane), i64::from(WRITES[{i}].group_class), i64::from(WRITES[{i}].shift), i64::from(WRITES[{i}].x_offset), i64::from(WRITES[{i}].y_offset)), ({}i64, {}i64, {}i64, {}i64, {}i64, {}i64, {}i64));\n",
            w.pc,
            w.base,
            w.lane.bits(),
            w.group_class,
            SHIFT,
            w.x_offset,
            w.y_offset
        ));
    }
    for (i, r) in result.resets.iter().enumerate() {
        assertions.push_str(&format!(
            "assert_eq!((i64::from(RESETS[{i}].pc), i64::from(RESETS[{i}].base), i64::from(RESETS[{i}].offset)), ({}i64, {}i64, {}i64));\n",
            r.pc, r.base, r.offset
        ));
    }
    let source = format!(
        "{RUST_TYPES}\n{}\nfn main() {{\n{assertions}}}\n",
        result.render_rs()
    );
    common::run_rust(&source);
}

#[test]
fn empty_table() {
    compile_rust_table(&Groups::make(
        "empty",
        0,
        0,
        0,
        Vec::new(),
        Vec::new(),
        Vec::new(),
    ));
}

#[test]
fn rust_table() {
    let empty = Groups::empty();
    assert_eq!(
        empty.render_rs(),
        "// Generated from user-supplied ROM. Do not commit.\n\
         pub const WRITES: &[crate::groups::SpriteGroupWrite] = &[];\n\
         pub const RESETS: &[crate::groups::SpriteGroupReset] = &[];\n"
    );
    let reset = Classification {
        pc: 0xa2fe,
        base: 14,
        offset: 0x44,
        kind: ClassificationKind::Reset,
        instruction: "move.w d0,(a6)".to_string(),
        evidence: "constant".to_string(),
    };
    let result = Groups::make(
        "commandw",
        0,
        0,
        0,
        vec![Writer {
            pc: 0x9c90,
            cursor_reg: 12,
            base: 14,
            lane: Lane::XY,
            x_offset: 0x44,
            y_offset: 0x46,
            group_class: 2,
            rigid: true,
            root_offsets: Vec::new(),
        }],
        Vec::new(),
        vec![reset],
    );
    let rust = result.render_rs();
    assert_eq!(
        rust,
        "// Generated from user-supplied ROM. Do not commit.\n\
         pub const WRITES: &[crate::groups::SpriteGroupWrite] = &[\n\
         \x20   crate::groups::SpriteGroupWrite { pc: 0x00009c90, base: 14, lane: 3, group_class: 2, shift: 8, x_offset: 0x0044, y_offset: 0x0046 },\n\
         ];\n\
         pub const RESETS: &[crate::groups::SpriteGroupReset] = &[\n\
         \x20   crate::groups::SpriteGroupReset { pc: 0x0000a2fe, base: 14, offset: 0x0044 },\n\
         ];\n"
    );
    assert_eq!(
        f3recomp::analyse::sprite::groups::render_rs_from_json(&result.render_json()).unwrap(),
        rust,
        "round-trip sprite_groups.json"
    );
    compile_rust_table(&result);
}

/// The traced groups for a game whose ROMs are installed, or `None` to skip.
fn trace_rom(id: &str) -> Option<Groups> {
    let dir = rom_dir(id);
    if !dir.is_dir() {
        eprintln!("skipping {id}: {} is not a directory", dir.display());
        return None;
    }
    let game = Game::load(&config_path(id), &dir).expect("game");
    let config = game.config.clone();
    let program = discovery::discover(game).expect("discovery");
    Some(trace::run(&program, &config, &[]).expect("trace"))
}

static LANDMAKRJ: LazyLock<Option<Groups>> = LazyLock::new(|| trace_rom("landmakrj"));
static COMMANDW: LazyLock<Option<Groups>> = LazyLock::new(|| trace_rom("commandw"));

fn landmakrj() -> Option<&'static Groups> {
    LANDMAKRJ.as_ref()
}

fn commandw() -> Option<&'static Groups> {
    COMMANDW.as_ref()
}

fn check_classifications(result: &Groups, expected: &[(u32, i64, ClassificationKind)]) {
    for &(pc, offset, kind) in expected {
        let actual = result
            .classifications
            .iter()
            .find(|item| item.pc == pc && item.offset == offset);
        assert_eq!(
            Some(kind),
            actual.map(|item| item.kind),
            "classification at {pc:#x}"
        );
        let reset = result
            .resets
            .iter()
            .any(|item| item.pc == pc && item.offset == offset);
        assert_eq!(kind == ClassificationKind::Reset, reset, "reset at {pc:#x}");
    }
}

fn check_coverage(result: &Groups) {
    assert_eq!(
        Some(result.unresolved.len()),
        result.stat("unresolved_writers"),
        "unresolved writer count"
    );
}

#[test]
fn landmakrj_writer_table_and_rigidity() {
    let Some(result) = landmakrj() else { return };
    let expected: [(u32, (u32, i64, i64)); 22] = [
        (0xa8f5e, (1, 0x0c, 0xffff)),
        (0xa8f62, (2, 0xffff, 0x0e)),
        (0xa8f98, (1, 0x0c, 0xffff)),
        (0xa8f9e, (2, 0xffff, 0x0e)),
        (0xa8fb2, (1, 0x0c, 0xffff)),
        (0xa8fb4, (2, 0xffff, 0x0e)),
        (0xa8fc4, (1, 0x0c, 0xffff)),
        (0xa8fc6, (2, 0xffff, 0x0e)),
        (0xa9052, (1, 0x0c, 0xffff)),
        (0xa9056, (2, 0xffff, 0x0e)),
        (0xa9100, (1, 0x0c, 0xffff)),
        (0xa9102, (2, 0xffff, 0x0e)),
        (0xa9112, (1, 0x0c, 0xffff)),
        (0xa9114, (2, 0xffff, 0x0e)),
        (0xa9124, (1, 0x0c, 0xffff)),
        (0xa9126, (2, 0xffff, 0x0e)),
        (0xa9132, (1, 0x0c, 0xffff)),
        (0xa9134, (2, 0xffff, 0x0e)),
        (0xa91ea, (3, 0x0c, 0x0e)),
        (0xa926a, (3, 0x0c, 0x0e)),
        (0xa92e4, (3, 0x0c, 0x0e)),
        (0xa9368, (3, 0x0c, 0x0e)),
    ];
    check_writers(&expected, result);
    for (pc, (_, x, y)) in expected {
        let rigid = ![0xa91ea, 0xa926a, 0xa92e4, 0xa9368].contains(&pc);
        check_writer(result, 11, 9, 1, rigid, pc);
        let w = result.writer(pc).unwrap();
        let roots: Vec<Field> = [x, y]
            .into_iter()
            .filter(|&offset| offset != ABSENT)
            .map(|offset| Field { base: 11, offset })
            .collect();
        assert_eq!(roots, w.root_offsets, "root offsets");
    }
}

#[test]
fn landmakrj_continuity() {
    let Some(result) = landmakrj() else { return };
    use ClassificationKind::{Continuation, Reset};
    check_classifications(
        result,
        &[
            (0x95866, 0x0c, Reset),
            (0x95dac, 0x0c, Reset),
            (0x9550e, 0x0c, Reset),
            (0xa04fa, 0x0c, Reset),
            (0x96a88, 0x0c, Continuation),
            (0x9fade, 0x0e, Continuation),
            (0xa0200, 0x0c, Continuation),
        ],
    );
}

#[test]
fn landmakrj_coverage() {
    let Some(result) = landmakrj() else { return };
    check_coverage(result);
    assert_eq!(Some(22), result.stat("resolved_writers"));
    assert!(result.stat("x_y_writers").unwrap() > 22, "more candidates");
    let unresolved = |pc: u32| {
        result
            .unresolved
            .iter()
            .find(|w| w.pc == pc)
            .unwrap_or_else(|| panic!("no unresolved writer at {pc:#x}"))
    };
    unresolved(0x46a2);
    let stream = unresolved(0x469a);
    assert!(stream.reason.contains("stream cursor"), "{}", stream.reason);
    assert!(
        stream.destination.contains("(a6)+"),
        "{}",
        stream.destination
    );
}

#[test]
fn landmakrj_rust_table() {
    let Some(result) = landmakrj() else { return };
    assert_eq!(22, result.writers.len());
    compile_rust_table(result);
}

#[test]
fn commandw_writer_table() {
    let Some(result) = commandw() else { return };
    let expected = [
        (0x9c90, (3, 0x44, 0x46)),
        (0x9e9a, (3, 0x06, 0x08)),
        (0xa0be, (3, 0x06, 0x08)),
    ];
    check_writers(&expected, result);
    for (pc, _) in expected {
        check_writer(result, 14, 12, if pc == 0x9c90 { 2 } else { 1 }, true, pc);
    }
}

#[test]
fn commandw_continuity() {
    let Some(result) = commandw() else { return };
    use ClassificationKind::{Continuation, Reset};
    check_classifications(
        result,
        &[
            (0xa25a, 0x06, Continuation),
            (0xa2e8, 0x44, Continuation),
            (0xa2fe, 0x44, Reset),
            (0xc7fe, 0x08, Continuation),
            (0xc818, 0x08, Continuation),
            (0xc830, 0x06, Continuation),
        ],
    );
}

#[test]
fn commandw_coverage() {
    let Some(result) = commandw() else { return };
    check_coverage(result);
    let w = result
        .unresolved
        .iter()
        .find(|w| w.pc == 0x9aaa)
        .expect("unresolved writer at 0x9aaa");
    assert!(w.reason.contains("constant"), "{}", w.reason);
    assert_eq!(3, w.lane.bits(), "unresolved lane");
}

#[test]
fn commandw_cli_output() {
    let Some(result) = commandw() else { return };
    let dir = tempfile::tempdir().expect("scratch directory");
    let rust_output = dir.path().join("sprite-groups.rs");
    let stats = dir.path().join("sprite-stats.tsv");
    let output = Command::new(env!("CARGO_BIN_EXE_f3recomp"))
        .args(["decisions", "--config"])
        .arg(config_path("commandw"))
        .arg("--rom-dir")
        .arg(rom_dir("commandw"))
        .args(["--sprite-only", "--sprite-rust-output"])
        .arg(&rust_output)
        .arg("--sprite-stats")
        .arg(&stats)
        .stdin(Stdio::null())
        .output()
        .expect("decisions command");
    assert!(
        output.status.success(),
        "decisions command: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        result.render_rs(),
        std::fs::read_to_string(&rust_output).unwrap(),
        "emitted Rust table"
    );
    let rows: String = result
        .decision_rows()
        .into_iter()
        .map(|(_, row)| row)
        .collect();
    let table = format!("{}\n{rows}", decisions::HEADER);
    assert_eq!(
        table,
        String::from_utf8(output.stdout).unwrap(),
        "sprite decision rows"
    );
    assert!(
        std::fs::read_to_string(&stats)
            .unwrap()
            .contains("resolved_writers\t3\n")
    );
}
