mod common;

use common::fixture;
use f3recomp::base::image::Image;
use f3recomp::config::{Config, Game, exclusion};
use f3recomp::discover::discovery::discover;
use f3recomp::discover::jump_table::Evidence;
use f3recomp::discover::program::Program;
use f3recomp::m68k::decode::{Decoded, Reason};
use f3recomp::m68k::flow::Flow;
use f3recomp::m68k::insn::Insn;

fn build(extra: &str, chunks: &[(usize, &[u8])]) -> f3recomp::Result<Program> {
    let config = Config::of_string("fixture/config.toml", &fixture(&[("extra", extra)]))?;
    let mut bytes = vec![0u8; 0x1000];
    bytes[4..8].copy_from_slice(&0x400u32.to_be_bytes());
    for (pc, code) in chunks {
        bytes[*pc..*pc + code.len()].copy_from_slice(code);
    }
    let rom = Image::new(0, bytes);
    let exclusions = exclusion::of_config(&rom, config.exclusions.main.clone())?;
    discover(Game {
        config,
        rom,
        exclusions,
    })
}

fn assert_native(program: &Program, pcs: &[u32]) {
    for &pc in pcs {
        assert!(program.insn(pc).is_some(), "native {pc:#x}");
    }
}

fn rejects(fragment: &str, result: f3recomp::Result<Program>) {
    match result {
        Ok(_) => panic!("expected discovery to reject the fixture"),
        Err(error) => assert!(
            error.what.starts_with(fragment),
            "{:?} does not start with {fragment:?}",
            error.what
        ),
    }
}

fn candidates(program: &Program, pc: u32) -> Vec<u32> {
    program.tables[&pc].candidates.clone()
}

fn flow(program: &Program, pc: u32) -> Flow {
    program.flow(pc).expect("decoded instruction")
}

#[test]
fn computed_odd_offset_long_and_overlapping_entries() {
    let nop = b"\x4e\x71";
    let mut long_run: Vec<u8> = nop.repeat(40);
    long_run.extend_from_slice(b"\x4e\x75");
    let mut short_run = nop.to_vec();
    short_run.extend_from_slice(b"\x4e\x75");
    let program = build(
        "",
        &[
            (0x400, b"\x30\x3c\x00\x80\x41\xfa\x01\x7a\xd0\xc0\x4e\xd0"),
            (0x481, b"\x00\x07\x00"),
            (0x500, b"\x20\x3c\x4e\x71\x4e\x75"),
            (0x600, b"\x70\x2a\x4e\x75"),
            (0x700, &short_run),
            (0x800, &long_run),
            (0xffe, b"\x20\x3c"),
        ],
    )
    .unwrap();
    let mut pcs = vec![0x500, 0x502, 0x504, 0x600, 0x602, 0x700, 0x702];
    pcs.extend((0..41).map(|i| 0x800 + 2 * i));
    assert_native(&program, &pcs);
    let legal_bounds = program.decoded.iter().all(|(&pc, decoded)| match decoded {
        Decoded::Insn(insn) => pc % 2 == 0 && insn.length % 2 == 0 && pc + insn.length <= 0x1000,
        Decoded::Illegal(_) => pc % 2 == 0,
    });
    assert!(
        legal_bounds,
        "decoded PCs and instruction lengths are aligned and bounded"
    );
    match &program.decoded[&0xffe] {
        Decoded::Illegal(illegal) if illegal.reason == Reason::Truncated => {}
        other => panic!("expected a truncated immediate at the final aligned PC, got {other:?}"),
    }
}

#[test]
fn odd_configured_entry() {
    rejects(
        "address 0x401 must be even",
        build("[discovery]\nentry_points = [0x401]\n", &[]),
    );
}

#[test]
fn computed_candidates_and_static_edges() {
    let program = build(
        "",
        &[
            (
                0x500,
                b"\x30\x3b\x00\x08\x4e\xfb\x00\x04\x4e\x71\x00\x06\x00\x08\x00\x00\x4e\x71\x4e\x75",
            ),
            (0x600, b"\x4e\xf9\x00\x00\x08\x00"),
            (0x800, b"\x4e\x75"),
        ],
    )
    .unwrap();
    assert_eq!(
        candidates(&program, 0x504),
        [0x50a, 0x510, 0x512],
        "relative table"
    );
    assert!(
        flow(&program, 0x504).targets.is_empty(),
        "computed site has no static edge"
    );
    assert!(
        !program.functions.contains(&0x504),
        "computed site is not a function seed"
    );
    assert_eq!(flow(&program, 0x600).targets, [0x800], "direct edge");
    assert!(
        !program.tables.contains_key(&0x600),
        "direct edge has no table"
    );
}

