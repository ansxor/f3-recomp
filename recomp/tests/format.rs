//! Motorola-syntax text and static references of decoded instructions.

mod support;

use f3recomp::base::image::Image;
use f3recomp::m68k::decode::{self, Decoded};
use f3recomp::m68k::format::{self, Reference, Role};
use f3recomp::m68k::insn::*;
use support::insn_gen;

fn at(pc: u32, op: Op) -> Insn {
    Insn { pc, length: 2, op }
}

fn check_text(expected: &str, op: Op) {
    assert_eq!(format::to_string(&at(0x1000, op)), expected);
}

fn d(n: u8) -> Ea {
    Ea::Register(Reg::D(n))
}

fn a(n: u8) -> Ea {
    Ea::Register(Reg::A(n))
}

fn index(reg: Reg, long: bool, scale: u8) -> Option<Index> {
    Some(Index { reg, long, scale })
}

fn word_index(reg: Reg) -> Option<Index> {
    index(reg, false, 1)
}

fn indexed(base: Base, disp: i64, index: Option<Index>, indirect: Indirect) -> Ea {
    Ea::Indexed {
        base,
        disp,
        index,
        indirect,
    }
}

fn disp(reg: u8, disp: i64) -> Ea {
    Ea::Disp { reg, disp }
}

#[test]
fn moves() {
    check_text(
        "move.l d0,(a0)+",
        Op::Move(Size::Long, d(0), Ea::Postinc(0)),
    );
    check_text(
        "move.w -$60ac(a5),d1",
        Op::Move(Size::Word, disp(5, -0x60ac), d(1)),
    );
    check_text(
        "move.b #$ff,0(a0)",
        Op::Move(Size::Byte, Ea::Immediate(0xff), disp(0, 0)),
    );
    check_text("move.l -(a7),d3", Op::Move(Size::Long, Ea::Predec(7), d(3)));
    check_text(
        "movea.l $4a0000,a0",
        Op::Movea(Size::Long, Ea::Absolute(0x4a0000), 0),
    );
    check_text(
        "move.w #5,$ffff8000",
        Op::Move(Size::Word, Ea::Immediate(5), Ea::Absolute(0xffff8000)),
    );
    check_text("moveq #-1,d3", Op::Moveq(-1, 3));
    check_text("moveq #$7f,d0", Op::Moveq(127, 0));
    check_text("lea $00a1b2(pc),a0", Op::Lea(Ea::PcRel(0xa1b2), 0));
    check_text("pea (a3)", Op::Pea(Ea::Ind(3)));
    check_text("exg d0,a1", Op::Exg(Reg::D(0), Reg::A(1)));
    check_text("move sr,d0", Op::FromStatus(Status::Sr, d(0)));
    check_text("move d0,ccr", Op::ToStatus(Status::Ccr, d(0)));
    check_text("move a2,usp", Op::MoveUsp(ControlMove::ToControl, 2));
    check_text(
        "movec cacr,d0",
        Op::Movec(ControlMove::FromControl, Reg::D(0), Control::Cacr),
    );
    check_text(
        "moves.w (a0),d1",
        Op::Moves(Direction::FromMemory, Size::Word, Reg::D(1), Ea::Ind(0)),
    );
}

