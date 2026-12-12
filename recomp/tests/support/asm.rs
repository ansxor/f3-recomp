//! Encoder and label assembler for decoded 68020 instructions.
//!
//! `encode` re-encodes a decoded instruction at its recorded PC and length. When several
//! encodings fit, it prefers brief indexes, short displacements, quick arithmetic, and zero in
//! unused fields.

use std::collections::{HashMap, VecDeque};

use f3recomp::base::image::Image;
use f3recomp::m68k::insn::*;

pub type Words = Vec<u16>;
type Encoded<T> = Result<T, String>;

fn invalid<T>(message: &str) -> Encoded<T> {
    Err(format!("Asm: {message}"))
}

fn require(condition: bool, message: &str) -> Encoded<()> {
    if condition { Ok(()) } else { invalid(message) }
}

fn signed(bits: u32, value: i64) -> bool {
    let limit = 1i64 << (bits - 1);
    -limit <= value && value < limit
}

fn displacement(base: i64, target: i64) -> i64 {
    let delta = i64::from(address(target - base));
    if delta >= 0x8000_0000 {
        delta - 0x1_0000_0000
    } else {
        delta
    }
}

fn word(value: i64) -> Words {
    vec![(value & 0xffff) as u16]
}

fn long(value: i64) -> Words {
    vec![((value >> 16) & 0xffff) as u16, (value & 0xffff) as u16]
}

fn literal(size: Size, value: i64) -> Words {
    match size {
        Size::Byte => word(value & 0xff),
        Size::Word => word(value),
        Size::Long => long(value),
    }
}

fn size_code(size: Size) -> i64 {
    match size {
        Size::Byte => 0,
        Size::Word => 1,
        Size::Long => 2,
    }
}

fn word_long(size: Size) -> Encoded<i64> {
    match size {
        Size::Word => Ok(0),
        Size::Long => Ok(1),
        Size::Byte => invalid("expected word or long"),
    }
}

fn reg_code(reg: Reg) -> i64 {
    match reg {
        Reg::D(n) => i64::from(n),
        Reg::A(n) => 8 | i64::from(n),
    }
}

fn flag(mask: i64, condition: bool) -> i64 {
    if condition { mask } else { 0 }
}

fn cond_code(cond: Cond) -> i64 {
    cond as i64
}

/// Resolves the encoding alternatives an operand offers. Each call receives the number of
/// candidates and answers with the index to use; the encoder explores every other index later.
pub struct Chooser {
    remaining: VecDeque<usize>,
    prefix: Vec<usize>,
    alternatives: VecDeque<Vec<usize>>,
}

impl Chooser {
    fn replaying(path: Vec<usize>, pending: VecDeque<Vec<usize>>) -> Self {
        Chooser {
            remaining: path.into(),
            prefix: Vec::new(),
            alternatives: pending,
        }
    }

    fn choose(&mut self, count: usize) -> usize {
        let index = match self.remaining.pop_front() {
            Some(index) => index,
            None => {
                for sibling in (1..count).rev() {
                    let mut path = self.prefix.clone();
                    path.push(sibling);
                    self.alternatives.push_front(path);
                }
                0
            }
        };
        self.prefix.push(index);
        index
    }

    fn pick<T>(&mut self, options: Vec<T>) -> T {
        let index = self.choose(options.len());
        options
            .into_iter()
            .nth(index)
            .expect("encoding choice in range")
    }
}

/// Prefer the shortest displacement, with the defined null selector for zero.
fn full_disps(value: i64) -> Vec<(i64, Words)> {
    let mut options = Vec::new();
    if value == 0 {
        options.push((1, Vec::new()));
    }
    if signed(16, value) {
        options.push((2, word(value)));
    }
    options.push((3, long(value)));
    options
}

struct Encoder<'a> {
    pc: i64,
    chooser: &'a mut Chooser,
}

