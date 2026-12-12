use crate::support::asm::*;
use crate::support::insn_gen::Rng;
use crate::support::refinement::{self, Outcome};
use f3recomp::m68k::insn::*;

const SEED: u32 = 0x68020;
const SAMPLES: usize = 120;

fn compare(name: &str, program: &[Statement]) {
    match refinement::run(SEED, SAMPLES, 0x1000, program) {
        Outcome::Passed(count) => {
            println!("{name}: {count} eager/lazy comparisons passed (seed {SEED:#x})");
        }
        Outcome::Mismatch(message) => panic!("{name}: {message}"),
    }
}

fn indexed(base: Base, indirect: Indirect) -> Ea {
    Ea::Indexed {
        base,
        disp: 16,
        index: Some(Index {
            reg: Reg::D(1),
            long: false,
            scale: 2,
        }),
        indirect,
    }
}

fn aliases() -> Vec<Statement> {
    vec![
        move_(Size::Byte, Ea::Postinc(7), Ea::Predec(7)),
        move_(Size::Long, Ea::Predec(0), Ea::Predec(0)),
        move_(Size::Long, Ea::Postinc(0), Ea::Postinc(0)),
        move_(
            Size::Long,
            indexed(Base::Areg(0), Indirect::Pre(4)),
            indexed(Base::Areg(7), Indirect::Post(-4)),
        ),
        insn(Op::Movea(Size::Word, Ea::Postinc(2), 2)),
        insn(Op::Movea(Size::Word, imm(0x8000), 2)),
        move_(Size::Word, a(2), Ea::Absolute(0x5000)),
        move_(Size::Long, Ea::PcRel(0x1020), d(0)),
        insn(Op::Movea(
            Size::Long,
            indexed(Base::Suppressed, Indirect::Direct),
            5,
        )),
        insn(Op::Lea(indexed(Base::Areg(0), Indirect::Post(8)), 0)),
        insn(Op::Pea(indexed(Base::Areg(7), Indirect::Pre(4)))),
        insn(Op::Movem(
            Direction::ToMemory,
            Size::Long,
            vec![Reg::A(0), Reg::D(0), Reg::A(7)],
            Ea::Predec(0),
        )),
        insn(Op::Movem(
            Direction::FromMemory,
            Size::Word,
            vec![Reg::A(0), Reg::D(0), Reg::A(7)],
            Ea::Postinc(0),
        )),
        insn(Op::Movem(
            Direction::FromMemory,
            Size::Long,
            vec![],
            indexed(Base::Areg(0), Indirect::Post(4)),
        )),
        insn(Op::Movep(Size::Word, Ea::Disp { reg: 0, disp: -1 }, d(0))),
        insn(Op::Movep(Size::Long, d(0), Ea::Disp { reg: 0, disp: -1 })),
        insn(Op::Exg(Reg::D(0), Reg::A(7))),
        insn(Op::Link(7, -12)),
        insn(Op::Unlk(7)),
        insn(Op::Link(6, -0x10000)),
        insn(Op::Unlk(6)),
    ]
}

fn displacement(random: &mut Rng) -> i64 {
    random.below(64) - 32
}

fn address(random: &mut Rng) -> Ea {
    let r = random.reg();
    match random.below(6) {
        0 => Ea::Ind(r),
        1 => Ea::Disp {
            reg: r,
            disp: displacement(random),
        },
        2 => indexed(Base::Areg(r), Indirect::Direct),
        3 => indexed(Base::Areg(r), Indirect::Pre(4)),
        4 => indexed(Base::Areg(r), Indirect::Post(4)),
        _ => Ea::Absolute(0x5000),
    }
}

fn data(random: &mut Rng) -> Ea {
    match random.below(4) {
        0 => d(random.reg()),
        1 => Ea::Postinc(random.reg()),
        2 => Ea::Predec(random.reg()),
        _ => address(random),
    }
}

fn word_or_long(random: &mut Rng) -> Size {
    random.pick(&[Size::Word, Size::Long])
}

fn instruction(random: &mut Rng) -> Statement {
    match random.below(10) {
        0 => {
            let size = random.size_any();
            let src = data(random);
            move_(size, src, data(random))
        }
        1 => {
            let size = word_or_long(random);
            let src = data(random);
            insn(Op::Movea(size, src, random.reg()))
        }
        2 => moveq(random.below(256) - 128, d(random.reg())),
        3 => {
            let ea = address(random);
            insn(Op::Lea(ea, random.reg()))
        }
        4 => insn(Op::Pea(address(random))),
        5 => {
            let ea = address(random);
            let (direction, ea) = match random.below(4) {
                0 => (Direction::ToMemory, Ea::Predec(random.reg())),
                1 => (Direction::FromMemory, Ea::Postinc(random.reg())),
                2 => (Direction::ToMemory, ea),
                _ => (Direction::FromMemory, ea),
            };
            let size = word_or_long(random);
            let registers = vec![Reg::D(random.reg()), Reg::A(random.reg())];
            insn(Op::Movem(direction, size, registers, ea))
        }
        6 => {
            let mem = Ea::Disp {
                reg: random.reg(),
                disp: displacement(random),
            };
            let data = d(random.reg());
            let size = word_or_long(random);
            if random.yes() {
                insn(Op::Movep(size, mem, data))
            } else {
                insn(Op::Movep(size, data, mem))
            }
        }
        7 => {
            let (left, right) = match random.below(3) {
                0 => (Reg::D(random.reg()), Reg::D(random.reg())),
                1 => (Reg::A(random.reg()), Reg::A(random.reg())),
                _ => (Reg::D(random.reg()), Reg::A(random.reg())),
            };
            insn(Op::Exg(left, right))
        }
        8 => insn(Op::Link(random.reg(), displacement(random))),
        _ => insn(Op::Unlk(random.reg())),
    }
}

fn random_program(random: &mut Rng) -> Vec<Statement> {
    (0..48).map(|_| instruction(random)).collect()
}

#[test]
fn aliasing_and_effective_addresses() {
    compare("aliasing and effective addresses", &aliases());
}

fn programs() -> (Vec<Statement>, Vec<Statement>) {
    let mut random = Rng::new(u64::from(SEED));
    let straight_line = random_program(&mut random);
    let before = random_program(&mut random);
    let fallthrough = random_program(&mut random);
    let after = random_program(&mut random);
    let mut forward_branches = before;
    forward_branches.push(bcc(Cond::Eq, "join"));
    forward_branches.extend(fallthrough);
    forward_branches.push(label("join"));
    forward_branches.extend(after);
    (straight_line, forward_branches)
}

#[test]
fn random_straight_line() {
    compare("random straight line", &programs().0);
}

#[test]
fn random_forward_branches() {
    compare("random forward branches", &programs().1);
}
