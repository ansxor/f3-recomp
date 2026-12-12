mod common;
mod support;

use common::{fixture, parse};
use f3recomp::analyse::cfg::{self, Boundary, Cfg, Node};
use f3recomp::analyse::effects::Effects;
use f3recomp::analyse::irq_contract::{self, Verdict};
use f3recomp::analyse::liveness::{self, FlagMode, Liveness};
use f3recomp::analyse::pins::{self, Pins};
use f3recomp::analyse::semantics;
use f3recomp::analyse::sprite::groups::{Classification, ClassificationKind, Groups};
use f3recomp::base::ccr::{Ccr, Flag};
use f3recomp::base::image::Image;
use f3recomp::base::pc::{PcMap, PcSet};
use f3recomp::config::Game;
use f3recomp::discover::discovery::discover;
use f3recomp::emit::c::{Expr as CExpr, Stmt as CStmt};
use f3recomp::emit::lower::{self, Entry};
use f3recomp::emit::memory_path::MemoryPath;
use f3recomp::m68k::decode::{self, Decoded};
use f3recomp::m68k::insn::{
    Alu, BitfieldOp, Cond, Control, ControlMove, Count, Direction, Ea, Insn, Op, Reg, Shift, Size,
    Status,
};
use proptest::prelude::*;
use support::asm::{self, Statement, add, bra, d, imm, insn, label, move_, moveq};
use support::refinement::{self, Outcome};

fn x() -> Ccr {
    Ccr::singleton(Flag::X)
}

fn masks() -> [Ccr; 4] {
    [
        Ccr::NONE,
        x(),
        Ccr::singleton(Flag::Z),
        x().union(Ccr::singleton(Flag::Z)),
    ]
}

fn make_graph(
    size: u32,
    observers: Ccr,
    successors: &dyn Fn(u32) -> Vec<u32>,
    boundary: &dyn Fn(u32) -> bool,
    reads: &dyn Fn(u32) -> Ccr,
    writes: &dyn Fn(u32) -> Ccr,
) -> Cfg {
    let nodes = (0..size)
        .map(|pc| {
            let node = Node {
                pc,
                effects: Effects::new(reads(pc), writes(pc), false),
                succ: successors(pc),
                boundaries: if boundary(pc) {
                    vec![Boundary::Return]
                } else {
                    Vec::new()
                },
            };
            (pc, node)
        })
        .collect();
    Cfg {
        nodes,
        interrupt_observes: observers,
    }
}

/// Enumerate simple paths for one flag, stopping at its first must-write.
fn truly_live(yields: &PcSet, cfg: &Cfg, pc: u32, flag: Ccr) -> bool {
    let observes = |node: &Node| {
        !node.boundaries.is_empty()
            || (yields.contains(&node.pc) && flag.subset(cfg.interrupt_observes))
    };
    fn visit(
        cfg: &Cfg,
        observes: &dyn Fn(&Node) -> bool,
        flag: Ccr,
        seen: &PcSet,
        pc: u32,
    ) -> bool {
        let node = &cfg.nodes[&pc];
        flag.subset(node.effects.reads)
            || (!flag.subset(node.effects.writes)
                && (observes(node)
                    || (!seen.contains(&pc) && {
                        let mut seen = seen.clone();
                        seen.insert(pc);
                        node.succ
                            .iter()
                            .any(|&target| visit(cfg, observes, flag, &seen, target))
                    })))
    }
    let node = &cfg.nodes[&pc];
    observes(node)
        || node
            .succ
            .iter()
            .any(|&target| visit(cfg, &observes, flag, &PcSet::from([pc]), target))
}

fn validate(cfg: &Cfg) -> bool {
    let yields: PcSet = liveness::node_pcs(cfg)
        .into_iter()
        .filter(|pc| pc % 2 == 0)
        .collect();
    let solution = liveness::solve(&yields, cfg);
    if liveness::check(&yields, cfg, &solution).is_err() {
        return false;
    }
    cfg.nodes.iter().all(|(&pc, node)| {
        let out = solution.live_out[&pc];
        [x(), Ccr::singleton(Flag::Z)].into_iter().all(|flag| {
            let expected = truly_live(&yields, cfg, pc, flag);
            expected == flag.subset(out)
                && (!expected || {
                    let out = out.diff(flag);
                    let mut mutated = solution.clone();
                    mutated.live_out.insert(pc, out);
                    mutated.live_in.insert(pc, node.effects.live_in(out));
                    liveness::check(&yields, cfg, &mutated).is_err()
                })
        })
    })
}

