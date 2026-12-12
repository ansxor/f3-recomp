use crate::support::asm::*;
use crate::support::insn_gen::Rng;
use crate::support::refinement::{self, Outcome};
use f3recomp::m68k::insn::*;

const SEED: u32 = 0xd6_8020;

fn sign(rng: &mut Rng) -> Signedness {
    if rng.below(2) == 0 {
        Signedness::Signed
    } else {
        Signedness::Unsigned
    }
}

fn width(rng: &mut Rng) -> Size {
    match rng.below(3) {
        0 => Size::Byte,
        1 => Size::Word,
        _ => Size::Long,
    }
}

fn word_or_long(rng: &mut Rng) -> Size {
    if rng.below(2) == 0 {
        Size::Word
    } else {
        Size::Long
    }
}

fn pair(rng: &mut Rng) -> (Ea, Ea) {
    let src = rng.reg();
    let dst = rng.reg();
    if rng.below(2) == 0 {
        (d(src), d(dst))
    } else {
        (Ea::Predec(src), Ea::Predec(dst))
    }
}

fn operand(rng: &mut Rng) -> Ea {
    match rng.below(5) {
        0 => d(rng.reg()),
        1 => Ea::Ind(rng.reg()),
        2 => Ea::Predec(rng.reg()),
        3 => Ea::Postinc(rng.reg()),
        _ => imm(rng.below(0x10000) - 0x8000),
    }
}

fn alterable(rng: &mut Rng) -> Ea {
    if rng.below(2) == 0 {
        d(rng.reg())
    } else {
        Ea::Postinc(rng.reg())
    }
}

fn cas_registers(rng: &mut Rng) -> CasRegisters {
    CasRegisters {
        compare: rng.reg(),
        update: rng.reg(),
    }
}

fn cas_operand(rng: &mut Rng) -> CasOperand {
    let address = if rng.below(2) == 0 {
        Reg::D(rng.reg())
    } else {
        Reg::A(rng.reg())
    };
    CasOperand {
        address,
        registers: cas_registers(rng),
    }
}

const FORMS: i64 = 14;

fn instruction(rng: &mut Rng, form: i64) -> Op {
    match form {
        0 => {
            let sign = sign(rng);
            let operand = operand(rng);
            Op::MulWord(sign, operand, rng.reg())
        }
        1 => {
            let sign = sign(rng);
            let operand = operand(rng);
            let low = rng.reg();
            let high = if rng.below(2) == 0 {
                None
            } else {
                Some(rng.reg())
            };
            Op::MulLong {
                sign,
                operand,
                low,
                high,
            }
        }
        2 => {
            let sign = sign(rng);
            let operand = operand(rng);
            Op::DivWord(sign, operand, rng.reg())
        }
        3 => {
            let quotient = rng.reg();
            let remainder = rng.reg();
            let dividend = if rng.below(2) == 0 {
                Dividend::Single(quotient)
            } else {
                Dividend::Double {
                    low: quotient,
                    high: remainder,
                }
            };
            let sign = sign(rng);
            let operand = operand(rng);
            Op::DivLong {
                sign,
                operand,
                dividend,
                quotient,
                remainder,
            }
        }
        4 => {
            let (src, dst) = pair(rng);
            Op::Abcd(src, dst)
        }
        5 => {
            let (src, dst) = pair(rng);
            Op::Sbcd(src, dst)
        }
        6 => Op::Unary(Unary::Nbcd, Size::Byte, alterable(rng)),
        7 => Op::Unary(Unary::Tas, Size::Byte, alterable(rng)),
        8 => {
            let (src, dst) = pair(rng);
            Op::Pack(src, dst, rng.below(0x10000) - 0x8000)
        }
        9 => {
            let (src, dst) = pair(rng);
            Op::Unpk(src, dst, rng.below(0x10000) - 0x8000)
        }
        10 => {
            let size = width(rng);
            let registers = cas_registers(rng);
            Op::Cas(size, registers, Ea::Postinc(rng.reg()))
        }
        11 => {
            let size = word_or_long(rng);
            let first = cas_operand(rng);
            Op::Cas2(size, first, cas_operand(rng))
        }
        12 => {
            let size = word_or_long(rng);
            let operand = operand(rng);
            Op::Chk(size, operand, rng.reg())
        }
        _ => {
            let kind = if rng.below(2) == 0 {
                Bounds::Check
            } else {
                Bounds::Compare
            };
            let size = width(rng);
            Op::Bounds(kind, size, Ea::Ind(rng.reg()), Reg::D(rng.reg()))
        }
    }
}

#[test]
fn random_arithmetic_programs() {
    let mut rng = Rng::new(u64::from(SEED));
    let mut total = 0;
    let all_forms: Vec<Statement> = (0..FORMS)
        .map(|form| insn(instruction(&mut rng, form)))
        .collect();
    for _ in 0..4 {
        let mut program = all_forms.clone();
        for _ in 0..40 {
            let form = rng.below(FORMS);
            program.push(insn(instruction(&mut rng, form)));
        }
        program.push(insn(Op::DivWord(Signedness::Signed, imm(0), 0)));
        match refinement::run(SEED, 120, 0x1000, &program) {
            Outcome::Passed(comparisons) => total += comparisons,
            Outcome::Mismatch(reason) => panic!("{reason}"),
        }
    }
    println!("{total} family d eager/lazy comparisons passed (seed {SEED:#x})");
}