impl Encoder<'_> {
    fn ea(&mut self, ext_pc: i64, size: Size, ea: &Ea) -> Encoded<(i64, Words)> {
        match ea {
            Ea::Register(reg) => Ok((reg_code(*reg), vec![])),
            Ea::Ind(reg) => Ok((0x10 | i64::from(*reg), vec![])),
            Ea::Postinc(reg) => Ok((0x18 | i64::from(*reg), vec![])),
            Ea::Predec(reg) => Ok((0x20 | i64::from(*reg), vec![])),
            Ea::Disp { reg, disp } => {
                require(signed(16, *disp), "address displacement out of range")?;
                Ok((0x28 | i64::from(*reg), word(*disp)))
            }
            Ea::Absolute(target) => {
                let short = displacement(0, i64::from(*target));
                let mut options = Vec::new();
                if signed(16, short) {
                    options.push((0x38, word(short)));
                }
                options.push((0x39, long(i64::from(*target))));
                Ok(self.chooser.pick(options))
            }
            Ea::PcRel(target) => {
                let disp = displacement(ext_pc, i64::from(*target));
                require(signed(16, disp), "PC-relative displacement out of range")?;
                Ok((0x3a, word(disp)))
            }
            Ea::Immediate(value) => Ok((0x3c, literal(size, *value))),
            Ea::Indexed {
                base,
                disp,
                index,
                indirect,
            } => {
                let code = match base {
                    Base::Areg(reg) => 0x30 | i64::from(*reg),
                    Base::Suppressed => 0x30,
                    Base::PcAt(origin) => {
                        require(
                            i64::from(*origin) == ext_pc,
                            "indexed PC must be the extension word address",
                        )?;
                        0x3b
                    }
                };
                let index_bits = match index {
                    None => 0,
                    Some(Index { reg, long, scale }) => {
                        let scale_bits = match scale {
                            1 => 0,
                            2 => 1,
                            4 => 2,
                            8 => 3,
                            _ => return invalid("invalid index scale"),
                        };
                        (reg_code(*reg) << 12) | flag(0x800, *long) | (scale_bits << 9)
                    }
                };
                let mut options: Vec<Words> = Vec::new();
                if *base != Base::Suppressed
                    && index.is_some()
                    && *indirect == Indirect::Direct
                    && signed(8, *disp)
                {
                    options.push(word(index_bits | (disp & 0xff)));
                }
                let outer_disps = match indirect {
                    Indirect::Direct => vec![(0, Vec::new())],
                    Indirect::Pre(outer) => full_disps(*outer),
                    Indirect::Post(outer) => {
                        require(index.is_some(), "postindex requires an index register")?;
                        full_disps(*outer)
                            .into_iter()
                            .map(|(selector, words)| (4 | selector, words))
                            .collect()
                    }
                };
                // Prefer brief format. In full format clear ignored register and reserved bits.
                for (bd, base_words) in full_disps(*disp) {
                    for (selector, outer_words) in &outer_disps {
                        let ext = index_bits
                            | 0x100
                            | flag(0x80, *base == Base::Suppressed)
                            | flag(0x40, index.is_none())
                            | (bd << 4)
                            | selector;
                        let mut words = vec![ext as u16];
                        words.extend(&base_words);
                        words.extend(outer_words);
                        options.push(words);
                    }
                }
                Ok((code, self.chooser.pick(options)))
            }
        }
    }

    fn at(&mut self, prefix: usize, size: Size, operand: &Ea) -> Encoded<(i64, Words)> {
        self.ea(
            i64::from(address(self.pc + 2 + 2 * prefix as i64)),
            size,
            operand,
        )
    }

    fn with_ea(&mut self, prefix: &[u16], opcode: i64, size: Size, operand: &Ea) -> Encoded<Words> {
        let (code, extension) = self.at(prefix.len(), size, operand)?;
        let mut words = vec![(opcode | code) as u16];
        words.extend(prefix);
        words.extend(extension);
        Ok(words)
    }

    fn move_(&mut self, size: Size, src: &Ea, dst: &Ea) -> Encoded<Words> {
        let (src_code, src_words) = self.at(0, size, src)?;
        let (dst_code, dst_words) = self.at(src_words.len(), size, dst)?;
        let group = match size {
            Size::Byte => 1,
            Size::Long => 2,
            Size::Word => 3,
        };
        let mut words = vec![
            ((group << 12) | ((dst_code & 7) << 9) | ((dst_code >> 3) << 6) | src_code) as u16,
        ];
        words.extend(src_words);
        words.extend(dst_words);
        Ok(words)
    }

    fn address_alu(&mut self, operation: Alu, size: Size, src: &Ea, dst: u8) -> Encoded<Words> {
        // Prefer ADDQ/SUBQ for address-register immediates 1 through 8.
        let dst = i64::from(dst);
        match (operation, src) {
            (Alu::Add | Alu::Sub, Ea::Immediate(value)) if (1..=8).contains(value) => {
                let quick = word(
                    sized(0x5008, size)
                        | ((value & 7) << 9)
                        | flag(0x100, operation == Alu::Sub)
                        | dst,
                );
                let mut regular = word(
                    arithmetic_group(operation) << 12 | (dst << 9) | 0xfc | (word_long(size)? << 8),
                );
                regular.extend(literal(size, *value));
                Ok(self.chooser.pick(vec![quick, regular]))
            }
            _ => self.with_ea(
                &[],
                (arithmetic_group(operation) << 12) | (dst << 9) | 0xc0 | (word_long(size)? << 8),
                size,
                src,
            ),
        }
    }

    fn branch(&mut self, cond: i64, target: u32) -> Encoded<Words> {
        let opcode = 0x6000 | (cond << 8);
        let disp = displacement(self.pc + 2, i64::from(target));
        // Shortest branch, excluding the byte sentinels 0 and -1.
        let mut options = Vec::new();
        if signed(8, disp) && disp != 0 && disp != -1 {
            options.push(word(opcode | (disp & 0xff)));
        }
        if signed(16, disp) {
            let mut words = word(opcode);
            words.extend(word(disp));
            options.push(words);
        }
        let mut words = word(opcode | 0xff);
        words.extend(long(disp));
        options.push(words);
        Ok(self.chooser.pick(options))
    }

    fn long_muldiv(
        &mut self,
        opcode: i64,
        sign: Signedness,
        operand: &Ea,
        low: u8,
        high: u8,
        wide: bool,
    ) -> Encoded<Words> {
        let ext = (i64::from(low) << 12)
            | flag(0x800, sign == Signedness::Signed)
            | flag(0x400, wide)
            | i64::from(high);
        self.with_ea(&[ext as u16], opcode, Size::Long, operand)
    }
}

