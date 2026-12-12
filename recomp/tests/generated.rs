//! Generated C: lower small fixture programs, compile them with the C driver in
//! `tests/generated`, and run them against the expectations written there.

mod support;

use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::Command;

use f3recomp::analyse::idle_loop;
use f3recomp::analyse::liveness::FlagMode;
use f3recomp::base::image::Image;
use f3recomp::base::output;
use f3recomp::base::pc::{PcMap, PcSet};
use f3recomp::config::exclusion::Exclusion;
use f3recomp::config::game::Game;
use f3recomp::config::profile::{Profile, RecordKind, Region};
use f3recomp::config::{Config, EmitUnit, Register};
use f3recomp::discover::code_space::CodeSpace;
use f3recomp::discover::jump_table::{Evidence, JumpTable};
use f3recomp::discover::program::{Program, Seeds};
use f3recomp::discover::selection::{ProfileSel, Tier};
use f3recomp::emit::analysis::Analysis;
use f3recomp::emit::layout::Layout;
use f3recomp::emit::program_c;
use f3recomp::m68k::decode::{self, Decoded};
use support::process::{self, strings};

const CONFIG: &str = r#"
[game]
id = "fixture"
[rom]
size = 0x1000
interleave = 1
[[rom.lanes]]
file = "program"
size = 0x1000
crc = "12345678"
sha1 = "0123456789abcdef0123456789abcdef01234567"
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
interrupt_handlers_trusted = "synthetic fixtures do not deliver interrupts"
"#;