#[test]
fn arithmetic() {
    check_text("adda.w d0,a1", Op::Adda(Size::Word, d(0), 1));
    check_text("addq.w #4,a7", Op::Adda(Size::Word, Ea::Immediate(4), 7));
    check_text(
        "suba.l #$100,a0",
        Op::Suba(Size::Long, Ea::Immediate(0x100), 0),
    );
    check_text(
        "addi.l #$64,d2",
        Op::Alu(Alu::Add, Size::Long, Ea::Immediate(100), d(2)),
    );
    check_text(
        "addq.b #1,(a0)",
        Op::Alu(Alu::Add, Size::Byte, Ea::Immediate(1), Ea::Ind(0)),
    );
    check_text(
        "subi.w #$20,d1",
        Op::Alu(Alu::Sub, Size::Word, Ea::Immediate(0x20), d(1)),
    );
    check_text(
        "cmpi.b #0,(a0)",
        Op::Alu(Alu::Cmp, Size::Byte, Ea::Immediate(0), Ea::Ind(0)),
    );
    check_text(
        "cmpm.b (a0)+,(a1)+",
        Op::Alu(Alu::Cmp, Size::Byte, Ea::Postinc(0), Ea::Postinc(1)),
    );
    check_text(
        "eor.l d1,(a0)",
        Op::Alu(Alu::Eor, Size::Long, d(1), Ea::Ind(0)),
    );
    check_text(
        "and.w (a0),d2",
        Op::Alu(Alu::And, Size::Word, Ea::Ind(0), d(2)),
    );
    check_text("cmpa.l a1,a0", Op::Cmpa(Size::Long, a(1), 0));
    check_text("addx.l d1,d2", Op::Addx(Size::Long, d(1), d(2)));
    check_text("neg.w d0", Op::Unary(Unary::Neg, Size::Word, d(0)));
    check_text("tas (a0)", Op::Unary(Unary::Tas, Size::Byte, Ea::Ind(0)));
    check_text("ext.w d0", Op::Ext(Extend::ByteToWord, 0));
    check_text("extb.l d0", Op::Ext(Extend::ByteToLong, 0));
    check_text("swap d3", Op::Swap(3));
    check_text(
        "lsl.w #2,d0",
        Op::Shift(Shift::Lsl, Size::Word, Count::Constant(2), d(0)),
    );
    check_text(
        "asr.l d1,d0",
        Op::Shift(Shift::Asr, Size::Long, Count::DataRegister(1), d(0)),
    );
    check_text(
        "roxl.w (a0)",
        Op::Shift(Shift::Roxl, Size::Word, Count::Constant(1), Ea::Ind(0)),
    );
    check_text(
        "btst #7,(a0)",
        Op::Bit(BitOp::Btst, Count::Constant(7), Ea::Ind(0)),
    );
    check_text(
        "bset d1,d0",
        Op::Bit(BitOp::Bset, Count::DataRegister(1), d(0)),
    );
    check_text(
        "mulu.w (a0),d1",
        Op::MulWord(Signedness::Unsigned, Ea::Ind(0), 1),
    );
    check_text(
        "muls.l d1,d2:d3",
        Op::MulLong {
            sign: Signedness::Signed,
            operand: d(1),
            low: 3,
            high: Some(2),
        },
    );
    check_text(
        "divu.l d1,d2",
        Op::DivLong {
            sign: Signedness::Unsigned,
            operand: d(1),
            dividend: Dividend::Single(2),
            quotient: 2,
            remainder: 2,
        },
    );
    check_text(
        "divsl.l d1,d3:d2",
        Op::DivLong {
            sign: Signedness::Signed,
            operand: d(1),
            dividend: Dividend::Single(2),
            quotient: 2,
            remainder: 3,
        },
    );
    check_text(
        "divs.l d1,d3:d2",
        Op::DivLong {
            sign: Signedness::Signed,
            operand: d(1),
            dividend: Dividend::Double { high: 3, low: 2 },
            quotient: 2,
            remainder: 3,
        },
    );
    check_text("chk.w d1,d0", Op::Chk(Size::Word, d(1), 0));
    check_text(
        "cmp2.b (a0),a1",
        Op::Bounds(Bounds::Compare, Size::Byte, Ea::Ind(0), Reg::A(1)),
    );
    check_text(
        "pack -(a0),-(a1),#$30",
        Op::Pack(Ea::Predec(0), Ea::Predec(1), 0x30),
    );
    check_text("abcd d0,d1", Op::Abcd(d(0), d(1)));
}

#[test]
fn bit_fields() {
    check_text(
        "bfextu d1{4:8},d2",
        Op::Bitfield {
            operation: BitfieldOp::Bfextu(2),
            offset: Count::Constant(4),
            width: Count::Constant(8),
            operand: d(1),
        },
    );
    check_text(
        "bfins d2,(a0){d3:5}",
        Op::Bitfield {
            operation: BitfieldOp::Bfins(2),
            offset: Count::DataRegister(3),
            width: Count::Constant(5),
            operand: Ea::Ind(0),
        },
    );
    check_text(
        "bfset (a1){0:32}",
        Op::Bitfield {
            operation: BitfieldOp::Bfset,
            offset: Count::Constant(0),
            width: Count::Constant(32),
            operand: Ea::Ind(1),
        },
    );
}