fn sized(opcode: i64, size: Size) -> i64 {
    opcode | (size_code(size) << 6)
}

fn immediate_group(operation: Alu) -> Encoded<i64> {
    Ok(match operation {
        Alu::Or => 0,
        Alu::And => 1,
        Alu::Sub => 2,
        Alu::Add => 3,
        Alu::Eor => 5,
        Alu::Cmp => 6,
    })
}

fn arithmetic_group(operation: Alu) -> i64 {
    match operation {
        Alu::Or => 8,
        Alu::Sub => 9,
        Alu::Cmp | Alu::Eor => 11,
        Alu::And => 12,
        Alu::Add => 13,
    }
}

fn shift_code(operation: Shift) -> i64 {
    operation as i64
}

fn bit_code(operation: BitOp) -> i64 {
    operation as i64
}

fn field_count(count: Count, dynamic: i64, shift: u32) -> i64 {
    match count {
        Count::Constant(value) => (value & 31) << shift,
        Count::DataRegister(reg) => dynamic | (i64::from(reg) << shift),
    }
}

fn pair(opcode: i64, src: &Ea, dst: &Ea, extension: Words) -> Encoded<Words> {
    let bits = match (src, dst) {
        (Ea::Register(Reg::D(src)), Ea::Register(Reg::D(dst))) => {
            (i64::from(*dst) << 9) | i64::from(*src)
        }
        (Ea::Predec(src), Ea::Predec(dst)) => (i64::from(*dst) << 9) | 8 | i64::from(*src),
        _ => return invalid("expected a data-register pair or a predecrement pair"),
    };
    let mut words = word(opcode | bits);
    words.extend(extension);
    Ok(words)
}

fn cas_bits(registers: &CasRegisters) -> i64 {
    (i64::from(registers.update) << 6) | i64::from(registers.compare)
}

fn cas_ext(operand: &CasOperand) -> u16 {
    ((reg_code(operand.address) << 12) | cas_bits(&operand.registers)) as u16
}

