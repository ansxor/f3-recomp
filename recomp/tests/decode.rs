//! 68EC020 decoder: encodings, exceptions, legality against the opcode table, and typed flow.

mod support;

use f3recomp::base::image::Image;
use f3recomp::m68k::decode::{self, Decoded, Illegal, MameDefault, Reason};
use f3recomp::m68k::flow::Flow;
use f3recomp::m68k::insn::*;
use support::asm;

const BASE: u32 = 0x1000;

fn image(words: &[u16]) -> Image {
    let bytes: Vec<u8> = words.iter().flat_map(|word| word.to_be_bytes()).collect();
    Image::new(BASE, bytes)
}

fn decode(words: &[u16]) -> Decoded {
    decode::at(&image(words), BASE)
}

fn words_text(words: &[u16]) -> String {
    words
        .iter()
        .map(|word| format!("{word:04x}"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn expect(words: &[u16], op: Op) {
    expect_length(words, words.len() as u32 * 2, op);
}

fn expect_length(words: &[u16], length: u32, op: Op) {
    let want = Decoded::Insn(Insn {
        pc: BASE,
        length,
        op,
    });
    let got = decode(words);
    assert_eq!(got, want, "unexpected decoding of [{}]", words_text(words));
}

fn expect_asm(length: u32, op: Op) {
    let image = asm::assemble(BASE, &[asm::insn(op.clone())]);
    let want = Decoded::Insn(Insn {
        pc: BASE,
        length,
        op: op.clone(),
    });
    assert_eq!(
        decode::at(&image, BASE),
        want,
        "unexpected decoding of assembled {}",
        op_name(&op)
    );
}

fn illegal(words: &[u16], vector: u32, reason: Reason, length: u32) {
    let want = Decoded::Illegal(Illegal {
        vector,
        reason,
        length,
    });
    assert_eq!(
        decode(words),
        want,
        "unexpected exception for [{}]",
        words_text(words)
    );
}

fn legality() -> Vec<bool> {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/68020_opcodes.csv");
    let text = std::fs::read_to_string(path).expect("opcode table");
    let mut table = vec![false; 65536];
    for line in text.lines() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut fields = line.split(',');
        let mut next = || fields.next().expect("csv field");
        let mask = usize::from_str_radix(next().trim(), 16).expect("mask");
        let value = usize::from_str_radix(next().trim(), 16).expect("value");
        let legal: u32 = next().trim().parse().expect("legal flag");
        let free = 0xffff ^ mask;
        let mut bits = free;
        loop {
            table[value | bits] = legal == 1;
            if bits == 0 {
                break;
            }
            bits = (bits - 1) & free;
        }
    }
    table
}

fn view(bytes: &[u8]) -> Image {
    Image::new(BASE, bytes.to_vec())
}

fn check_opcode(opcode: usize, legal: &[bool]) {
    let mut prefix = [0u8; 24];
    let mut suffix = [0u8; 24];
    prefix[..2].copy_from_slice(&(opcode as u16).to_be_bytes());
    for pattern in 0..=513u32 {
        let ext: u16 = match pattern {
            512 => 0,
            513 => 0xffff,
            _ => (0x100 | (pattern & 0xff) | ((pattern & 0x100) << 1)) as u16,
        };
        for index in 1..=11 {
            prefix[index * 2..index * 2 + 2].copy_from_slice(&ext.to_be_bytes());
        }
        let decoded = decode::at(&view(&prefix), BASE);
        let (length, actual) = match &decoded {
            Decoded::Insn(insn) => (insn.length, None),
            Decoded::Illegal(illegal) => (illegal.length, Some(illegal.vector)),
        };
        let expected = if opcode >> 12 == 10 {
            Some(10)
        } else if opcode >> 12 == 15 {
            Some(11)
        } else if opcode == 0x4e70 {
            None
        } else if opcode == 0x4afc
            || opcode & 0xfff8 == 0x4848
            || ((opcode == 0x4e7a || opcode == 0x4e7b)
                && ![0, 1, 2, 0x800, 0x801, 0x802, 0x803, 0x804].contains(&(ext & 0xfff)))
        {
            Some(4)
        } else if legal[opcode] {
            None
        } else {
            Some(4)
        };
        assert_eq!(actual, expected, "{opcode:04x} {ext:04x}: vector");
        assert!(
            (2..=22).contains(&length) && length % 2 == 0,
            "{opcode:04x} {ext:04x}: length {length}"
        );
        let length = length as usize;
        suffix[..length].copy_from_slice(&prefix[..length]);
        for index in length..24 {
            suffix[index] = prefix[index] ^ 0xff;
        }
        assert_eq!(
            decode::at(&view(&suffix), BASE),
            decoded,
            "{opcode:04x} {ext:04x}: suffix changed the instruction"
        );
        assert_eq!(
            decode::at(&view(&prefix[..length]), BASE),
            decoded,
            "{opcode:04x} {ext:04x}: instruction depends on bytes outside its length"
        );
    }
}

#[test]
fn exhaustive_primary_words_extension_patterns_legality_and_locality() {
    let legal = legality();
    let workers = std::thread::available_parallelism().map_or(1, |n| n.get());
    let chunk = 65536usize.div_ceil(workers);
    std::thread::scope(|scope| {
        for start in (0..65536).step_by(chunk) {
            let legal = &legal;
            scope.spawn(move || {
                for opcode in start..(start + chunk).min(65536) {
                    check_opcode(opcode, legal);
                }
            });
        }
    });
}

fn index() -> Option<Index> {
    Some(Index {
        reg: Reg::D(0),
        long: false,
        scale: 1,
    })
}

fn indexed(base: Base, disp: i64, index: Option<Index>, indirect: Indirect) -> Ea {
    Ea::Indexed {
        base,
        disp,
        index,
        indirect,
    }
}

#[test]
fn brief_index() {
    expect_asm(
        4,
        Op::Jmp(indexed(
            Base::Areg(0),
            -128,
            Some(Index {
                reg: Reg::A(1),
                long: true,
                scale: 8,
            }),
            Indirect::Direct,
        )),
    );
}

#[test]
fn full_index_suppression_signed_displacements_and_maximum_length() {
    // Suppression erases the encoded PC base, so keep the original word.
    expect(
        &[0x4efb, 0x01e3, 0xfffe, 0x7654, 0x3210],
        Op::Jmp(indexed(
            Base::Suppressed,
            -2,
            None,
            Indirect::Pre(0x7654_3210),
        )),
    );
    // Force a long, sign-extended base displacement and a word outer displacement.
    expect(
        &[0x4efb, 0x0136, 0xffff, 0xfffc, 0xfffe],
        Op::Jmp(indexed(
            Base::PcAt(BASE + 2),
            -4,
            index(),
            Indirect::Post(-2),
        )),
    );
    let op = Op::Move(
        Size::Long,
        indexed(Base::Areg(0), 0, index(), Indirect::Pre(0)),
        indexed(Base::Areg(1), 0, index(), Indirect::Post(0)),
    );
    let instruction = Insn {
        pc: BASE,
        length: 22,
        op,
    };
    let bytes = asm::encode(&instruction).expect("encoding");
    assert_eq!(
        decode::at(&Image::new(BASE, bytes), BASE),
        Decoded::Insn(instruction),
        "both indexed operands use long displacements"
    );
}

#[test]
fn mame_default_reserved_base_encodes_null() {
    expect(
        &[0x4ef0, 0x0100],
        Op::Jmp(indexed(Base::Areg(0), 0, index(), Indirect::Direct)),
    );
}

#[test]
fn mame_default_ignores_full_extension_bit_3() {
    assert_eq!(
        decode(&[0x4ef0, 0x0118]),
        decode(&[0x4ef0, 0x0110]),
        "bit 3 leaves the encoding unchanged"
    );
}

#[test]
fn mame_default_reserved_postindex_with_null_outer_displacement() {
    expect(
        &[0x4ef0, 0x0104],
        Op::Jmp(indexed(Base::Areg(0), 0, index(), Indirect::Post(0))),
    );
}

#[test]
fn mame_default_reserved_indirect_selectors_with_index_suppressed() {
    let cases: [(u16, &[u16], i64); 4] = [
        (4, &[], 0),
        (5, &[], 0),
        (6, &[0xfffe], -2),
        (7, &[0, 8], 8),
    ];
    for (selector, tail, outer) in cases {
        let mut words = vec![0x4ef0, 0x0140 | selector];
        words.extend_from_slice(tail);
        expect(
            &words,
            Op::Jmp(indexed(Base::Areg(0), 0, None, Indirect::Pre(outer))),
        );
    }
}

#[test]
fn ea_bases_and_ordering_after_extension_prefixes() {
    let pc_rel = || Ea::PcRel(BASE + 2);
    expect_asm(
        6,
        Op::Bitfield {
            operation: BitfieldOp::Bftst,
            offset: Count::Constant(0),
            width: Count::Constant(32),
            operand: pc_rel(),
        },
    );
    expect_asm(
        6,
        Op::Bounds(Bounds::Check, Size::Byte, pc_rel(), Reg::D(1)),
    );
    expect_asm(
        6,
        Op::Movem(
            Direction::FromMemory,
            Size::Word,
            vec![Reg::D(0), Reg::A(0)],
            pc_rel(),
        ),
    );
    expect_asm(
        6,
        Op::MulLong {
            sign: Signedness::Signed,
            operand: pc_rel(),
            low: 1,
            high: None,
        },
    );
    expect(
        &[0x083a, 0x1234, 0xfffe],
        Op::Bit(BitOp::Btst, Count::Constant(0x34), pc_rel()),
    );
    expect_asm(
        8,
        Op::Alu(Alu::Cmp, Size::Long, Ea::Immediate(0x1234_5678), pc_rel()),
    );
    expect_asm(8, Op::Move(Size::Long, pc_rel(), Ea::Absolute(0x1234_5678)));
    expect_asm(
        8,
        Op::Move(
            Size::Long,
            Ea::Absolute(0x1234_5678),
            Ea::Disp { reg: 0, disp: -2 },
        ),
    );
    expect_asm(
        6,
        Op::Cas(
            Size::Byte,
            CasRegisters {
                compare: 1,
                update: 2,
            },
            indexed(Base::Areg(0), 8, index(), Indirect::Direct),
        ),
    );
    expect_asm(
        6,
        Op::Moves(
            Direction::ToMemory,
            Size::Word,
            Reg::A(2),
            indexed(Base::Areg(0), 8, index(), Indirect::Direct),
        ),
    );
    illegal(&[0x0afa, 0, 0], 4, Reason::Unassigned, 2);
    illegal(&[0x0e7a, 0, 0], 4, Reason::Unassigned, 2);
    illegal(&[0x35c0, 0], 4, Reason::Unassigned, 2);
}

#[test]
fn memory_unpk_pack_sbcd_and_abcd() {
    expect_asm(2, Op::Sbcd(Ea::Predec(7), Ea::Predec(1)));
    expect_asm(4, Op::Pack(Ea::Predec(7), Ea::Predec(1), -2));
    expect_asm(4, Op::Unpk(Ea::Predec(7), Ea::Predec(1), -2));
    expect_asm(2, Op::Abcd(Ea::Predec(7), Ea::Predec(1)));
}

#[test]
fn divul_divsl_and_the_double_dividend() {
    for (sign, dividend) in [
        (Signedness::Unsigned, Dividend::Single(1)),
        (Signedness::Signed, Dividend::Single(1)),
        (Signedness::Signed, Dividend::Double { high: 3, low: 1 }),
    ] {
        expect_asm(
            6,
            Op::DivLong {
                sign,
                operand: Ea::PcRel(BASE + 2),
                dividend,
                quotient: 1,
                remainder: 3,
            },
        );
    }
}

#[test]
fn cas2_register_pairs() {
    let first = CasOperand {
        address: Reg::A(1),
        registers: CasRegisters {
            compare: 3,
            update: 2,
        },
    };
    let second = CasOperand {
        address: Reg::D(7),
        registers: CasRegisters {
            compare: 5,
            update: 4,
        },
    };
    expect_asm(6, Op::Cas2(Size::Word, first, second));
    expect_asm(6, Op::Cas2(Size::Long, first, second));
}

/// Bytes 0e fc 00 00 05 04 appear in ROM code areas. The second extension word has
/// reserved bits set, which are ignored.
#[test]
fn cas2_long_with_reserved_extension_bits() {
    expect(
        &[0x0efc, 0x0000, 0x0504],
        Op::Cas2(
            Size::Long,
            CasOperand {
                address: Reg::D(0),
                registers: CasRegisters {
                    compare: 0,
                    update: 0,
                },
            },
            CasOperand {
                address: Reg::D(0),
                registers: CasRegisters {
                    compare: 4,
                    update: 4,
                },
            },
        ),
    );
}

#[test]
fn trapcc_operand_words() {
    expect_asm(4, Op::Trapcc(Cond::Ne, Some((Size::Word, 0x1234))));
    expect_asm(6, Op::Trapcc(Cond::Ne, Some((Size::Long, 0x1234_abcd))));
    expect_asm(2, Op::Trapcc(Cond::Ne, None));
}

#[test]
fn bcc_and_bsr_short_word_and_long() {
    expect(&[0x66fe], Op::Bcc(Cond::Ne, BASE));
    expect(&[0x6600, 0xfffe], Op::Bcc(Cond::Ne, BASE));
    expect(&[0x66ff, 0xffff, 0xfffe], Op::Bcc(Cond::Ne, BASE));
    expect(&[0x61fe], Op::Bsr(BASE));
    expect(&[0x6100, 0xfffe], Op::Bsr(BASE));
    expect(&[0x61ff, 0xffff, 0xfffe], Op::Bsr(BASE));
}

#[test]
fn a_line() {
    illegal(&[0xa123], 10, Reason::ALine, 2);
}

#[test]
fn mame_default_f_line_including_coprocessor_placeholders() {
    for word in [0xf000, 0xf050, 0xf048, 0xf07a, 0xf280, 0xffff] {
        illegal(&[word], 11, Reason::MameDefault(MameDefault::FLine), 2);
    }
}

#[test]
fn mame_default_bkpt() {
    illegal(
        &[0x484d],
        4,
        Reason::MameDefault(MameDefault::Breakpoint),
        2,
    );
}

#[test]
fn mame_default_movec_codes_and_privilege_order() {
    for (code, control) in [
        (0u16, Control::Sfc),
        (1, Control::Dfc),
        (2, Control::Cacr),
        (0x800, Control::Usp),
        (0x801, Control::Vbr),
        (0x802, Control::Caar),
        (0x803, Control::Msp),
        (0x804, Control::Isp),
    ] {
        expect(
            &[0x4e7a, 0xf000 | code],
            Op::Movec(ControlMove::FromControl, Reg::A(7), control),
        );
        expect(
            &[0x4e7b, 0x3000 | code],
            Op::Movec(ControlMove::ToControl, Reg::D(3), control),
        );
    }
    illegal(
        &[0x4e7b, 0xa003],
        4,
        Reason::MameDefault(MameDefault::MovecControl(3)),
        4,
    );
    assert_eq!(
        decode::exception_vector(false, &decode(&[0x4e7b, 0xa003])),
        Some(8),
        "privilege precedes control-code validation"
    );
}

#[test]
fn illegal_unassigned_and_legal_reset() {
    illegal(&[0x4afc], 4, Reason::IllegalOpcode, 2);
    illegal(&[0x7100], 4, Reason::Unassigned, 2);
    expect_asm(2, Op::Reset);
}

#[test]
fn register_btst_with_a_byte_sized_immediate_ea() {
    expect(
        &[0x013c, 0x1234],
        Op::Bit(BitOp::Btst, Count::DataRegister(0), Ea::Immediate(0x34)),
    );
}

#[test]
fn absolute_short_sign_extension() {
    expect(&[0x4ef8, 0x8000], Op::Jmp(Ea::Absolute(0xffff_8000)));
}

#[test]
fn truncated_extension_and_missing_primary_word() {
    illegal(&[0x60ff, 0], 4, Reason::Truncated, 2);
    illegal(&[], 4, Reason::Truncated, 0);
}

#[test]
fn cmpm_and_byte_a7_stepping() {
    expect_asm(
        2,
        Op::Alu(Alu::Cmp, Size::Byte, Ea::Postinc(7), Ea::Postinc(7)),
    );
    expect_asm(2, Op::Move(Size::Byte, Ea::Postinc(7), Ea::Predec(7)));
    assert_eq!(auto_step(Size::Byte, 7), 2, "A7 byte step");
}

#[test]
fn typed_control_flow() {
    let flow = |words: &[u16]| match decode(words) {
        Decoded::Insn(insn) => Flow::of_insn(&insn).to_tsv(),
        Decoded::Illegal(_) => panic!("expected an instruction"),
    };
    let cases: [(&[u16], &str); 10] = [
        (&[0x4eb8, 0x8000], "branch:0xff8000"),
        (&[0x50c8, 0xfffe], "next"),
        (&[0x51c8, 0xfffe], "branch:0x001000,next"),
        (&[0x4e40], "escape"),
        (&[0x56fc], "branch:next,escape"),
        (&[0x4e73], "escape"),
        (&[0x4ed0], "escape"),
        (&[0x4efb, 0x0160, 0xfffe], "branch:0x001000"),
        (&[0x4eb4, 0xfff0, 0x3c4e, 0xfff0], "branch:0x4efff0"),
        (&[0x4e71], "next"),
    ];
    for (words, expected) in cases {
        assert_eq!(flow(words), expected, "flow of [{}]", words_text(words));
    }
}