#[derive(Default)]
struct Spec {
    aligned: bool,
    tables: Vec<(u32, Vec<u32>)>,
    exclusions: Vec<Exclusion>,
    units: Vec<EmitUnit>,
    chunks: Vec<(u32, &'static str)>,
}

fn program(chunks: &[(u32, &'static str)]) -> Spec {
    Spec {
        chunks: chunks.to_vec(),
        ..Spec::default()
    }
}

fn hex_bytes(hex: &str) -> Vec<u8> {
    (0..hex.len() / 2)
        .map(|offset| u8::from_str_radix(&hex[offset * 2..offset * 2 + 2], 16).unwrap())
        .collect()
}

impl Spec {
    fn build(&self) -> Program {
        let mut bytes = vec![0u8; 0x1000];
        let mut chunks = Vec::new();
        for (start, hex) in &self.chunks {
            let data = hex_bytes(hex);
            bytes[*start as usize..*start as usize + data.len()].copy_from_slice(&data);
            chunks.push((*start, *start + data.len() as u32));
        }
        let rom = Image::new(0, bytes);
        let mut config = Config::of_string("fixture/config.toml", CONFIG).unwrap();
        config.video.emit_units = self.units.clone();
        let game = Game {
            config,
            rom: rom.clone(),
            exclusions: self.exclusions.clone(),
        };
        let space = CodeSpace::of_game(&game, vec![]);
        let mut decoded = PcMap::new();
        for (start, stop) in chunks {
            let mut pc = start;
            while pc < stop {
                let insn = decode::at(&rom, pc);
                decoded.insert(pc, insn.clone());
                pc += if self.aligned {
                    2
                } else {
                    match insn {
                        Decoded::Insn(insn) => insn.length,
                        Decoded::Illegal(illegal) => illegal.length,
                    }
                };
            }
        }
        let tables = self
            .tables
            .iter()
            .map(|(site, candidates)| {
                (
                    *site,
                    JumpTable {
                        site: *site,
                        candidates: candidates.clone(),
                        evidence: Evidence::Configured,
                    },
                )
            })
            .collect();
        Program {
            game,
            space,
            decoded,
            functions: PcSet::new(),
            tables,
            seeds: Seeds {
                vectors: PcSet::new(),
                configured: PcSet::new(),
                ram_entries: PcSet::new(),
                ram_exits: PcSet::new(),
            },
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Baseline,
    Slim,
    Tiers,
}

fn write_profile(dir: &Path, program: &Program, hits: &[u32]) -> Profile {
    let rom = &program.game.rom;
    let crc = rom.crc32();
    let path = dir.join("fixture.profile");
    let mut text = format!(
        "F3-BLOCK-PROFILE 1\nrom main {crc:08x} 00000000 {:08x}\n",
        rom.len()
    );
    for hit in hits {
        text.push_str(&format!("hit main {crc:08x} {hit:08x} 1\n"));
    }
    std::fs::write(&path, text).unwrap();
    Profile::load(&path).unwrap()
}

type LayoutCheck<'a> = &'a dyn Fn(&Layout);
type Runner<'a> = &'a dyn Fn(&Path);

#[derive(Default)]
struct Execute<'a> {
    mode: Option<Mode>,
    hits: Vec<u32>,
    check_layout: Option<LayoutCheck<'a>>,
    instrument: bool,
    defines: Vec<String>,
    run_fixture: Option<Runner<'a>>,
}

fn gcc() -> String {
    std::env::var("F3_TEST_CC").unwrap_or_else(|_| "gcc".to_string())
}

fn execute(options: &Execute, name: &str, program: &Spec) {
    let program = program.build();
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let mode = options.mode.unwrap_or(Mode::Baseline);
    let profile = match mode {
        Mode::Baseline => None,
        Mode::Slim | Mode::Tiers => Some(write_profile(dir, &program, &options.hits)),
    };
    let request = profile.as_ref().map(|profile| match mode {
        Mode::Slim => ProfileSel::Slim(profile),
        _ => ProfileSel::Tiers(profile),
    });
    let selection = program.select(request).unwrap();
    let analysis = Analysis::run(&selection, None, false, &[]).unwrap();
    let lowered = analysis.lower(FlagMode::Lazy).unwrap();
    let layout = Layout::make(130, &selection, &analysis.idle, lowered);
    if let Some(check) = options.check_layout {
        check(&layout);
    }
    let sources = analysis.sources(&layout).unwrap();
    output::write(dir, &sources).unwrap();
    output::write(dir, &selection.units.render()).unwrap();
    let root = process::repo_root();
    let binary = dir.join("fixture");
    let generated: Vec<String> = sources
        .iter()
        .filter(|(file, _)| file.ends_with(".c"))
        .map(|(file, _)| dir.join(file).display().to_string())
        .collect();
    let profile_defines = if options.instrument {
        vec![
            "-DF3_PROFILE_INSTRUMENT=1".to_string(),
            format!("-DSLIM={}", i32::from(mode == Mode::Slim)),
        ]
    } else {
        vec![]
    };
    let mut args = strings(&["-std=c11", "-O2", "-Wall", "-Wextra", "-Werror", "-I"]);
    args.push(root.join("include").display().to_string());
    args.push("-I".to_string());
    args.push(root.display().to_string());
    args.push("-I".to_string());
    args.push(dir.display().to_string());
    args.push(
        process::tests_dir()
            .join("generated")
            .join(format!("{name}.c"))
            .display()
            .to_string(),
    );
    args.extend(options.defines.iter().cloned());
    args.extend(profile_defines);
    args.extend(generated);
    args.push("-o".to_string());
    args.push(binary.display().to_string());
    process::run(&gcc(), &args, None, None);
    match options.run_fixture {
        Some(run) => run(&binary),
        None => process::run(binary.to_str().unwrap(), &[], None, None),
    }
}

fn instrumented(mode: Mode, hits: &[u32]) -> Execute<'static> {
    Execute {
        mode: Some(mode),
        hits: hits.to_vec(),
        instrument: true,
        ..Execute::default()
    }
}

#[test]
fn deadline_flags_and_resumption() {
    execute(
        &Execute::default(),
        "deadline",
        &program(&[(0x400, "70ff42c3524042c4720142c5")]),
    );
}

#[test]
fn overlapping_entries() {
    let spec = Spec {
        aligned: true,
        ..program(&[(0x400, "203c700172024e717403")])
    };
    execute(&Execute::default(), "overlap", &spec);
}

#[test]
fn cmpm_operand_order_and_aliasing() {
    execute(
        &Execute::default(),
        "cmpm",
        &program(&[(0x400, "b10a56c8fffcb14942c6b18842c6bf0f42c6")]),
    );
}

const LOOP: (u32, &str) = (0x400, "70044e7151c8fffc7207");

#[test]
fn backward_loop_and_step_count() {
    execute(&Execute::default(), "backward", &program(&[LOOP]));
}

#[test]
fn chain_deadline_and_resumption() {
    execute(&Execute::default(), "resume", &program(&[LOOP]));
}

const CALLER: (u32, &str) = (0x400, "610000fe7409");
const CALLEE: (u32, &str) = (0x500, "72074e71");

#[test]
fn cross_function_transfer_and_trace() {
    execute(
        &Execute::default(),
        "cross",
        &program(&[CALLER, CALLEE, (0x600, "6000fefe")]),
    );
}

#[test]
fn unretained_target_returns() {
    execute(&Execute::default(), "unretained", &program(&[CALLER]));
    let options = Execute {
        mode: Some(Mode::Slim),
        hits: vec![0x400],
        ..Execute::default()
    };
    execute(&options, "unretained", &program(&[CALLER, CALLEE]));
}

fn indexes() -> Spec {
    Spec {
        tables: vec![(0x402, vec![0x406, 0x500]), (0x604, vec![0x606, 0x500])],
        ..program(&[
            (0x3fe, "303b00f04efb00ec72214e714e71"),
            (0x600, "207b00084ed072214e71"),
            (0x500, "7427"),
        ])
    }
}

#[test]
fn indexed_and_staged_chains() {
    let check_layout = |layout: &Layout| {
        let targets = |pc: u32| layout.transfers[&pc].indirect.clone();
        assert_eq!(targets(0x402), vec![0x406, 0x500], "PC-index cases");
        assert_eq!(targets(0x604), vec![0x500, 0x606], "register-staged cases");
    };
    let options = Execute {
        check_layout: Some(&check_layout),
        ..Execute::default()
    };
    execute(&options, "indexed", &indexes());
}

#[test]
fn unknown_index_and_traced_jump() {
    execute(&Execute::default(), "unknown", &indexes());
}

#[test]
fn idle_yields_preserve_state_at_the_same_step() {
    let spec = program(&[
        (0x400, "60fe"),
        (0x410, "4a2d001056c8fffa4e75"),
        (0x420, "4a6d002066fa4e75"),
        (0x440, "4eb90000046060f8"),
        (0x460, "4eb804704e75"),
        (0x470, "202d00304c3c0800000000075a802b40003048404e75"),
    ]);
    let scratch = tempfile::tempdir().unwrap();
    let stops = scratch.path().join("stops");
    let yielded = scratch.path().join("yielded");
    let plain = scratch.path().join("plain");
    let capture = |path: &Path, input: Option<&Path>, binary: &Path| {
        let output = File::create(path).unwrap();
        let input = input.map(|input| File::open(input).unwrap());
        process::run(binary.to_str().unwrap(), &[], input, Some(output));
    };
    let check_layout = |layout: &Layout| {
        let shapes: Vec<(u32, &str)> = layout
            .idle
            .iter()
            .map(|(&pc, found)| (pc, idle_loop::to_tsv(&found.shape)))
            .collect();
        assert_eq!(
            shapes,
            vec![(0x400, "spin"), (0x420, "poll"), (0x440, "affine")],
            "idle shapes"
        );
    };
    let record = |binary: &Path| capture(&yielded, None, binary);
    let options = Execute {
        check_layout: Some(&check_layout),
        defines: strings(&["-DYIELD=1"]),
        run_fixture: Some(&record),
        ..Execute::default()
    };
    execute(&options, "idle", &spec);
    let states = std::fs::read_to_string(&yielded).unwrap();
    let rounds: Vec<&str> = states.split('\n').filter(|line| !line.is_empty()).collect();
    assert_eq!(rounds.len(), 6000, "completed comparisons");
    let stop_points: Vec<&str> = rounds
        .iter()
        .map(|line| &line[..line.find(' ').unwrap()])
        .collect();
    std::fs::write(&stops, stop_points.join("\n") + "\n").unwrap();
    let replay = |binary: &Path| capture(&plain, Some(&stops), binary);
    let options = Execute {
        instrument: true,
        defines: strings(&["-DYIELD=0"]),
        run_fixture: Some(&replay),
        ..Execute::default()
    };
    execute(&options, "idle", &spec);
    assert!(
        std::fs::read_to_string(&plain).unwrap() == states,
        "idle and normal execution leave identical state"
    );
}

#[test]
fn tier_transitions_deadlines_and_saturation() {
    let spec = program(&[(0x400, "700172027403")]);
    for mode in [Mode::Baseline, Mode::Tiers, Mode::Slim] {
        execute(&instrumented(mode, &[0x400, 0x404]), "tiers", &spec);
    }
}

#[test]
fn shared_exceptions_count_once() {
    let spec = program(&[(0, "a000f0007100")]);
    for mode in [Mode::Baseline, Mode::Tiers, Mode::Slim] {
        execute(&instrumented(mode, &[0, 4]), "exceptions", &spec);
    }
}

#[test]
fn excluded_ranges_and_tier_complements() {
    let exclusion = Exclusion {
        start: 4,
        stop: 6,
        reason: "fixture data".to_string(),
        evidence: "fixture".to_string(),
        fill: None,
    };
    let spec = Spec {
        exclusions: vec![exclusion],
        ..program(&[(0, "70017202"), (6, "a000a001f000")])
    };
    for mode in [Mode::Tiers, Mode::Slim] {
        let check_layout = move |layout: &Layout| {
            let expected: Vec<u32> = if mode == Mode::Slim {
                vec![0, 6]
            } else {
                vec![0, 2, 6, 8, 10]
            };
            let entries = &layout.selection.entries;
            assert_eq!(
                entries.keys().copied().collect::<Vec<_>>(),
                expected,
                "retained entries"
            );
            let hot: Vec<u32> = entries
                .iter()
                .filter(|(_, (_, tier))| *tier == Tier::Hot)
                .map(|(&pc, _)| pc)
                .collect();
            assert_eq!(hot, vec![0, 6], "hot entries");
        };
        let options = Execute {
            check_layout: Some(&check_layout),
            ..instrumented(mode, &[0, 6])
        };
        execute(&options, "excluded", &spec);
    }
}

#[test]
fn persistence_across_cwd_changes() {
    let scratch = tempfile::tempdir().unwrap();
    let dir = scratch.path();
    let root = process::repo_root();
    let exe = dir.join("persistence");
    let runtime = root.join("runtime");
    process::run(
        "g++",
        &[
            "-std=c++20".to_string(),
            "-O2".to_string(),
            "-Wall".to_string(),
            "-Wextra".to_string(),
            "-Werror".to_string(),
            "-DF3_PROFILE_INSTRUMENT=1".to_string(),
            "-I".to_string(),
            root.join("include").display().to_string(),
            "-I".to_string(),
            runtime.display().to_string(),
            process::tests_dir()
                .join("generated/persistence.cpp")
                .display()
                .to_string(),
            runtime.join("debug/profile.cpp").display().to_string(),
            "-o".to_string(),
            exe.display().to_string(),
        ],
        None,
        None,
    );
    process::run(
        exe.to_str().unwrap(),
        &[dir.display().to_string()],
        None,
        None,
    );
    assert!(
        !dir.join("moved/profiles/run.profile").exists(),
        "no profile under the temporary cwd"
    );
    let profile = Profile::load(dir.join("profiles/run.profile")).unwrap();
    let crc = Image::new(0, vec![0x4e, 0x71]).crc32();
    let hits = |region: Region, pc: u32, count: u64| {
        assert_eq!(
            profile.count(RecordKind::Hit, region, crc, pc),
            Some(count),
            "persisted hits"
        );
    };
    hits(Region::Main, 0, 9);
    hits(Region::Sound, 0xc00000, 4);
}

#[test]
fn hook_order_and_empty_configuration() {
    let units = vec![
        EmitUnit {
            id: 0,
            name: "objects".to_string(),
            starts: vec![0x402],
            ends: vec![0x406],
            reg: Register::Address(1),
            size: 0,
        },
        EmitUnit {
            id: 1,
            name: "second".to_string(),
            starts: vec![0x406],
            ends: vec![0x408],
            reg: Register::Data(1),
            size: 0,
        },
    ];
    let code = [(0x400, "70ff5240720174027603")];
    let with_units = Spec {
        units,
        ..program(&code)
    };
    let baseline = Execute {
        instrument: true,
        defines: strings(&["-DHAS_UNITS=1"]),
        ..Execute::default()
    };
    execute(&baseline, "hooks", &with_units);
    let baseline = Execute {
        instrument: true,
        defines: strings(&["-DHAS_UNITS=0"]),
        ..Execute::default()
    };
    execute(&baseline, "hooks", &program(&code));
}

#[test]
fn generated_header_matches_runtime() {
    let dir = tempfile::tempdir().unwrap();
    let header: PathBuf = dir.path().join("program.h");
    std::fs::write(&header, program_c::HEADER).unwrap();
    // Inclusion evaluates the generated ABI guard against the runtime macro.
    let status = Command::new("gcc")
        .args(["-std=c11", "-I"])
        .arg(process::repo_root().join("include"))
        .args(["-fsyntax-only", "-x", "c"])
        .arg(&header)
        .status()
        .expect("run gcc");
    assert!(status.success(), "generated header failed to compile");
}