fn words(chooser: &mut Chooser, pc: i64, op: &Op) -> Encoded<Words> {
    let mut e = Encoder { pc, chooser };
    match op {
        Op::Move(size, src, dst) => e.move_(*size, src, dst),
        Op::Movea(size, src, dst) => e.move_(*size, src, &Ea::Register(Reg::A(*dst))),
        Op::Moveq(value, dst) => Ok(word(0x7000 | (i64::from(*dst) << 9) | (value & 0xff))),
        Op::Alu(Alu::Cmp, size, Ea::Postinc(src), Ea::Postinc(dst)) => Ok(word(
            sized(0xb108, *size) | (i64::from(*dst) << 9) | i64::from(*src),
        )),
        Op::Alu(operation, size, Ea::Immediate(value), dst) => {
            let prefix = literal(*size, *value);
            let immediate_opcode = sized(immediate_group(*operation)? << 9, *size);
            // Prefer quick encodings, then the dedicated immediate opcode to EA-to-Dn.
            if matches!(operation, Alu::Add | Alu::Sub) && (1..=8).contains(value) {
                match e.chooser.choose(2) {
                    0 => e.with_ea(
                        &[],
                        sized(0x5000, *size)
                            | ((value & 7) << 9)
                            | flag(0x100, *operation == Alu::Sub),
                        *size,
                        dst,
                    ),
                    _ => e.with_ea(&prefix, immediate_opcode, *size, dst),
                }
            } else {
                e.with_ea(&prefix, immediate_opcode, *size, dst)
            }
        }
        Op::Alu(operation, size, src, Ea::Register(Reg::D(dst))) if *operation != Alu::Eor => {
            // Prefer the EA-to-register form for two data registers.
            e.with_ea(
                &[],
                sized(
                    arithmetic_group(*operation) << 12 | (i64::from(*dst) << 9),
                    *size,
                ),
                *size,
                src,
            )
        }
        Op::Alu(operation, size, Ea::Register(Reg::D(src)), dst) => e.with_ea(
            &[],
            sized(
                arithmetic_group(*operation) << 12 | (i64::from(*src) << 9) | 0x100,
                *size,
            ),
            *size,
            dst,
        ),
        Op::Alu(..) => invalid("invalid ALU operands"),
        Op::Adda(size, src, dst) => e.address_alu(Alu::Add, *size, src, *dst),
        Op::Suba(size, src, dst) => e.address_alu(Alu::Sub, *size, src, *dst),
        Op::Cmpa(size, src, dst) => e.address_alu(Alu::Cmp, *size, src, *dst),
        Op::Addx(size, src, dst) => pair(sized(0xd100, *size), src, dst, vec![]),
        Op::Subx(size, src, dst) => pair(sized(0x9100, *size), src, dst, vec![]),
        Op::Unary(operation, size, operand) => {
            let opcode = match operation {
                Unary::Negx => sized(0x4000, *size),
                Unary::Clr => sized(0x4200, *size),
                Unary::Neg => sized(0x4400, *size),
                Unary::Not => sized(0x4600, *size),
                Unary::Tst => sized(0x4a00, *size),
                Unary::Nbcd => 0x4800,
                Unary::Tas => 0x4ac0,
            };
            e.with_ea(&[], opcode, *size, operand)
        }
        Op::Ext(kind, reg) => {
            let opcode = match kind {
                Extend::ByteToWord => 0x4880,
                Extend::WordToLong => 0x48c0,
                Extend::ByteToLong => 0x49c0,
            };
            Ok(word(opcode | i64::from(*reg)))
        }
        Op::Swap(reg) => Ok(word(0x4840 | i64::from(*reg))),
        Op::Shift(operation, size, count, Ea::Register(Reg::D(reg))) => {
            let kind = shift_code(*operation);
            let count = match count {
                Count::Constant(value) => (value & 7) << 9,
                Count::DataRegister(reg) => (i64::from(*reg) << 9) | 0x20,
            };
            Ok(word(
                sized(0xe000, *size)
                    | count
                    | ((kind & 1) << 8)
                    | ((kind >> 1) << 3)
                    | i64::from(*reg),
            ))
        }
        Op::Shift(operation, Size::Word, Count::Constant(1), operand) => e.with_ea(
            &[],
            0xe0c0 | (shift_code(*operation) << 8),
            Size::Word,
            operand,
        ),
        Op::Shift(..) => invalid("memory shifts require a word operand and count of one"),
        Op::Bit(operation, count, operand) => {
            let opcode = bit_code(*operation) << 6;
            match count {
                Count::Constant(value) => e.with_ea(
                    &literal(Size::Byte, *value),
                    0x0800 | opcode,
                    Size::Byte,
                    operand,
                ),
                Count::DataRegister(reg) => e.with_ea(
                    &[],
                    0x0100 | (i64::from(*reg) << 9) | opcode,
                    Size::Byte,
                    operand,
                ),
            }
        }
        Op::Bitfield {
            operation,
            offset,
            width,
            operand,
        } => {
            let (selector, reg) = match operation {
                BitfieldOp::Bftst => (0, 0),
                BitfieldOp::Bfextu(reg) => (1, *reg),
                BitfieldOp::Bfchg => (2, 0),
                BitfieldOp::Bfexts(reg) => (3, *reg),
                BitfieldOp::Bfclr => (4, 0),
                BitfieldOp::Bfffo(reg) => (5, *reg),
                BitfieldOp::Bfset => (6, 0),
                BitfieldOp::Bfins(reg) => (7, *reg),
            };
            let ext = (i64::from(reg) << 12)
                | field_count(*offset, 0x800, 6)
                | field_count(*width, 0x20, 0);
            e.with_ea(&[ext as u16], 0xe8c0 | (selector << 8), Size::Long, operand)
        }
        Op::MulWord(sign, operand, dst) | Op::DivWord(sign, operand, dst) => {
            let opcode = if matches!(op, Op::MulWord(..)) {
                0xc0c0
            } else {
                0x80c0
            };
            e.with_ea(
                &[],
                opcode | flag(0x100, *sign == Signedness::Signed) | (i64::from(*dst) << 9),
                Size::Word,
                operand,
            )
        }
        Op::MulLong {
            sign,
            operand,
            low,
            high,
        } => e.long_muldiv(
            0x4c00,
            *sign,
            operand,
            *low,
            high.unwrap_or(0),
            high.is_some(),
        ),
        Op::DivLong {
            sign,
            operand,
            dividend,
            quotient,
            remainder,
        } => {
            let wide = match dividend {
                Dividend::Single(low) => {
                    require(low == quotient, "dividend and quotient registers differ")?;
                    false
                }
                Dividend::Double { high, low } => {
                    require(
                        low == quotient && high == remainder,
                        "dividend and result registers differ",
                    )?;
                    true
                }
            };
            e.long_muldiv(0x4c40, *sign, operand, *quotient, *remainder, wide)
        }
        Op::Abcd(src, dst) => pair(0xc100, src, dst, vec![]),
        Op::Sbcd(src, dst) => pair(0x8100, src, dst, vec![]),
        Op::Pack(src, dst, adjustment) => pair(0x8140, src, dst, word(*adjustment)),
        Op::Unpk(src, dst, adjustment) => pair(0x8180, src, dst, word(*adjustment)),
        Op::Cas(size, registers, operand) => e.with_ea(
            &[cas_bits(registers) as u16],
            0x0ac0 + (size_code(*size) << 9),
            *size,
            operand,
        ),
        Op::Cas2(size, first, second) => Ok(vec![
            (0x0cfc | (word_long(*size)? << 9)) as u16,
            cas_ext(first),
            cas_ext(second),
        ]),
        Op::Chk(size, operand, dst) => e.with_ea(
            &[],
            0x4100 | (i64::from(*dst) << 9) | flag(0x80, word_long(*size)? == 0),
            *size,
            operand,
        ),
        Op::Bounds(kind, size, operand, reg) => {
            let ext = (reg_code(*reg) << 12) | flag(0x800, *kind == Bounds::Check);
            e.with_ea(
                &[ext as u16],
                0x00c0 | (size_code(*size) << 9),
                *size,
                operand,
            )
        }
        Op::Bra(target) => e.branch(0, *target),
        Op::Bsr(target) => e.branch(1, *target),
        Op::Bcc(cond, target) => {
            require(
                *cond != Cond::T && *cond != Cond::F,
                "use BRA or BSR for these branch conditions",
            )?;
            e.branch(cond_code(*cond), *target)
        }
        Op::Dbcc(cond, reg, target) => {
            let disp = displacement(pc + 2, i64::from(*target));
            require(signed(16, disp), "DBcc displacement out of range")?;
            let mut words = word(0x50c8 | (cond_code(*cond) << 8) | i64::from(*reg));
            words.extend(word(disp));
            Ok(words)
        }
        Op::Scc(cond, operand) => {
            e.with_ea(&[], 0x50c0 | (cond_code(*cond) << 8), Size::Byte, operand)
        }
        Op::Jmp(operand) => e.with_ea(&[], 0x4ec0, Size::Long, operand),
        Op::Jsr(operand) => e.with_ea(&[], 0x4e80, Size::Long, operand),
        Op::Rts => Ok(vec![0x4e75]),
        Op::Rtd(value) => {
            let mut words = vec![0x4e74];
            words.extend(word(*value));
            Ok(words)
        }
        Op::Rtr => Ok(vec![0x4e77]),
        Op::Rte => Ok(vec![0x4e73]),
        Op::Trap(vector) => Ok(word(0x4e40 | i64::from(*vector))),
        Op::Trapcc(cond, value) => {
            let opcode = 0x5000 | (cond_code(*cond) << 8);
            match value {
                None => Ok(word(opcode | 0xfc)),
                Some((Size::Word, value)) => {
                    let mut words = word(opcode | 0xfa);
                    words.extend(word(*value));
                    Ok(words)
                }
                Some((Size::Long, value)) => {
                    let mut words = word(opcode | 0xfb);
                    words.extend(long(*value));
                    Ok(words)
                }
                Some((Size::Byte, _)) => invalid("TRAPcc has no byte immediate"),
            }
        }
        Op::Trapv => Ok(vec![0x4e76]),
        Op::Callm(count, operand) => {
            e.with_ea(&literal(Size::Byte, *count), 0x06c0, Size::Long, operand)
        }
        Op::Rtm(reg) => Ok(word(0x06c0 | reg_code(*reg))),
        Op::Lea(operand, reg) => {
            e.with_ea(&[], 0x41c0 | (i64::from(*reg) << 9), Size::Long, operand)
        }
        Op::Pea(operand) => e.with_ea(&[], 0x4840, Size::Long, operand),
        Op::Link(reg, disp) => {
            let mut options = Vec::new();
            if signed(16, *disp) {
                let mut words = word(0x4e50 | i64::from(*reg));
                words.extend(word(*disp));
                options.push(words);
            }
            let mut words = word(0x4808 | i64::from(*reg));
            words.extend(long(*disp));
            options.push(words);
            Ok(e.chooser.pick(options))
        }
        Op::Unlk(reg) => Ok(word(0x4e58 | i64::from(*reg))),
        Op::Exg(Reg::D(dst), Reg::D(src)) => {
            Ok(word(0xc140 | (i64::from(*dst) << 9) | i64::from(*src)))
        }
        Op::Exg(Reg::A(dst), Reg::A(src)) => {
            Ok(word(0xc148 | (i64::from(*dst) << 9) | i64::from(*src)))
        }
        Op::Exg(Reg::D(dst), Reg::A(src)) => {
            Ok(word(0xc188 | (i64::from(*dst) << 9) | i64::from(*src)))
        }
        Op::Exg(Reg::A(_), Reg::D(_)) => {
            invalid("mixed EXG is represented with the data register first")
        }
        Op::Movem(direction, size, registers, operand) => {
            let predec = matches!(operand, Ea::Predec(_));
            let mask = registers.iter().fold(0i64, |mask, reg| {
                let position = if predec {
                    15 - reg_code(*reg)
                } else {
                    reg_code(*reg)
                };
                mask | (1 << position)
            });
            let opcode = 0x4880
                | flag(0x400, *direction == Direction::FromMemory)
                | (word_long(*size)? << 6);
            e.with_ea(&[mask as u16], opcode, *size, operand)
        }
        Op::Movep(size, src, dst) => {
            let (reg, base, disp, store) = match (src, dst) {
                (Ea::Register(Reg::D(reg)), Ea::Disp { reg: base, disp }) => {
                    (*reg, *base, *disp, true)
                }
                (Ea::Disp { reg: base, disp }, Ea::Register(Reg::D(reg))) => {
                    (*reg, *base, *disp, false)
                }
                _ => return invalid("MOVEP needs a data register and an address displacement"),
            };
            let mut words = word(
                0x0108
                    | (i64::from(reg) << 9)
                    | flag(0x80, store)
                    | (word_long(*size)? << 6)
                    | i64::from(base),
            );
            words.extend(word(disp));
            Ok(words)
        }
        Op::Moves(direction, size, reg, operand) => {
            let ext = (reg_code(*reg) << 12) | flag(0x800, *direction == Direction::ToMemory);
            e.with_ea(&[ext as u16], sized(0x0e00, *size), *size, operand)
        }
        Op::Movec(direction, reg, control) => {
            let code = match control {
                Control::Sfc => 0,
                Control::Dfc => 1,
                Control::Cacr => 2,
                Control::Usp => 0x800,
                Control::Vbr => 0x801,
                Control::Caar => 0x802,
                Control::Msp => 0x803,
                Control::Isp => 0x804,
            };
            Ok(vec![
                (0x4e7a | flag(1, *direction == ControlMove::ToControl)) as u16,
                ((reg_code(*reg) << 12) | code) as u16,
            ])
        }
        Op::FromStatus(status, operand) => e.with_ea(
            &[],
            0x40c0 | flag(0x200, *status == Status::Ccr),
            Size::Word,
            operand,
        ),
        Op::ToStatus(status, operand) => e.with_ea(
            &[],
            0x44c0 | flag(0x200, *status == Status::Sr),
            Size::Word,
            operand,
        ),
        Op::MoveUsp(direction, reg) => Ok(word(
            0x4e60 | flag(8, *direction == ControlMove::FromControl) | i64::from(*reg),
        )),
        Op::LogicStatus(operation @ (Alu::Or | Alu::And | Alu::Eor), status, value) => {
            let width = if *status == Status::Sr {
                Size::Word
            } else {
                Size::Byte
            };
            let mut words = word(sized((immediate_group(*operation)? << 9) | 0x3c, width));
            words.extend(literal(width, *value));
            Ok(words)
        }
        Op::LogicStatus(..) => invalid("invalid status-register operation"),
        Op::Stop(value) => {
            let mut words = vec![0x4e72];
            words.extend(word(*value));
            Ok(words)
        }
        Op::Reset => Ok(vec![0x4e70]),
        Op::Nop => Ok(vec![0x4e71]),
    }
}

