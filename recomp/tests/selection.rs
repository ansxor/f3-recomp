mod common;

use std::io::Write;

use common::{fixture, parse};
use f3recomp::base::image::Image;
use f3recomp::base::pc::{PcMap, PcSet};
use f3recomp::config::exclusion::Exclusion;
use f3recomp::config::{Config, EmitUnit, Game, Profile, RamCodeSpec, RamTransform, Register};
use f3recomp::discover::code_space::{CodeSpace, Region};
use f3recomp::discover::jump_table::{Evidence, JumpTable};
use f3recomp::discover::program::{Program, Seeds};
use f3recomp::discover::ram_code::{self, Routine};
use f3recomp::discover::selection::{
    Disposition, ProfileSel, Selection, Tier, Violation, describe_violation,
};
use f3recomp::m68k::decode;
use f3recomp::m68k::flow::Flow;

fn config() -> Config {
    parse(&fixture(&[])).unwrap()
}

fn program(
    units: Vec<EmitUnit>,
    exclusions: Vec<Exclusion>,
    ram: Vec<Routine>,
    bytes: &[u8],
) -> Program {
    let mut config = config();
    config.video.emit_units = units;
    let rom = Image::new(0, bytes.to_vec());
    let game = Game {
        config,
        rom: rom.clone(),
        exclusions,
    };
    let space = CodeSpace::of_game(&game, ram);
    let mut decoded = PcMap::new();
    let mut pc = 0;
    while rom.contains(pc) {
        if space.region(pc) == Region::Rom {
            decoded.insert(pc, decode::at(&rom, pc));
        }
        pc += 2;
    }
    for routine in space.ram() {
        for (&pc, entry) in &routine.decoded {
            assert!(
                decoded.insert(pc, entry.clone()).is_none(),
                "overlapping fixture"
            );
        }
    }
    let empty = PcSet::new();
    let seeds = Seeds {
        vectors: empty.clone(),
        configured: empty.clone(),
        ram_entries: empty.clone(),
        ram_exits: empty,
    };
    Program {
        game,
        space,
        decoded,
        functions: PcSet::new(),
        tables: PcMap::new(),
        seeds,
    }
}

fn profile(program: &Program, hits: &[u32], misses: &[u32]) -> Profile {
    let rom = &program.game.rom;
    let crc = rom.crc32();
    let mut text = format!(
        "F3-BLOCK-PROFILE 1\nrom main {crc:08x} 00000000 {:08x}\n",
        rom.len()
    );
    for (kind, pcs) in [("hit", hits), ("miss", misses)] {
        for pc in pcs {
            text.push_str(&format!("{kind} main {crc:08x} {pc:08x} 1\n"));
        }
    }
    let mut file = tempfile::NamedTempFile::new().unwrap();
    file.write_all(text.as_bytes()).unwrap();
    Profile::load(file.path().to_str().unwrap()).unwrap()
}

fn check_valid(selection: &Selection<'_>) {
    if let Err(violations) = selection.check() {
        let lines: Vec<String> = violations.iter().map(describe_violation).collect();
        panic!("{}", lines.join("\n"));
    }
}

fn tier(selection: &Selection<'_>, pc: u32) -> Option<Tier> {
    selection.entries.get(&pc).map(|(_, tier)| *tier)
}

#[test]
fn cross_tier_and_slim_chains() {
    let program = program(
        Vec::new(),
        Vec::new(),
        Vec::new(),
        b"\x70\x01\x72\x02\x74\x03",
    );
    let profile = profile(&program, &[0, 4], &[]);
    let insn = program.insn(0).unwrap();
    let cases: [(Option<ProfileSel>, Option<Tier>, Vec<u32>); 3] = [
        (None, Some(Tier::Hot), vec![2]),
        (Some(ProfileSel::Tiers(&profile)), Some(Tier::Cold), vec![2]),
        (Some(ProfileSel::Slim(&profile)), None, vec![]),
    ];
    for (request, cold, candidates) in cases {
        let selected = program.select(request).unwrap();
        check_valid(&selected);
        assert_eq!(tier(&selected, 0), Some(Tier::Hot), "first hot");
        assert_eq!(tier(&selected, 2), cold, "middle");
        assert_eq!(tier(&selected, 4), Some(Tier::Hot), "last hot");
        assert_eq!(
            selected.chain_candidates(insn, &Flow::of_insn(insn)),
            candidates,
            "chain to retained successor"
        );
    }
}

#[test]
fn indirect_cap_after_retention() {
    let targets: Vec<u32> = (0..258).map(|index| 2 + 2 * index).collect();
    let mut bytes = b"\x4e\xd0".to_vec();
    bytes.extend(b"\x4e\x71".repeat(targets.len()));
    let mut program = program(Vec::new(), Vec::new(), Vec::new(), &bytes);
    let table = JumpTable {
        site: 0,
        candidates: targets.clone(),
        evidence: Evidence::Configured,
    };
    program.tables = PcMap::from([(0, table)]);
    let hits: Vec<u32> = std::iter::once(0)
        .chain(targets[2..].iter().copied())
        .collect();
    let hits = profile(&program, &hits, &[]);
    let insn = program.insn(0).unwrap();
    let candidates = |slim: bool| {
        let request = if slim {
            ProfileSel::Slim(&hits)
        } else {
            ProfileSel::Tiers(&hits)
        };
        let selection = program.select(Some(request)).unwrap();
        selection.chain_candidates(insn, &Flow::of_insn(insn))
    };
    assert_eq!(
        candidates(false),
        targets[..256],
        "tiers retains the first 256 indirect targets"
    );
    assert_eq!(
        candidates(true),
        targets[2..],
        "slim filters before applying the cap"
    );
}