#[test]
fn all_graphs_through_three_nodes() {
    let full = std::env::var("F3_LIVENESS_FULL").as_deref() == Ok("1");
    let masks = masks();
    for size in 0..=3u32 {
        for edges in 0..(1u32 << (size * size)) {
            let adjacency: Vec<Vec<u32>> = (0..size)
                .map(|pc| {
                    (0..size)
                        .filter(|target| edges & (1 << (size * pc + target)) != 0)
                        .collect()
                })
                .collect();
            for boundaries in 0..(1u32 << size) {
                // The default still crosses every graph with every boundary set.
                // With three nodes it varies the effects at PCs 0 and 1.
                let varying = if full { size } else { size.min(2) };
                for effects in 0..(1u32 << (4 * varying)) {
                    let cfg = make_graph(
                        size,
                        Ccr::NONE,
                        &|pc| adjacency[pc as usize].clone(),
                        &|pc| boundaries & (1 << pc) != 0,
                        &|pc| masks[((effects >> (4 * pc)) & 3) as usize],
                        &|pc| masks[((effects >> (4 * pc + 2)) & 3) as usize],
                    );
                    assert!(
                        validate(&cfg),
                        "size={size} edges={edges} boundaries={boundaries} effects={effects}"
                    );
                }
            }
        }
    }
}

fn random_graph() -> impl Strategy<Value = Cfg> {
    (8u32..=20).prop_flat_map(|size| {
        let bound = (1u32 << size) - 1;
        (
            proptest::collection::vec(0..=bound, size as usize),
            0..=bound,
            proptest::collection::vec(0u32..=15, size as usize),
            0usize..=3,
        )
            .prop_map(move |(edges, boundaries, effects, observers)| {
                let masks = masks();
                make_graph(
                    size,
                    masks[observers],
                    &|pc| {
                        (0..size)
                            .filter(|target| edges[pc as usize] & (1 << target) != 0)
                            .collect()
                    },
                    &|pc| boundaries & (1 << pc) != 0,
                    &|pc| masks[(effects[pc as usize] & 3) as usize],
                    &|pc| masks[(effects[pc as usize] >> 2) as usize],
                )
            })
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1000))]
    #[test]
    fn random_graphs_with_interrupt_observers(cfg in random_graph()) {
        prop_assert!(validate(&cfg));
    }
}

fn solve(cfg: &Cfg) -> Liveness {
    liveness::solve(&liveness::node_pcs(cfg), cfg)
}

fn decode_chunk(pc: u32, bytes: &[u8]) -> PcMap<Insn> {
    let image = Image::new(pc, bytes.to_vec());
    let mut insns = PcMap::new();
    let mut at = pc;
    while image.contains(at) {
        match decode::at(&image, at) {
            Decoded::Insn(insn) => {
                at += insn.length;
                insns.insert(insn.pc, insn);
            }
            Decoded::Illegal(_) => panic!("unexpected exception entry at {at:#x}"),
        }
    }
    insns
}

fn hex(text: &str) -> Vec<u8> {
    (0..text.len() / 2)
        .map(|i| u8::from_str_radix(&text[2 * i..2 * i + 2], 16).unwrap())
        .collect()
}

fn graph(pins: &[u32], chunks: &[(u32, Vec<u8>)]) -> (PcMap<Insn>, Cfg) {
    let mut insns = PcMap::new();
    for (pc, bytes) in chunks {
        for (at, insn) in decode_chunk(*pc, bytes) {
            assert!(insns.insert(at, insn).is_none(), "test chunks overlap");
        }
    }
    let native = |pc: u32| insns.contains_key(&pc) && !pins.contains(&pc);
    let nodes = insns
        .iter()
        .map(|(&pc, insn)| {
            let reasons = if pins.contains(&pc) {
                vec![pins::Reason::UnitHook]
            } else {
                Vec::new()
            };
            (
                pc,
                cfg::node(&native, &reasons, insn, &semantics::of_insn(insn)),
            )
        })
        .collect();
    let cfg = Cfg {
        nodes,
        interrupt_observes: Ccr::NONE,
    };
    (insns, cfg)
}

