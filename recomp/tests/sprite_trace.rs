use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::LazyLock;

use f3recomp::analyse::sprite::groups::{ABSENT, ClassificationKind, Groups, Lane};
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

/// `Ok(true)` when the header compiled, `Ok(false)` when no C++ compiler is installed.
fn compile_cpp_table(result: &Groups) -> bool {
    let dir = tempfile::tempdir().expect("scratch directory");
    let header = dir.path().join("sprite-groups.hpp");
    std::fs::write(&header, result.render_hpp()).expect("write header");
    let mut assertions = format!(
        "#include {:?}\nusing f3rt::sprite_groups::table;\n",
        header.to_str().unwrap()
    );
    assertions.push_str(&format!(
        "static_assert(table.writes.size() == {});\n",
        result.writers.len()
    ));
    assertions.push_str(&format!(
        "static_assert(table.resets.size() == {});\n",
        result.resets.len()
    ));
    for (i, w) in result.writers.iter().enumerate() {
        assertions.push_str(&format!("constexpr auto w{i} = table.writes[{i}];\n"));
        assertions.push_str(&format!(
            "static_assert(w{i}.pc == {} && w{i}.base == {} && w{i}.lane == {} && w{i}.group_class == {} && w{i}.shift == 8 && w{i}.x_offset == {} && w{i}.y_offset == {});\n",
            w.pc,
            w.base,
            w.lane.bits(),
            w.group_class,
            w.x_offset,
            w.y_offset
        ));
    }
    for (i, r) in result.resets.iter().enumerate() {
        assertions.push_str(&format!("constexpr auto r{i} = table.resets[{i}];\n"));
        assertions.push_str(&format!(
            "static_assert(r{i}.pc == {} && r{i}.base == {} && r{i}.offset == {});\n",
            r.pc, r.base, r.offset
        ));
    }
    let source = dir.path().join("assertions.cpp");
    std::fs::write(&source, assertions).expect("write assertions");
    let compiler = std::env::var("CXX").unwrap_or_else(|_| "c++".to_string());
    let status = Command::new(&compiler)
        .args([
            "-std=c++20",
            "-Wall",
            "-Wextra",
            "-Werror",
            "-fsyntax-only",
            "-I",
        ])
        .arg(root().join("include"))
        .args(["-x", "c++"])
        .arg(&source)
        .status();
    match status {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(error) => panic!("{compiler}: {error}"),
        Ok(status) => {
            assert!(status.success(), "valid C++20 header");
            true
        }
    }
}

#[test]
fn empty_header() {
    compile_cpp_table(&Groups::make(
        "empty",
        0,
        0,
        0,
        Vec::new(),
        Vec::new(),
        Vec::new(),
    ));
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
fn landmakrj_cpp_header() {
    let Some(result) = landmakrj() else { return };
    assert_eq!(22, result.writers.len());
    compile_cpp_table(result);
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
    let header = dir.path().join("sprite-groups.hpp");
    let stats = dir.path().join("sprite-stats.tsv");
    let output = Command::new(env!("CARGO_BIN_EXE_f3recomp"))
        .args(["decisions", "--config"])
        .arg(config_path("commandw"))
        .arg("--rom-dir")
        .arg(rom_dir("commandw"))
        .args(["--sprite-only", "--sprite-header"])
        .arg(&header)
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
        result.render_hpp(),
        std::fs::read_to_string(&header).unwrap(),
        "emitted header"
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