#[test]
fn control_flow() {
    check_text("bra $009b32", Op::Bra(0x9b32));
    check_text("bsr $001234", Op::Bsr(0x1234));
    check_text("bne $001000", Op::Bcc(Cond::Ne, 0x1000));
    check_text("dbra d0,$001000", Op::Dbcc(Cond::F, 0, 0x1000));
    check_text("dbne d1,$001000", Op::Dbcc(Cond::Ne, 1, 0x1000));
    check_text("seq (a0)", Op::Scc(Cond::Eq, Ea::Ind(0)));
    check_text("jmp (a0)", Op::Jmp(Ea::Ind(0)));
    check_text("jsr $004736", Op::Jsr(Ea::Absolute(0x4736)));
    check_text("rts", Op::Rts);
    check_text("rte", Op::Rte);
    check_text("rtd #-4", Op::Rtd(-4));
    check_text("trap #15", Op::Trap(15));
    check_text("trapne", Op::Trapcc(Cond::Ne, None));
    check_text(
        "trapeq.w #$1234",
        Op::Trapcc(Cond::Eq, Some((Size::Word, 0x1234))),
    );
    check_text("link a6,#-8", Op::Link(6, -8));
    check_text("link.l a6,#-$10000", Op::Link(6, -0x10000));
    check_text("unlk a6", Op::Unlk(6));
    check_text("stop #$2700", Op::Stop(0x2700));
    check_text("ori #$700,sr", Op::LogicStatus(Alu::Or, Status::Sr, 0x700));
    check_text("andi #$f,ccr", Op::LogicStatus(Alu::And, Status::Ccr, 0xf));
    check_text("nop", Op::Nop);
    check_text("reset", Op::Reset);
    check_text("callm #2,(a0)", Op::Callm(2, Ea::Ind(0)));
    check_text("rtm d0", Op::Rtm(Reg::D(0)));
}

#[test]
fn register_lists() {
    check_text(
        "movem.l d0-d2/a6,-(a7)",
        Op::Movem(
            Direction::ToMemory,
            Size::Long,
            vec![Reg::D(0), Reg::D(1), Reg::D(2), Reg::A(6)],
            Ea::Predec(7),
        ),
    );
    check_text(
        "movem.l (a7)+,d0/d2-d3/a0-a1",
        Op::Movem(
            Direction::FromMemory,
            Size::Long,
            vec![Reg::A(1), Reg::D(3), Reg::D(2), Reg::D(0), Reg::A(0)],
            Ea::Postinc(7),
        ),
    );
    check_text(
        "movem.w d7/a0,$10(a1)",
        Op::Movem(
            Direction::ToMemory,
            Size::Word,
            vec![Reg::A(0), Reg::D(7)],
            disp(1, 0x10),
        ),
    );
    check_text(
        "movem.l d0-d7/a0-a6,-(a7)",
        Op::Movem(
            Direction::ToMemory,
            Size::Long,
            (0..15)
                .map(|i| if i < 8 { Reg::D(i) } else { Reg::A(i - 8) })
                .collect(),
            Ea::Predec(7),
        ),
    );
}

#[test]
fn cas() {
    check_text(
        "cas.w d1,d2,(a0)",
        Op::Cas(
            Size::Word,
            CasRegisters {
                compare: 1,
                update: 2,
            },
            Ea::Ind(0),
        ),
    );
    check_text(
        "cas2.l d3:d5,d2:d4,(a1):(d7)",
        Op::Cas2(
            Size::Long,
            CasOperand {
                address: Reg::A(1),
                registers: CasRegisters {
                    compare: 3,
                    update: 2,
                },
            },
            CasOperand {
                address: Reg::D(7),
                registers: CasRegisters {
                    compare: 5,
                    update: 4,
                },
            },
        ),
    );
}

#[test]
fn effective_addresses() {
    let ea = |expected: &str, value: Ea| assert_eq!(format::ea_to_string(&value), expected);
    ea(
        "-$80(a0,a1.l*8)",
        indexed(
            Base::Areg(0),
            -128,
            index(Reg::A(1), true, 8),
            Indirect::Direct,
        ),
    );
    ea(
        "$10(a2,d3.w)",
        indexed(Base::Areg(2), 0x10, word_index(Reg::D(3)), Indirect::Direct),
    );
    ea(
        "-$2(pc,d0.w*2)",
        indexed(
            Base::PcAt(0x1002),
            -2,
            index(Reg::D(0), false, 2),
            Indirect::Direct,
        ),
    );
    ea(
        "($1234)",
        indexed(Base::Suppressed, 0x1234, None, Indirect::Direct),
    );
    ea(
        "([$10,a2,d3.w],$4)",
        indexed(Base::Areg(2), 0x10, word_index(Reg::D(3)), Indirect::Pre(4)),
    );
    ea(
        "([$10,a2],d3.w,$4)",
        indexed(
            Base::Areg(2),
            0x10,
            word_index(Reg::D(3)),
            Indirect::Post(4),
        ),
    );
    ea("([a2])", indexed(Base::Areg(2), 0, None, Indirect::Pre(0)));
    ea(
        "([pc],d1.l)",
        indexed(
            Base::PcAt(0),
            0,
            index(Reg::D(1), true, 1),
            Indirect::Post(0),
        ),
    );
    ea("#$12345678", Ea::Immediate(0x12345678));
    ea("#9", Ea::Immediate(9));
    ea("$ffff8000", Ea::Absolute(0xffff8000));
    ea("$00ffff", Ea::Absolute(0xffff));
    ea("$01234567", Ea::Absolute(0x1234567));
}