fn hex_graph(pins: &[u32], chunks: &[(u32, &str)]) -> (PcMap<Insn>, Cfg) {
    let chunks: Vec<(u32, Vec<u8>)> = chunks.iter().map(|(pc, text)| (*pc, hex(text))).collect();
    graph(pins, &chunks)
}

fn check_live(solution: &Liveness, pc: u32, expected: &str) {
    assert_eq!(
        solution.live_out(pc, FlagMode::Lazy).to_string(),
        expected,
        "live after {pc:#x}"
    );
}

fn lowered(insns: &PcMap<Insn>, solution: &Liveness, pc: u32) -> Entry {
    let sem = semantics::of_insn(&insns[&pc]);
    lower::entry(
        FlagMode::Lazy,
        &sem,
        solution.live_out(pc, FlagMode::Lazy),
        MemoryPath::Inline,
    )
    .unwrap_or_else(|why| panic!("{why}"))
}

enum Lowering {
    Lazy(usize),
    X(usize),
    Clear,
    WriteData,
}

fn check_lowering(entry: &Entry, expected: &Lowering) {
    match expected {
        Lowering::Lazy(count) => assert_eq!(entry.counts.lazy_producers, *count, "lazy flag producers"),
        Lowering::X(count) => assert_eq!(entry.counts.eager_x_writes, *count, "standalone X writes"),
        Lowering::Clear => assert!(
            entry.stmts.contains(&CStmt::Assign(lower::field("cc_op"), CExpr::name("F3_CC_OP_NONE"))),
            "clear pending flags"
        ),
        Lowering::WriteData => assert!(
            entry.stmts.iter().any(|stmt| matches!(
                stmt,
                CStmt::Assign(CExpr::Index(base, _), _) if matches!(&**base, CExpr::Field(_, name) if name == "d")
            )),
            "preserve data write"
        ),
    }
}