fn bytes_of_words(words: &[u16]) -> Vec<u8> {
    words.iter().flat_map(|word| word.to_be_bytes()).collect()
}

/// Words of the preferred (shortest) encoding at `pc`.
pub fn preferred_words(pc: u32, op: &Op) -> Encoded<Words> {
    let mut chooser = Chooser::replaying(Vec::new(), VecDeque::new());
    words(&mut chooser, i64::from(pc), op)
}

/// Size of the preferred encoding at this PC.
pub fn length(pc: u32, op: &Op) -> u32 {
    2 * preferred_words(pc, op).expect("preferred encoding").len() as u32
}

/// Encode a decoded instruction at its recorded PC and length.
///
/// Width alternatives are tried in canonical order. An earlier EA can change the PC of a later
/// extension, so each choice is evaluated with its own layout.
pub fn encode(insn: &Insn) -> Result<Vec<u8>, String> {
    let mut pending: VecDeque<Vec<usize>> = VecDeque::from([Vec::new()]);
    while let Some(path) = pending.pop_front() {
        let mut chooser = Chooser::replaying(path, std::mem::take(&mut pending));
        let candidate = words(&mut chooser, i64::from(insn.pc), &insn.op);
        pending = chooser.alternatives;
        if let Ok(words) = candidate
            && 2 * words.len() as u32 == insn.length
        {
            return Ok(bytes_of_words(&words));
        }
    }
    invalid("no encoding matches the instruction length and operands")
}