#[test]
fn pieces() {
    let op = Op::Move(Size::Long, d(0), Ea::Postinc(0));
    assert_eq!(format::mnemonic(&op), "move.l");
    assert_eq!(format::operands(&op), "d0,(a0)+");
    assert_eq!(format::operands(&Op::Rts), "", "no operands");
    assert_eq!(
        format::to_string(&at(0, Op::Rts)),
        "rts",
        "no trailing space"
    );
}

#[test]
fn decoded_cas2() {
    // Words 0efc 0000 0504 decode as CAS2.L with reserved bits ignored.
    let image = Image::new(0x1000, vec![0x0e, 0xfc, 0x00, 0x00, 0x05, 0x04]);
    match decode::at(&image, 0x1000) {
        Decoded::Insn(insn) => assert_eq!(format::to_string(&insn), "cas2.l d0:d4,d0:d4,(d0):(d0)"),
        Decoded::Illegal(_) => panic!("expected CAS2"),
    }
}

fn refs(a5: Option<i64>, op: Op) -> Vec<Reference> {
    format::references(a5, &at(0x2000, op))
}

fn reference(
    role: Role,
    target: Option<u32>,
    a5_disp: Option<i64>,
    size: u32,
    indexed: bool,
) -> Reference {
    Reference {
        role,
        target,
        a5_disp,
        size,
        indexed,
    }
}

fn target(role: Role, target: u32, size: u32) -> Reference {
    reference(role, Some(target), None, size, false)
}

