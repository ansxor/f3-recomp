mod common;

use common::{fixture, parse};
use f3recomp::analyse::cfg::{self, Cfg};
use f3recomp::analyse::idle_loop::{self, IdleLoop, Rule, Shape, Violation};
use f3recomp::analyse::pins::Reason;
use f3recomp::analyse::sem::{BinOp, Expr, Register};
use f3recomp::analyse::semantics;
use f3recomp::base::ccr::Ccr;
use f3recomp::base::image::Image;
use f3recomp::base::pc::PcMap;
use f3recomp::config::Game;
use f3recomp::discover::discovery::discover;
use f3recomp::discover::program::Program;
use f3recomp::m68k::decode::{self, Decoded};
use f3recomp::m68k::insn::{Cond, Size};

const CHUNKS: [(u32, &str); 6] = [
    (0x400, "60fe"),
    (0x410, "4a2d001056c8fffa4e75"),
    (0x420, "4a6d002066fa4e75"),
    (0x440, "4eb90000046060f8"),
    (0x460, "4eb804704e75"),
    (0x470, "202d00304c3c0800000000075a802b40003048404e75"),
];

fn hex(text: &str) -> Vec<u8> {
    (0..text.len() / 2)
        .map(|i| u8::from_str_radix(&text[2 * i..2 * i + 2], 16).unwrap())
        .collect()
}

fn fixture_program(chunks: &[(u32, &str)]) -> Program {
    let config = parse(&fixture(&[])).unwrap();
    let rom = Image::new(0, vec![0; 0x500]);
    let mut program = discover(Game {
        config,
        rom,
        exclusions: Vec::new(),
    })
    .unwrap();
    let mut decoded = PcMap::new();
    for (base, text) in chunks {
        let image = Image::new(*base, hex(text));
        let mut pc = *base;
        while image.contains(pc) {
            match decode::at(&image, pc) {
                Decoded::Insn(insn) => {
                    pc += insn.length;
                    decoded.insert(insn.pc, Decoded::Insn(insn));
                }
                Decoded::Illegal(_) => panic!("unexpected illegal instruction at {pc:#x}"),
            }
        }
    }
    program.decoded = decoded;
    program
}

fn analyse(pinned: &[u32], chunks: &[(u32, &str)]) -> (Program, Cfg, PcMap<IdleLoop>) {
    let program = fixture_program(chunks);
    let native = |pc: u32| program.decoded.contains_key(&pc) && !pinned.contains(&pc);
    let nodes = program
        .decoded
        .keys()
        .map(|&pc| {
            let insn = program.insn(pc).unwrap();
            let pins = if pinned.contains(&pc) {
                vec![Reason::UnitHook]
            } else {
                Vec::new()
            };
            (
                pc,
                cfg::node(&native, &pins, insn, &semantics::of_insn(insn)),
            )
        })
        .collect();
    let cfg = Cfg {
        nodes,
        interrupt_observes: Ccr::NONE,
    };
    let loops = idle_loop::find(&program, &|pc| cfg.native(pc));
    (program, cfg, loops)
}

fn describe(violations: &[Violation]) -> String {
    violations
        .iter()
        .map(idle_loop::describe_violation)
        .collect::<Vec<_>>()
        .join("\n")
}

fn check_rejected(program: &Program, cfg: &Cfg, idle: &IdleLoop, rule: Rule) {
    let loops = PcMap::from([(idle.head, idle.clone())]);
    match idle_loop::check_all(program, cfg, &loops) {
        Err(violations)
            if violations
                == [Violation {
                    head: idle.head,
                    rule,
                }] => {}
        Err(violations) => panic!("{}", describe(&violations)),
        Ok(()) => panic!("invalid certificate accepted"),
    }
}

#[test]
fn recognises_spin_poll_and_affine() {
    let (program, cfg, loops) = analyse(&[], &CHUNKS);
    let names: Vec<(u32, &str)> = loops
        .iter()
        .map(|(&pc, idle)| (pc, idle_loop::to_tsv(&idle.shape)))
        .collect();
    assert_eq!(
        names,
        [(0x400, "spin"), (0x420, "poll"), (0x440, "affine")],
        "heads and TSV shape names"
    );
    let address = |disp| Expr::bin(BinOp::Add, Expr::Reg(Register::A(5)), Expr::Const(disp));
    assert_eq!(
        loops[&0x420].shape,
        Shape::PollBcc {
            address: address(32),
            size: Size::Word,
            cond: Cond::Ne
        },
        "poll address, size and condition"
    );
    assert_eq!(
        loops[&0x440].shape,
        Shape::Affine { word: address(48) },
        "affine word"
    );
    assert_eq!(
        loops[&0x440].path,
        [
            0x440, 0x460, 0x470, 0x474, 0x47c, 0x47e, 0x482, 0x484, 0x464, 0x446
        ],
        "affine execution order across the nested call"
    );
    if let Err(violations) = idle_loop::check_all(&program, &cfg, &loops) {
        panic!("{}", describe(&violations));
    }
}

#[test]
fn requires_plain_native_code() {
    let (_, _, loops) = analyse(&[0x47c], &CHUNKS);
    let heads: Vec<u32> = loops.keys().copied().collect();
    assert_eq!(
        heads,
        [0x400, 0x420],
        "pinned affine instruction excludes the loop"
    );
}

#[test]
fn rejects_counted_polls_and_unsuitable_eas() {
    for code in [
        "4a2d001056c8fffa",
        "4a2d001051c9fffa",
        "4a1d67fc",
        "4a35000067fa",
        "4a3a000267fa",
    ] {
        let (_, _, loops) = analyse(&[], &[(0x400, code)]);
        assert!(loops.is_empty(), "{code}");
    }
}

#[test]
fn rejects_a_corrupted_path() {
    let (program, cfg, loops) = analyse(&[], &CHUNKS);
    let mut idle = loops[&0x440].clone();
    idle.path = [vec![0x440, 0x470], idle.path[2..].to_vec()].concat();
    check_rejected(&program, &cfg, &idle, Rule::Cycle);
}

#[test]
fn rejects_arithmetic_that_writes_memory() {
    let (_, _, loops) = analyse(&[], &CHUNKS);
    let idle = loops[&0x440].clone();
    // ADDQ.L #5,D0 becomes ADDQ.L #5,(A0), preserving the path and length.
    let mut chunks: Vec<(u32, &str)> = CHUNKS
        .iter()
        .copied()
        .filter(|(pc, _)| *pc != 0x470)
        .collect();
    chunks.push((0x470, "202d00304c3c0800000000075a902b40003048404e75"));
    let (program, cfg, found) = analyse(&[], &chunks);
    assert!(
        !found.contains_key(&idle.head),
        "detector rejects memory arithmetic"
    );
    check_rejected(&program, &cfg, &idle, Rule::BodyEffects);
}