#[test]
fn exception_subsets_exclusions_and_ram() {
    let exclusion = Exclusion {
        start: 4,
        stop: 6,
        reason: "fixture data".to_string(),
        evidence: "fixture".to_string(),
        fill: None,
    };
    let destination = 0x400000;
    let spec = RamCodeSpec {
        destination,
        source: 0,
        length: 4,
        transform: RamTransform::NegateBe32,
        entry: destination,
    };
    let ram = ram_code::decode(&[spec], &Image::new(0, b"\xb1\x8a\x60\x00".to_vec())).unwrap();
    let program = program(
        Vec::new(),
        vec![exclusion],
        ram,
        b"\x70\x01\x72\x02\xa0\x00\xa0\x00\x71\x00\xf0\x00",
    );
    let profile = profile(&program, &[0, 6, 8], &[]);
    let check_vector =
        |selected: &Selection<'_>, pc: u32, vector: u32| match selected.entries.get(&pc) {
            Some((Disposition::ExceptionEntry(actual), _)) => assert_eq!(*actual, vector, "vector"),
            other => panic!("expected ROM exception at {pc:#x}, got {other:?}"),
        };
    let cases: [(Option<ProfileSel>, usize, Option<Tier>); 3] = [
        (None, 7, Some(Tier::Hot)),
        (Some(ProfileSel::Tiers(&profile)), 7, Some(Tier::Cold)),
        (Some(ProfileSel::Slim(&profile)), 5, None),
    ];
    for (request, count, f_line) in cases {
        let selected = program.select(request).unwrap();
        check_valid(&selected);
        assert_eq!(
            selected.entries.len(),
            count,
            "retained entries including RAM"
        );
        check_vector(&selected, 6, 10);
        check_vector(&selected, 8, 4);
        if let Some(expected) = f_line {
            check_vector(&selected, 10, 11);
            assert_eq!(tier(&selected, 10), Some(expected), "F-line tier");
        }
        assert_eq!(tier(&selected, 4), None, "excluded");
        assert_eq!(
            tier(&selected, destination),
            Some(Tier::Hot),
            "RAM instruction always hot"
        );
        assert_eq!(
            tier(&selected, destination + 2),
            Some(Tier::Hot),
            "RAM exception always hot"
        );
    }
    for (label, bytes) in [
        ("excluded native discovery entry", &b"\x70\x01"[..]),
        ("excluded exception discovery entry", b"\xa0\x00"),
    ] {
        let entry = decode::at(&Image::new(4, bytes.to_vec()), 4);
        let mut bad = program.clone();
        bad.decoded.insert(4, entry);
        let selection = bad.select(None).unwrap();
        assert_eq!(
            selection.check(),
            Err(vec![Violation::InaccessibleEntry(4)]),
            "{label}"
        );
    }
}

#[test]
fn required_unit_hooks_and_executable_hits() {
    let unit = EmitUnit {
        id: 0,
        name: "fixture".to_string(),
        starts: vec![0],
        ends: vec![2],
        reg: Register::Data(0),
        size: 1,
    };
    let program = program(
        vec![unit],
        Vec::new(),
        Vec::new(),
        b"\x70\x01\x72\x02\xa0\x00",
    );
    let hits = profile(&program, &[0], &[]);
    let tiers = program.select(Some(ProfileSel::Tiers(&hits))).unwrap();
    check_valid(&tiers);
    let (starts, ends) = tiers.units.hooks();
    assert_eq!(starts[&0], [0], "start hook");
    assert_eq!(ends[&2], [0], "cold end hook");
    let slim = program.select(Some(ProfileSel::Slim(&hits))).unwrap();
    assert_eq!(
        slim.check(),
        Err(vec![Violation::DroppedHook {
            unit_name: "fixture".to_string(),
            kind: "end",
            pc: 2
        }]),
        "slim drops end hook"
    );
    let both = profile(&program, &[0, 2], &[]);
    check_valid(&program.select(Some(ProfileSel::Slim(&both))).unwrap());
    let misses = profile(&program, &[], &[0]);
    let missing = program.select(Some(ProfileSel::Tiers(&misses))).unwrap();
    assert_eq!(
        missing.check(),
        Err(vec![Violation::NoExecutableHits]),
        "miss-only profile rejected"
    );
    let mut bad = program.clone();
    bad.decoded.remove(&2);
    assert_eq!(
        bad.select(None).unwrap().check(),
        Err(vec![Violation::UndecodedHook {
            unit_name: "fixture".to_string(),
            kind: "end",
            pc: 2
        }]),
        "undecoded hook rejected"
    );
}