#[test]
fn static_addresses() {
    let a5 = Some(0x410000);
    assert_eq!(
        refs(
            a5,
            Op::Move(Size::Long, Ea::Absolute(0x4a0000), disp(5, -16))
        ),
        vec![
            target(Role::Read, 0x4a0000, 4),
            reference(Role::Write, Some(0x40fff0), Some(-16), 4, false),
        ],
        "read and write"
    );
    assert_eq!(
        refs(None, Op::Move(Size::Word, disp(5, -0x60ac), d(1))),
        vec![reference(Role::Read, None, Some(-0x60ac), 2, false)],
        "a5 unknown keeps the displacement"
    );
    assert_eq!(
        refs(None, Op::Move(Size::Word, disp(3, 4), d(1))),
        vec![],
        "other address registers are dynamic"
    );
    assert_eq!(
        refs(None, Op::Move(Size::Word, Ea::Immediate(4), d(1))),
        vec![],
        "registers and immediates"
    );
    assert_eq!(
        refs(
            None,
            Op::Alu(Alu::Cmp, Size::Word, Ea::Absolute(0x400010), d(0))
        ),
        vec![target(Role::Read, 0x400010, 2)],
        "compare reads"
    );
    assert_eq!(
        refs(
            None,
            Op::Alu(Alu::Add, Size::Byte, d(0), Ea::Absolute(0x400010))
        ),
        vec![target(Role::Rmw, 0x400010, 1)],
        "memory arithmetic is rmw"
    );
    assert_eq!(
        refs(
            None,
            Op::Unary(Unary::Tst, Size::Long, Ea::Absolute(0x400010))
        ),
        vec![target(Role::Read, 0x400010, 4)],
        "tst reads"
    );
    assert_eq!(
        refs(
            None,
            Op::Unary(Unary::Clr, Size::Word, Ea::Absolute(0x400010))
        ),
        vec![target(Role::Write, 0x400010, 2)],
        "clr"
    );
    assert_eq!(
        refs(
            None,
            Op::Bit(BitOp::Btst, Count::Constant(1), Ea::Absolute(0x400010))
        ),
        vec![target(Role::Read, 0x400010, 1)],
        "bit test"
    );
    assert_eq!(
        refs(
            None,
            Op::Bit(BitOp::Bset, Count::Constant(1), Ea::Absolute(0x400010))
        ),
        vec![target(Role::Rmw, 0x400010, 1)],
        "bit set"
    );
    assert_eq!(
        refs(None, Op::Bsr(0x1234)),
        vec![target(Role::Call, 0x1234, 0)],
        "calls"
    );
    assert_eq!(
        refs(None, Op::Bcc(Cond::Ne, 0x1234)),
        vec![target(Role::Branch, 0x1234, 0)],
        "branch"
    );
    assert_eq!(
        refs(None, Op::Jsr(Ea::Absolute(0x4736))),
        vec![target(Role::Call, 0x4736, 0)],
        "jsr absolute"
    );
    assert_eq!(
        refs(None, Op::Jmp(Ea::PcRel(0x3000))),
        vec![target(Role::Branch, 0x3000, 0)],
        "jmp pc-relative"
    );
    assert_eq!(
        refs(None, Op::Jmp(Ea::Ind(0))),
        vec![],
        "computed transfers have no static target"
    );
    assert_eq!(
        refs(None, Op::Lea(Ea::Absolute(0x400000), 0)),
        vec![target(Role::Lea, 0x400000, 0)],
        "lea"
    );
    assert_eq!(
        refs(Some(0x400000), Op::Lea(disp(5, 0x10), 0)),
        vec![reference(Role::Lea, Some(0x400010), Some(0x10), 0, false)],
        "lea from a5"
    );
    assert_eq!(
        refs(None, Op::Lea(Ea::PcRel(0x2800), 1)),
        vec![target(Role::Lea, 0x2800, 0)],
        "pc-relative lea"
    );
    assert_eq!(
        refs(
            None,
            Op::Movem(
                Direction::ToMemory,
                Size::Long,
                vec![Reg::D(0), Reg::D(1), Reg::D(2)],
                Ea::Absolute(0x400000)
            )
        ),
        vec![target(Role::Write, 0x400000, 12)],
        "movem width"
    );
    assert_eq!(
        refs(
            None,
            Op::Jmp(indexed(
                Base::PcAt(0x2002),
                0xfe,
                word_index(Reg::D(0)),
                Indirect::Direct
            ))
        ),
        vec![reference(Role::Branch, Some(0x2100), None, 0, true)],
        "indexed table"
    );
    assert_eq!(
        refs(
            None,
            Op::Move(
                Size::Word,
                indexed(
                    Base::Suppressed,
                    0x400000,
                    word_index(Reg::D(0)),
                    Indirect::Direct
                ),
                d(1)
            )
        ),
        vec![reference(Role::Read, Some(0x400000), None, 2, true)],
        "zero-based indexed"
    );
    assert_eq!(
        refs(
            None,
            Op::Move(
                Size::Word,
                indexed(Base::Suppressed, 0x400000, None, Indirect::Pre(0)),
                d(1)
            )
        ),
        vec![],
        "memory indirect is dynamic"
    );
    assert_eq!(
        refs(Some(0), Op::Move(Size::Byte, disp(5, -16), d(0))),
        vec![reference(Role::Read, Some(0xfffffff0), Some(-16), 1, false)],
        "mirrored a5 target folds to 32 bits"
    );
}

#[test]
fn every_generated_instruction_formats() {
    let mut rng = insn_gen::Rng::new(0x3f3);
    for _ in 0..20_000 {
        let insn = insn_gen::generate(&mut rng);
        let text = format::to_string(&insn);
        let mnemonic = format::mnemonic(&insn.op);
        let _ = format::references(Some(0x400000), &insn);
        assert!(!mnemonic.is_empty(), "{insn:?}");
        assert!(text.starts_with(&mnemonic), "{text:?} for {insn:?}");
        assert_eq!(text, text.trim(), "{insn:?}");
        assert!(!text.contains('\n'), "{insn:?}");
    }
}

#[test]
fn every_decodable_opcode_formats() {
    let workers = std::thread::available_parallelism().map_or(1, |n| n.get());
    let chunk = 65536usize.div_ceil(workers);
    std::thread::scope(|scope| {
        for start in (0..65536).step_by(chunk) {
            scope.spawn(move || {
                let mut prefix = [0u8; 24];
                for ext in [0x0000u16, 0x0130, 0x01e3, 0x8e45, 0xffff] {
                    for opcode in start..(start + chunk).min(65536) {
                        prefix[..2].copy_from_slice(&(opcode as u16).to_be_bytes());
                        for index in 1..=11 {
                            prefix[index * 2..index * 2 + 2].copy_from_slice(&ext.to_be_bytes());
                        }
                        let image = Image::new(0x1000, prefix.to_vec());
                        if let Decoded::Insn(insn) = decode::at(&image, 0x1000) {
                            let text = format::to_string(&insn);
                            assert!(
                                !text.is_empty() && text == text.trim(),
                                "{opcode:04x} {ext:04x}: bad text {text:?}"
                            );
                        }
                    }
                }
            });
        }
    });
}
