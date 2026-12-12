use crate::support::asm::*;
use crate::support::insn_gen::Rng;
use crate::support::refinement::{self, Outcome};
use f3recomp::m68k::insn::*;

const SEED: u32 = 0xf313;

fn program(random: &mut Rng) -> Vec<Statement> {
    let widths = [Size::Byte, Size::Word, Size::Long];
    let operations = [Alu::Add, Alu::Sub, Alu::Cmp, Alu::And, Alu::Or, Alu::Eor];
    let mut random_instruction = |index: usize| {
        let width = random.pick(&widths);
        let reg = |random: &mut Rng| random.reg();
        let data = |random: &mut Rng| d(reg(random));
        // Memory operands use A7, which the other instructions leave alone.
        let operand = |random: &mut Rng| match random.below(4) {
            0 => data(random),
            1 => Ea::Ind(7),
            2 => Ea::Postinc(7),
            _ => Ea::Predec(7),
        };
        let immediate = |random: &mut Rng| imm(random.pick(&[-32768, -1, 0, 1, 8, 127, 255]));
        insn(match index % 16 {
            0 => {
                let operation = random.pick(&[Alu::Add, Alu::Sub, Alu::And, Alu::Or, Alu::Eor]);
                let src = data(random);
                Op::Alu(operation, width, src, operand(random))
            }
            1 => {
                let operation = random.pick(&[Alu::Add, Alu::Sub, Alu::Cmp, Alu::And, Alu::Or]);
                let src = operand(random);
                Op::Alu(operation, width, src, data(random))
            }
            2 => {
                let operation = random.pick(&operations);
                let src = immediate(random);
                Op::Alu(operation, width, src, operand(random))
            }
            3 => {
                let operation = random.pick(&[Alu::Add, Alu::Sub]);
                let value = 1 + i64::from(reg(random));
                Op::Alu(operation, width, imm(value), operand(random))
            }
            4 => Op::Alu(Alu::Cmp, width, Ea::Postinc(7), Ea::Postinc(7)),
            5 => Op::Adda(Size::Word, immediate(random), 0),
            6 => Op::Suba(Size::Long, Ea::Postinc(7), 1),
            7 => {
                let src = data(random);
                Op::Cmpa(Size::Word, src, reg(random))
            }
            8 => {
                let src = data(random);
                Op::Addx(width, src, data(random))
            }
            9 => {
                let src = data(random);
                Op::Subx(width, src, data(random))
            }
            10 => Op::Addx(width, Ea::Predec(7), Ea::Predec(7)),
            11 => Op::Subx(width, Ea::Predec(7), Ea::Predec(7)),
            12 => Op::Unary(Unary::Negx, width, operand(random)),
            13 => {
                let operation = random.pick(&[Unary::Neg, Unary::Not, Unary::Clr, Unary::Tst]);
                Op::Unary(operation, width, operand(random))
            }
            14 => Op::Ext(
                random.pick(&[Extend::ByteToWord, Extend::ByteToLong, Extend::WordToLong]),
                reg(random),
            ),
            _ => Op::Swap(reg(random)),
        })
    };
    (0..64).map(&mut random_instruction).collect()
}

#[test]
fn random_programs() {
    let mut random = Rng::new(u64::from(SEED));
    let samples = 120;
    let mut comparisons = 0;
    for index in 0..4 {
        match refinement::run(SEED + index, samples, 0x1000, &program(&mut random)) {
            refinement::Outcome::Passed(count) => comparisons += count,
            Outcome::Mismatch(message) => panic!("program {index}: {message}"),
        }
    }
    println!("{comparisons} eager/lazy comparisons passed (program seed {SEED:#x})");
}