struct InstructionCase {
    name: &'static str,
    chunks: Vec<(u32, &'static str)>,
    pins: Vec<u32>,
    expected: Vec<(u32, &'static str)>,
    code: Vec<(u32, Lowering)>,
}

fn instruction_cases() -> Vec<InstructionCase> {
    let case = |name,
                chunks: &[(u32, &'static str)],
                pins: &[u32],
                expected: &[(u32, &'static str)],
                code: Vec<(u32, Lowering)>| {
        InstructionCase {
            name,
            chunks: chunks.to_vec(),
            pins: pins.to_vec(),
            expected: expected.to_vec(),
            code,
        }
    };
    use Lowering::*;
    vec![
        case(
            "overwrite elides producer",
            &[(0x400, "700172024e75")],
            &[],
            &[(0x400, "X"), (0x402, "XNZVC")],
            vec![(0x400, Lazy(0)), (0x400, WriteData), (0x402, Lazy(1))],
        ),
        case(
            "conditional branch reads Z",
            &[(0x400, "b0816702760078004e75")],
            &[],
            &[(0x400, "XZ")],
            vec![(0x400, Lazy(1))],
        ),
        case(
            "flagless move preserves Z",
            &[(0x400, "b08120406702760078004e75")],
            &[],
            &[(0x400, "XZ")],
            vec![(0x400, Lazy(1))],
        ),
        case(
            "ADD keeps eager X and clears stale pending state",
            &[(0x400, "d2807400d98342c5")],
            &[],
            &[(0x400, "X")],
            vec![(0x400, Lazy(0)), (0x400, X(1)), (0x400, Clear)],
        ),
        case(
            "compare preserves X",
            &[(0x400, "d240b443e3544e75")],
            &[],
            &[(0x400, "X"), (0x402, "X")],
            vec![(0x400, X(1)), (0x402, Lazy(0))],
        ),
        case(
            "logic preserves X",
            &[(0x400, "d2402602e3544e75")],
            &[],
            &[(0x400, "X")],
            vec![],
        ),
        case(
            "RTS boundary",
            &[(0x400, "b0814e75")],
            &[],
            &[(0x400, "XNZVC")],
            vec![],
        ),
        case(
            "computed JMP boundary",
            &[(0x400, "b0814ed0")],
            &[],
            &[(0x400, "XNZVC")],
            vec![],
        ),
        case(
            "missing fallthrough",
            &[(0x400, "b081")],
            &[],
            &[(0x400, "XNZVC")],
            vec![],
        ),
        case(
            "known BRA",
            &[(0x400, "b08160044e714e7176004e75")],
            &[],
            &[(0x400, "X")],
            vec![],
        ),
        case(
            "missing BSR destination",
            &[(0x400, "b08161000100")],
            &[],
            &[(0x400, "XNZVC")],
            vec![],
        ),
        case(
            "loop back edge",
            &[(0x400, "76006706b44160fa4e717a004e75")],
            &[],
            &[(0x400, "XZ"), (0x404, "XZ")],
            vec![(0x404, Lazy(1))],
        ),
        case(
            "pin observes all",
            &[(0x400, "700172024e75")],
            &[0x402],
            &[(0x400, "XNZVC"), (0x402, "XNZVC")],
            vec![],
        ),
    ]
}

#[test]
fn instruction_liveness_and_lowering() {
    for case in instruction_cases() {
        let (insns, cfg) = hex_graph(&case.pins, &case.chunks);
        let solution = solve(&cfg);
        for (pc, flags) in &case.expected {
            check_live(&solution, *pc, flags);
        }
        for (pc, check) in &case.code {
            check_lowering(&lowered(&insns, &solution, *pc), check);
        }
        let _ = case.name;
    }
}

#[test]
fn known_call_enters_callee() {
    for (callee, expected) in [("76004e75", "X"), ("4e714e75", "XNZVC")] {
        let (_, cfg) = hex_graph(&[], &[(0x400, "b081610000fa76004e75"), (0x4fe, callee)]);
        assert_eq!(cfg.nodes[&0x402].succ, [0x4fe], "direct successor only");
        check_live(&solve(&cfg), 0x400, expected);
    }
}

#[test]
fn x_survives_pending_flags_in_the_runtime() {
    let check = |text: &str, program: Vec<Statement>| {
        let (_, cfg) = hex_graph(&[], &[(0x400, text)]);
        let solved = solve(&cfg);
        let liveness = |entries: &[refinement::Entry]| -> refinement::Liveness {
            entries
                .iter()
                .map(|entry| (entry.pc, solved.live_out(entry.pc, FlagMode::Lazy)))
                .collect()
        };
        match refinement::run_with(&liveness, 15, 64, 0x400, &program) {
            Outcome::Passed(_) => {}
            Outcome::Mismatch(why) => panic!("{why}"),
        }
    };
    check(
        "d2807400d98342c5",
        vec![
            add(Size::Long, d(0), d(1)),
            moveq(0, d(2)),
            insn(Op::Addx(Size::Long, d(3), d(4))),
            insn(Op::FromStatus(Status::Ccr, d(5))),
        ],
    );
    check(
        "d240b443e3544e75",
        vec![
            add(Size::Word, d(0), d(1)),
            insn(Op::Alu(Alu::Cmp, Size::Word, d(3), d(2))),
            insn(Op::Shift(Shift::Roxl, Size::Word, Count::Constant(1), d(4))),
            insn(Op::Rts),
        ],
    );
}

#[test]
fn both_branch_predecessors_supply_the_shared_tail() {
    let (_, cfg) = hex_graph(&[], &[(0x400, "70004e71670272014e71")]);
    let solved = solve(&cfg);
    check_live(&solved, 0x400, "XNZVC");
    check_live(&solved, 0x406, "XNZVC");
    let preds: Vec<u32> = cfg
        .nodes
        .iter()
        .filter(|(_, node)| node.succ.contains(&0x408))
        .map(|(&pc, _)| pc)
        .collect();
    assert_eq!(
        preds,
        [0x404, 0x406],
        "both predecessors flow into shared tail"
    );
}

#[test]
fn effects_follow_ir_semantics() {
    let cases = [
        ("7001", "", "NZVC"),
        ("d240", "", "XNZVC"),
        ("5240", "", "XNZVC"),
        ("5288", "", ""),
        ("b041", "", "NZVC"),
        ("d983", "XZ", "XNZVC"),
        ("c101", "XZ", "XNZVC"),
        ("81410000", "", ""),
        ("e348", "", "XNZVC"),
        ("e3a8", "", "NZVC"),
        ("e358", "", "NZVC"),
        ("e354", "X", "XNZVC"),
        ("6702", "Z", ""),
        ("6e02", "NZV", ""),
        ("56c8fffe", "Z", ""),
        ("51c8fffe", "", ""),
        ("57c0", "Z", ""),
        ("5dc0", "NV", ""),
        ("42c2", "XNZVC", ""),
        ("44c0", "", "XNZVC"),
        ("46c0", "XNZVC", ""),
        ("2602", "", "NZVC"),
        ("2040", "", ""),
        ("023c00ef", "XNZVC", "XNZVC"),
        ("003c0010", "XNZVC", "XNZVC"),
        ("0a3c0010", "XNZVC", "XNZVC"),
        ("80c1", "XNZV", "C"),
        ("4afc", "XNZVC", ""),
        ("a000", "XNZVC", ""),
        ("4e71", "", ""),
        ("51fc", "", ""),
    ];
    for (text, reads, writes) in cases {
        let pc = 0x400;
        let decoded = decode::at(&Image::new(pc, hex(text)), pc);
        let effects = Effects::of_sem(&semantics::of_decoded(pc, &decoded));
        assert_eq!(
            (effects.reads.to_string(), effects.writes.to_string()),
            (reads.to_string(), writes.to_string()),
            "{text}"
        );
    }
}

#[test]
fn producer_effects_and_lowering_over_every_opcode() {
    let extensions: [&[u8]; 2] = [
        &[0; 10],
        b"\x0c\x3a\x00\x00\x00\x00\x80\x00\x12\x34\x56\x78",
    ];
    for extension in extensions {
        for opcode in 0..=0xffffu32 {
            let mut bytes = vec![(opcode >> 8) as u8, opcode as u8];
            bytes.extend_from_slice(extension);
            let pc = 0x1000;
            let sem = semantics::of_decoded(pc, &decode::at(&Image::new(pc, bytes), pc));
            let lower = |live_out| lower::entry(FlagMode::Lazy, &sem, live_out, MemoryPath::Inline);
            let Ok(eager) = lower(Ccr::ALL) else { continue };
            if eager.counts.lazy_producers == 0 {
                continue;
            }
            let effects = Effects::of_sem(&sem);
            assert!(
                Ccr::NZVC.subset(effects.writes),
                "{opcode:04x}: summary misses lazy producer writes"
            );
            for live in [Ccr::NONE, x(), Ccr::NZVC] {
                let entry = lower(live).unwrap_or_else(|why| panic!("{why}"));
                assert!(
                    live.inter(Ccr::NZVC) != Ccr::NONE || entry.counts.lazy_producers == 0,
                    "{opcode:04x}: dead lazy producer retained"
                );
                assert!(
                    x().subset(live) || entry.counts.eager_x_writes == 0,
                    "{opcode:04x}: dead eager X retained"
                );
            }
        }
    }
}

#[test]
fn selected_cfg_and_certificate() {
    let config = parse(&fixture(&[(
        "extra",
        "[cpu]\ninterrupt_observes = [\"Z\"]\n",
    )]))
    .unwrap();
    let mut bytes = vec![0u8; 0x400];
    bytes.extend_from_slice(b"\x70\x00\x72\x00\x4e\x75");
    let program = discover(Game {
        config,
        rom: Image::new(0, bytes),
        exclusions: Vec::new(),
    })
    .unwrap();
    let selection = program.select(None).unwrap();
    let semantics = cfg::semantics(&selection);
    let build = |resets: &[u32]| {
        let classifications: Vec<Classification> = resets
            .iter()
            .map(|&pc| Classification {
                pc,
                base: 0,
                offset: 0,
                kind: ClassificationKind::Reset,
                instruction: String::new(),
                evidence: String::new(),
            })
            .collect();
        let groups = Groups::make("", 0, 0, 0, Vec::new(), Vec::new(), classifications);
        let pins: Pins = pins::collect(&selection, &semantics, &groups);
        cfg::build(&selection, &semantics, &pins).unwrap()
    };
    let plain = build(&[]);
    check_live(&solve(&plain), 0x400, "XZ");
    let cfg = build(&[0x402]);
    assert!(!cfg.native(0x402), "sprite reset is not native");
    let node = cfg.nodes[&0x400].clone();
    assert!(
        node.boundaries.contains(&Boundary::LeavesNative(0x402)),
        "edge to pinned target leaves native code"
    );
    assert!(
        cfg::check(&program, &cfg).is_ok(),
        "CFG accepts correct edges"
    );
    let mut fabricated = cfg.clone();
    fabricated.nodes.insert(
        0x400,
        Node {
            succ: vec![0x404],
            ..node
        },
    );
    assert!(
        cfg::check(&program, &fabricated).is_err(),
        "CFG rejects a fabricated edge"
    );
}

#[test]
fn direct_calls_rte_and_uncertain_exits() {
    let analyse = |chunks: &[(u32, &str)]| {
        let (insns, cfg) = hex_graph(&[], chunks);
        irq_contract::analyse(&|pc| insns.get(&pc), &cfg, 0x400)
    };
    let proven = |chunks: &[(u32, &str)], flags: &str| match analyse(chunks) {
        Verdict::Proven(actual) => assert_eq!(actual.to_string(), flags, "observed"),
        Verdict::Unknown { why, .. } => panic!("{why}"),
    };
    // The return site reads Z. Only the callee's MOVEQ decides if Z is inherited.
    proven(&[(0x400, "610000fe57c04e73"), (0x500, "70004e75")], "");
    proven(&[(0x400, "610000fe57c04e73"), (0x500, "4e714e75")], "Z");
    proven(&[(0x400, "4e73")], "");
    for text in ["4ed0", "30174e73"] {
        assert!(
            matches!(
                analyse(&[(0x400, text)]),
                Verdict::Unknown { at: 0x400, .. }
            ),
            "expected unknown at entry for {text}"
        );
    }
}

#[test]
fn andi_to_sr_replaces_carry() {
    let writes = irq_contract::status_logic(Alu::And, 0xf8fe);
    assert_eq!(writes.to_string(), "C", "written flags");
}

enum Expected {
    Proven(&'static str),
    Unknown(&'static str),
}

fn irq_cases() -> Vec<(&'static str, Vec<Statement>, Expected)> {
    use Expected::{Proven, Unknown};
    let sr = |op, mask| insn(Op::LogicStatus(op, Status::Sr, mask));
    let rte = || insn(Op::Rte);
    let push = || move_(Size::Long, d(1), Ea::Predec(7));
    let pop = || insn(Op::Adda(Size::Word, imm(4), 7));
    let load = |reg, disp| move_(Size::Word, Ea::Disp { reg, disp }, d(0));
    let lea = |disp| insn(Op::Lea(Ea::Disp { reg: 7, disp }, 0));
    let bitfield = |offset, width| {
        insn(Op::Bitfield {
            operation: BitfieldOp::Bftst,
            offset: Count::Constant(offset),
            width: Count::Constant(width),
            operand: Ea::Ind(7),
        })
    };
    vec![
        (
            "ORI to SR preserves inherited flags",
            vec![sr(Alu::Or, 0x0700), insn(Op::Scc(Cond::Cs, d(0))), rte()],
            Proven("C"),
        ),
        (
            "ANDI to SR preserves inherited flags",
            vec![sr(Alu::And, 0xf8ff), insn(Op::Scc(Cond::Cs, d(0))), rte()],
            Proven("C"),
        ),
        (
            "ANDI to SR reads inherited flags",
            vec![sr(Alu::And, 0xf8fe), rte()],
            Proven("XNZVC"),
        ),
        (
            "MOVE from SR reads all flags",
            vec![insn(Op::FromStatus(Status::Sr, d(0))), rte()],
            Proven("XNZVC"),
        ),
        ("A5-relative load", vec![load(5, 0x1234), rte()], Proven("")),
        (
            "load at entry A7",
            vec![move_(Size::Word, Ea::Ind(7), d(0)), rte()],
            Unknown("memory read may observe stacked CCR"),
        ),
        (
            "load at A7+4 after a push",
            vec![push(), load(7, 4), pop(), rte()],
            Unknown("memory read may observe stacked CCR"),
        ),
        ("load beyond the SR", vec![load(7, 2), rte()], Proven("")),
        (
            "load through an alias outside the SR",
            vec![lea(8), move_(Size::Word, Ea::Ind(0), d(0)), rte()],
            Proven(""),
        ),
        (
            "load through an alias back into the SR",
            vec![lea(8), load(0, -8), rte()],
            Unknown("memory read may observe stacked CCR"),
        ),
        (
            "bitfield ends before the CCR",
            vec![bitfield(0, 8), rte()],
            Proven(""),
        ),
        (
            "bitfield straddles the CCR",
            vec![bitfield(7, 2), rte()],
            Unknown("memory read may observe stacked CCR"),
        ),
        (
            "indexed update loses A7",
            vec![insn(Op::Adda(Size::Long, d(0), 7)), rte()],
            Unknown("stack pointer lost"),
        ),
        (
            "RTE with adjusted A7",
            vec![push(), rte()],
            Unknown("RTE at a nonzero stack offset"),
        ),
        (
            "RESET and reboot reload A7",
            vec![
                insn(Op::Reset),
                bra("boot"),
                label("boot"),
                insn(Op::Movec(ControlMove::ToControl, Reg::D(0), Control::Cacr)),
                insn(Op::ToStatus(Status::Sr, imm(0x2700))),
                insn(Op::Movea(Size::Long, imm(0x410000), 7)),
                insn(Op::Jmp(Ea::Ind(0))),
            ],
            Proven(""),
        ),
        (
            "TRAP inside a handler",
            vec![insn(Op::Trap(0))],
            Unknown("handler may raise an exception"),
        ),
        (
            "LINK and UNLK preserve the stack offset",
            vec![insn(Op::Link(6, -8)), insn(Op::Unlk(6)), rte()],
            Proven(""),
        ),
        (
            "MOVEM restores a saved stack alias",
            vec![
                lea(0),
                insn(Op::Movem(
                    Direction::ToMemory,
                    Size::Long,
                    vec![Reg::A(0)],
                    Ea::Predec(7),
                )),
                insn(Op::Movea(Size::Long, imm(0), 0)),
                insn(Op::Movem(
                    Direction::FromMemory,
                    Size::Long,
                    vec![Reg::A(0)],
                    Ea::Postinc(7),
                )),
                move_(Size::Word, Ea::Ind(0), d(0)),
                rte(),
            ],
            Unknown("memory read may observe stacked CCR"),
        ),
        (
            "STOP with F3 interrupts masked",
            vec![insn(Op::Stop(0x2700)), insn(Op::Trap(0))],
            Proven(""),
        ),
        (
            "STOP with interrupts enabled resumes",
            vec![insn(Op::Stop(0x2000)), rte()],
            Proven(""),
        ),
    ]
}

#[test]
fn irq_handler_cases() {
    for (name, statements, expected) in irq_cases() {
        let rom = asm::assemble(0x400, &statements);
        let (insns, cfg) = graph(&[], &[(rom.base, rom.bytes.to_vec())]);
        let verdict = irq_contract::analyse(&|pc| insns.get(&pc), &cfg, rom.base);
        match (expected, verdict) {
            (Expected::Proven(expected), Verdict::Proven(flags)) => {
                assert_eq!(flags.to_string(), expected, "{name}")
            }
            (Expected::Unknown(expected), Verdict::Unknown { why, .. }) => {
                assert_eq!(why, expected, "{name}")
            }
            (Expected::Proven(_), Verdict::Unknown { at, why, .. }) => {
                panic!("{name}: Unknown at {at:#x}: {why}")
            }
            (Expected::Unknown(why), Verdict::Proven(flags)) => {
                panic!("{name}: expected {why}, proved {flags}")
            }
        }
    }
}
