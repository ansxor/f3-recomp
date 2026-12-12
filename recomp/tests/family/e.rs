use crate::support::asm::*;
use crate::support::insn_gen::Rng;
use crate::support::refinement::{self, Outcome};
use f3recomp::m68k::insn::*;

const BASE: u32 = 0x1000;
const SEED: u32 = 0x68020;
const SAMPLES: usize = 120;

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

fn refine(program: &[Statement]) {
    match refinement::run(SEED, SAMPLES, BASE, program) {
        Outcome::Passed(count) => {
            println!("{count} eager/lazy comparisons passed (seed {SEED:#x})");
        }
        Outcome::Mismatch(message) => panic!("{message}"),
    }
}

#[test]
fn seeded_status_and_branches() {
    let mut random = Rng::new(u64::from(SEED));
    let mut program = Vec::new();
    for index in 0..48 {
        let join = format!("join_{index}");
        let status = random.pick(&[Status::Sr, Status::Ccr]);
        let condition = random.pick(&CONDITIONS);
        let bits = random.below(if status == Status::Sr { 0x4000 } else { 0x100 });
        program.push(moveq(random.below(256) - 128, d(random.reg())));
        program.push(insn(Op::LogicStatus(
            random.pick(&[Alu::And, Alu::Or, Alu::Eor]),
            status,
            bits,
        )));
        program.push(match random.below(3) {
            0 => bra(&join),
            1 => bcc(
                if matches!(condition, Cond::T | Cond::F) {
                    Cond::Ne
                } else {
                    condition
                },
                &join,
            ),
            _ => dbcc(condition, random.reg(), &join),
        });
        program.push(insn(Op::ToStatus(status, imm(bits))));
        program.push(label(&join));
        program.push(insn(Op::FromStatus(status, d(random.reg()))));
    }
    program.push(insn(Op::Nop));
    refine(&program);
}

#[test]
fn control_transfers() {
    let indirect = Ea::Indexed {
        base: Base::Areg(7),
        disp: 8,
        index: Some(Index {
            reg: Reg::D(2),
            long: false,
            scale: 4,
        }),
        indirect: Indirect::Post(4),
    };
    let mut program = Vec::new();
    for width in [Size::Byte, Size::Word, Size::Long] {
        program.push(insn(Op::Moves(
            Direction::ToMemory,
            width,
            Reg::A(0),
            Ea::Postinc(0),
        )));
        program.push(insn(Op::Moves(
            Direction::FromMemory,
            width,
            Reg::A(0),
            Ea::Predec(0),
        )));
        program.push(insn(Op::Moves(
            Direction::FromMemory,
            width,
            Reg::D(0),
            Ea::Ind(0),
        )));
    }
    for control in [
        Control::Sfc,
        Control::Dfc,
        Control::Cacr,
        Control::Usp,
        Control::Vbr,
        Control::Caar,
        Control::Msp,
        Control::Isp,
    ] {
        program.push(insn(Op::Movec(ControlMove::ToControl, Reg::D(2), control)));
        program.push(insn(Op::Movec(
            ControlMove::FromControl,
            Reg::A(3),
            control,
        )));
    }
    program.extend([
        insn(Op::MoveUsp(ControlMove::ToControl, 2)),
        insn(Op::MoveUsp(ControlMove::FromControl, 3)),
        bsr("callee"),
        insn(Op::Jsr(indirect.clone())),
        insn(Op::Jmp(indirect)),
        label("callee"),
        insn(Op::Rts),
        insn(Op::Rtd(-16)),
        insn(Op::Rtr),
        insn(Op::Rte),
        insn(Op::Trap(3)),
        insn(Op::Trapcc(Cond::Eq, Some((Size::Long, 42)))),
        insn(Op::Trapv),
        insn(Op::Reset),
        insn(Op::Stop(0x2000)),
    ]);
    refine(&program);
}