#[derive(Clone, Copy)]
pub enum Branch {
    Always,
    Subroutine,
    Conditional(Cond),
    Decrement(Cond, u8),
}

#[derive(Clone)]
pub enum Statement {
    Instruction(Op),
    Label(String),
    Branch(Branch, String),
}

pub fn insn(op: Op) -> Statement {
    Statement::Instruction(op)
}

pub fn label(name: &str) -> Statement {
    Statement::Label(name.to_string())
}

pub fn d(reg: u8) -> Ea {
    Ea::Register(Reg::D(reg))
}

pub fn a(reg: u8) -> Ea {
    Ea::Register(Reg::A(reg))
}

pub fn imm(value: i64) -> Ea {
    Ea::Immediate(value)
}

pub fn moveq(value: i64, dst: Ea) -> Statement {
    match dst {
        Ea::Register(Reg::D(reg)) => insn(Op::Moveq(value, reg)),
        _ => panic!("Asm: MOVEQ needs Dn"),
    }
}

pub fn move_(size: Size, src: Ea, dst: Ea) -> Statement {
    insn(match dst {
        Ea::Register(Reg::A(reg)) => Op::Movea(size, src, reg),
        dst => Op::Move(size, src, dst),
    })
}

pub fn add(size: Size, src: Ea, dst: Ea) -> Statement {
    insn(match dst {
        Ea::Register(Reg::A(reg)) => Op::Adda(size, src, reg),
        dst => Op::Alu(Alu::Add, size, src, dst),
    })
}