#[test]
fn explicit_table_overrides_scanning() {
    let program = build(
        "[[discovery.jump_tables]]\naddress = 0x700\ntargets = [0x740, 0x720]\n",
        &[
            (0x700, b"\x4e\xd0"),
            (0x720, b"\x4e\x75"),
            (0x740, b"\x4e\x75"),
        ],
    )
    .unwrap();
    let table = &program.tables[&0x700];
    assert_eq!(table.evidence, Evidence::Configured);
    assert_eq!(table.candidates, [0x720, 0x740], "sorted targets");
    assert!(flow(&program, 0x700).targets.is_empty(), "no static edge");
}

#[test]
fn staged_tables_and_signed_displacement() {
    let pointers: &[u8] = b"\x00\x00\x04\x00\x00\x00\x04\x20\xff\xff\xff\xff";
    let targets: [(usize, &[u8]); 2] = [(0x400, b"\x4e\x75"), (0x420, b"\x70\x01\x4e\x75")];
    for dispatch in [
        &b"\x20\x7b\x00\x3e\x4e\x71\x4e\x71\x4e\xd0"[..],
        b"\x41\xfb\x00\x3e\x4e\x71\x4e\x71\x4e\xf0\x01\x51",
    ] {
        let mut chunks: Vec<(usize, &[u8])> = vec![(0x500, dispatch), (0x540, pointers)];
        chunks.extend(targets);
        let program = build("", &chunks).unwrap();
        assert_eq!(
            candidates(&program, 0x508),
            [0x400, 0x420],
            "backward register-staged targets"
        );
    }
    let mut chunks: Vec<(usize, &[u8])> = vec![
        (0x500, b"\x4e\xbb\x01\x21\xff\xe0\x4e\x75"),
        (0x4e2, pointers),
    ];
    chunks.extend(targets);
    let signed = build("", &chunks).unwrap();
    assert_eq!(
        candidates(&signed, 0x500),
        [0x400, 0x420],
        "negative full extension displacement"
    );
}

const EXCLUDED_RANGE: &str = "\n[[exclude]]\nstart = 0x800\nend = 0x900\nreason = \"fixture data\"\nevidence = \"fixture\"\n";

#[test]
fn exclusion_accounting_and_dispatch_boundary() {
    let nop = b"\x4e\x71";
    let pair = nop.repeat(2);
    let program = build(
        EXCLUDED_RANGE,
        &[
            (0x500, b"\x4e\xf9\x00\x00\x08\x00"),
            (0x7fe, &pair),
            (0x8fe, &pair),
        ],
    )
    .unwrap();
    assert_native(&program, &[0x7fe, 0x900]);
    assert_eq!(
        program.decoded.len(),
        0x1000 / 2 - 0x100 / 2,
        "one disposition per non-excluded word"
    );
    assert!(
        !program
            .decoded
            .keys()
            .any(|&pc| (0x800..0x900).contains(&pc)),
        "entire half-open range absent"
    );
    let selection = program.select(None).unwrap();
    let instruction: &Insn = program.insn(0x500).unwrap();
    let flow = Flow::of_insn(instruction);
    assert_eq!(
        flow.targets,
        [0x800],
        "static transfer keeps original destination"
    );
    assert!(
        selection.chain_candidates(instruction, &flow).is_empty(),
        "excluded destination cannot chain"
    );
}

#[test]
fn excluded_vector_and_configured_targets() {
    rejects(
        "vector 1 points to excluded PC 0x800",
        build(EXCLUDED_RANGE, &[(4, b"\x00\x00\x08\x00")]),
    );
    rejects(
        "excluded PC 0x800",
        build(
            &format!(
                "{EXCLUDED_RANGE}\n[[discovery.jump_tables]]\naddress = 0x500\ntargets = [0x800]\n"
            ),
            &[],
        ),
    );
    rejects(
        "configured table at 0x500 targets excluded PC 0x800",
        build(
            &format!(
                "{EXCLUDED_RANGE}\n[[discovery.jump_tables]]\naddress = 0x500\ntable = 0x600\ncount = 1\n"
            ),
            &[(0x500, b"\x4e\xd0"), (0x600, b"\x00\x00\x08\x00")],
        ),
    );
}
