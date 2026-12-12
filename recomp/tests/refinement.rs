mod support;

use f3recomp::analyse::semantics;
use f3recomp::base::ccr::Ccr;
use f3recomp::m68k::insn::*;
use support::asm::*;
use support::insn_gen::Rng;
use support::refinement::{self, Entry, Outcome};

const BASE: u32 = 0x1000;
const SEED: u32 = 0xf312;
const SAMPLES: usize = 120;

fn check(name: &str, program: &[Statement]) {
    match refinement::run(SEED, SAMPLES, BASE, program) {
        Outcome::Passed(count) => {
            println!("{name}: {count} eager/lazy comparisons passed (seed {SEED:#x})");
        }
        Outcome::Mismatch(message) => panic!("{name}: {message}"),
    }
}

fn producer(pc: u32, op: Op) -> Entry {
    let insn = Insn { pc, length: 2, op };
    Entry {
        pc,
        sem: semantics::of_insn(&insn),
    }
}

#[test]
fn straight_line() {
    let mut random = Rng::new(u64::from(SEED));
    let reg = |random: &mut Rng| d(random.reg());
    let mut generated = Vec::new();
    for _ in 0..40 {
        let width = random.size_any();
        generated.push(match random.below(4) {
            0 => moveq(random.below(256) - 128, reg(&mut random)),
            1 => {
                let src = reg(&mut random);
                move_(width, src, reg(&mut random))
            }
            2 => {
                let src = reg(&mut random);
                insn(Op::Addx(width, src, reg(&mut random)))
            }
            _ => {
                let operation =
                    random.pick(&[Alu::Add, Alu::Sub, Alu::Cmp, Alu::And, Alu::Or, Alu::Eor]);
                let src = reg(&mut random);
                insn(Op::Alu(operation, width, src, reg(&mut random)))
            }
        });
    }
    let live = refinement::local_liveness(&[
        producer(BASE, Op::Alu(Alu::Add, Size::Long, d(0), d(1))),
        producer(BASE + 2, Op::Moveq(0, 2)),
    ]);
    assert_eq!(
        live[&BASE].to_string(),
        "X",
        "MOVEQ preserves only X from ADD"
    );
    let mut program = vec![
        add(Size::Long, d(0), d(1)),
        moveq(0, d(2)),
        insn(Op::Addx(Size::Long, d(2), d(1))),
        insn(Op::Alu(Alu::Sub, Size::Long, d(0), d(1))),
        add(Size::Long, d(1), d(2)),
        move_(Size::Long, d(2), Ea::Predec(1)),
        move_(Size::Byte, Ea::Postinc(7), d(3)),
        insn(Op::Movea(Size::Word, d(3), 2)),
        insn(Op::Alu(Alu::Cmp, Size::Word, d(2), d(3))),
        insn(Op::Alu(Alu::And, Size::Byte, d(0), d(1))),
        insn(Op::Alu(Alu::Or, Size::Word, d(0), d(1))),
        insn(Op::Alu(Alu::Eor, Size::Long, d(0), d(1))),
        insn(Op::Addx(Size::Long, Ea::Predec(1), Ea::Predec(2))),
        insn(Op::Bit(BitOp::Btst, Count::Constant(7), d(3))),
        insn(Op::Bit(BitOp::Btst, Count::DataRegister(3), Ea::Ind(2))),
        insn(Op::FromStatus(Status::Ccr, d(4))),
        insn(Op::ToStatus(Status::Ccr, imm(0x1f))),
        insn(Op::Nop),
    ];
    program.extend(generated);
    program.push(insn(Op::FromStatus(Status::Ccr, d(5))));
    check("straight line", &program);
}

#[test]
fn forward_branches() {
    check(
        "forward branches",
        &[
            insn(Op::Alu(Alu::Cmp, Size::Long, d(0), d(1))),
            bcc(Cond::Ne, "check_counter"),
            moveq(0, d(2)),
            bra("join"),
            label("check_counter"),
            dbcc(Cond::Eq, 3, "join"),
            moveq(-1, d(2)),
            label("join"),
            move_(Size::Byte, d(2), Ea::Postinc(0)),
            insn(Op::FromStatus(Status::Ccr, d(5))),
        ],
    );
}

#[test]
fn runtime_and_control_boundaries() {
    check(
        "runtime and control boundaries",
        &[
            insn(Op::Alu(Alu::Cmp, Size::Byte, d(0), d(1))),
            insn(Op::Trapcc(Cond::Eq, None)),
            insn(Op::Trapv),
            insn(Op::FromStatus(Status::Sr, d(0))),
            insn(Op::MoveUsp(ControlMove::FromControl, 0)),
            insn(Op::MoveUsp(ControlMove::ToControl, 1)),
            insn(Op::Reset),
            insn(Op::ToStatus(Status::Sr, imm(0x2000))),
            insn(Op::Stop(0x2700)),
            insn(Op::Jsr(Ea::Ind(0))),
            insn(Op::Rts),
            insn(Op::Trap(2)),
        ],
    );
}

#[test]
fn drop_a_live_producer() {
    let program = [
        moveq(0, d(0)),
        bcc(Cond::Eq, "join"),
        moveq(1, d(1)),
        label("join"),
        insn(Op::Nop),
    ];
    check("mutation control", &program);
    let liveness = |entries: &[Entry]| {
        let mut live = refinement::local_liveness(entries);
        live.insert(BASE, Ccr::NONE);
        live
    };
    match refinement::run_with(&liveness, SEED, SAMPLES, BASE, &program) {
        Outcome::Mismatch(message) => println!("dropped live MOVEQ flags: {message}"),
        Outcome::Passed(count) => panic!("broken specialisation survived {count} comparisons"),
    }
}