pub fn bra(name: &str) -> Statement {
    Statement::Branch(Branch::Always, name.to_string())
}

pub fn bsr(name: &str) -> Statement {
    Statement::Branch(Branch::Subroutine, name.to_string())
}

pub fn bcc(cond: Cond, name: &str) -> Statement {
    Statement::Branch(Branch::Conditional(cond), name.to_string())
}

pub fn dbcc(cond: Cond, reg: u8, name: &str) -> Statement {
    Statement::Branch(Branch::Decrement(cond, reg), name.to_string())
}

/// Assemble at `base`, resolving labels in both directions. Symbolic BRA, BSR and Bcc use long
/// displacements. Symbolic DBcc uses a word displacement.
pub fn assemble(base: u32, statements: &[Statement]) -> Image {
    // Label branches use fixed widths so layout and PC-relative operands stay stable.
    let branch_words = |pc: u32, branch: Branch, target: u32| -> Words {
        let disp = displacement(i64::from(pc) + 2, i64::from(target));
        let mut words = match branch {
            Branch::Always => word(0x60ff),
            Branch::Subroutine => word(0x61ff),
            Branch::Conditional(cond) => {
                assert!(
                    cond != Cond::T && cond != Cond::F,
                    "Asm: use BRA or BSR for these branch conditions"
                );
                word(0x60ff | (cond_code(cond) << 8))
            }
            Branch::Decrement(cond, reg) => {
                return preferred_words(pc, &Op::Dbcc(cond, reg, target)).expect("DBcc encoding");
            }
        };
        words.extend(long(disp));
        words
    };
    let mut labels: HashMap<&str, u32> = HashMap::new();
    let mut pc = base;
    for statement in statements {
        match statement {
            Statement::Instruction(op) => pc += length(pc, op),
            Statement::Label(name) => {
                assert!(
                    labels.insert(name, pc).is_none(),
                    "Asm: duplicate label {name}"
                );
            }
            Statement::Branch(Branch::Decrement(..), _) => pc += 4,
            Statement::Branch(..) => pc += 6,
        }
    }
    let mut bytes = Vec::new();
    let mut pc = base;
    for statement in statements {
        let encoded = match statement {
            Statement::Label(_) => Vec::new(),
            Statement::Instruction(op) => preferred_words(pc, op).expect("instruction encoding"),
            Statement::Branch(branch, name) => {
                let target = *labels
                    .get(name.as_str())
                    .unwrap_or_else(|| panic!("Asm: undefined label {name}"));
                branch_words(pc, *branch, target)
            }
        };
        let encoded = bytes_of_words(&encoded);
        pc += encoded.len() as u32;
        bytes.extend(encoded);
    }
    Image {
        base,
        bytes: bytes.into(),
    }
}
