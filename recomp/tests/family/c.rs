use crate::support::asm::*;
use crate::support::insn_gen::Rng;
use crate::support::refinement::{self, Outcome};
use f3recomp::m68k::insn::*;

const SEED: u32 = 0xc031;
const BASE: u32 = 0x1000;
const SAMPLES: usize = 120;

const SHIFTS: [Shift; 8] = [
    Shift::Asr,
    Shift::Asl,
    Shift::Lsr,
    Shift::Lsl,
    Shift::Roxr,
    Shift::Roxl,
    Shift::Ror,
    Shift::Rol,
];
const BITS: [BitOp; 4] = [BitOp::Btst, BitOp::Bchg, BitOp::Bclr, BitOp::Bset];
const CONDITIONS: [Cond; 16] = [
    Cond::T,
    Cond::F,
    Cond::Hi,
    Cond::Ls,
    Cond::Cc,
    Cond::Cs,
    Cond::Ne,
    Cond::Eq,
    Cond::Vc,
    Cond::Vs,
    Cond::Pl,
    Cond::Mi,
    Cond::Ge,
    Cond::Lt,
    Cond::Gt,
    Cond::Le,
];

fn bitfields(reg: u8) -> [BitfieldOp; 8] {
    [
        BitfieldOp::Bftst,
        BitfieldOp::Bfextu(reg),
        BitfieldOp::Bfchg,
        BitfieldOp::Bfexts(reg),
        BitfieldOp::Bfclr,
        BitfieldOp::Bfffo(reg),
        BitfieldOp::Bfset,
        BitfieldOp::Bfins(reg),
    ]
}

fn check(name: &str, program: &[Statement]) {
    match refinement::run(SEED, SAMPLES, BASE, program) {
        Outcome::Passed(count) => {
            println!("{name}: {count} eager/lazy comparisons passed (seed {SEED:#x})");
        }
        Outcome::Mismatch(message) => panic!("{name}: {message}"),
    }
}

fn memory(rng: &mut Rng) -> Ea {
    match rng.below(3) {
        0 => Ea::Ind(rng.reg()),
        1 => Ea::Postinc(7),
        _ => Ea::Predec(rng.reg()),
    }
}

fn operand(rng: &mut Rng) -> Ea {
    if rng.yes() { d(rng.reg()) } else { memory(rng) }
}

fn count(rng: &mut Rng, limit: i64, base: i64) -> Count {
    if rng.yes() {
        Count::DataRegister(rng.reg())
    } else {
        Count::Constant(base + rng.below(limit))
    }
}

fn instruction(rng: &mut Rng, family: usize, index: usize) -> Statement {
    insn(match family {
        0 => {
            let operation = SHIFTS[index % SHIFTS.len()];
            if rng.yes() {
                let size = rng.size_any();
                let counted = count(rng, 8, 1);
                Op::Shift(operation, size, counted, d(rng.reg()))
            } else {
                Op::Shift(operation, Size::Word, Count::Constant(1), memory(rng))
            }
        }
        1 => {
            let number = count(rng, 256, 0);
            Op::Bit(BITS[index % BITS.len()], number, operand(rng))
        }
        2 => {
            let operations = bitfields(rng.reg());
            let operand = match rng.below(3) {
                0 => d(rng.reg()),
                1 => Ea::Ind(rng.reg()),
                _ => Ea::Disp {
                    reg: rng.reg(),
                    disp: rng.below(16) - 8,
                },
            };
            let offset = count(rng, 32, 0);
            let width = count(rng, 32, 1);
            Op::Bitfield {
                operation: operations[index % operations.len()],
                offset,
                width,
                operand,
            }
        }
        _ => Op::Scc(CONDITIONS[index % CONDITIONS.len()], operand(rng)),
    })
}

#[test]
fn random_programs() {
    let mut rng = Rng::new(u64::from(SEED));
    for program in 1..=4 {
        let mut generated = Vec::new();
        for index in 0..16 {
            let group: Vec<Statement> = (0..4)
                .map(|family| instruction(&mut rng, family, index))
                .collect();
            // Seed pending producers among the family instructions so a later reader can
            // distinguish live flags from flags the lowerer elided.
            let dst = d(rng.reg());
            let second = if index % 2 == 0 {
                add(Size::Long, d(rng.reg()), dst)
            } else {
                moveq(0, dst)
            };
            generated.push(second);
            generated.extend(group);
        }
        check(&format!("random program {program}"), &generated);
    }
}

#[test]
fn forward_branches() {
    check(
        "forward branches",
        &[
            add(Size::Byte, d(0), d(1)),
            insn(Op::Shift(
                Shift::Roxl,
                Size::Long,
                Count::DataRegister(1),
                d(1),
            )),
            bcc(Cond::Cs, "insert"),
            insn(Op::Bit(BitOp::Bchg, Count::DataRegister(1), Ea::Postinc(7))),
            insn(Op::Scc(Cond::Ne, Ea::Predec(7))),
            bra("join"),
            label("insert"),
            insn(Op::Bitfield {
                operation: BitfieldOp::Bfins(1),
                offset: Count::DataRegister(1),
                width: Count::DataRegister(1),
                operand: Ea::Ind(0),
            }),
            insn(Op::Scc(Cond::Mi, d(1))),
            label("join"),
            insn(Op::Shift(
                Shift::Asr,
                Size::Word,
                Count::Constant(1),
                Ea::Postinc(7),
            )),
            insn(Op::Scc(Cond::Vs, Ea::Postinc(7))),
        ],
    );
}
