use super::insn::{
    Alu, Base, BitOp, BitfieldOp, Bounds, CasOperand, CasRegisters, Cond, Control, ControlMove,
    Count, Direction, Dividend, Ea, Extend, Index, Indirect, Insn, Op, Reg, Shift, Signedness,
    Size, Status, Unary, address, privileged,
};
use crate::base::image::Image;
use crate::base::pc::Pc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MameDefault {
    Breakpoint,
    FLine,
    MovecControl(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Reason {
    Unassigned,
    IllegalOpcode,
    ALine,
    Truncated,
    MameDefault(MameDefault),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Illegal {
    pub vector: u32,
    pub reason: Reason,
    pub length: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Decoded {
    Insn(Insn),
    Illegal(Illegal),
}

#[derive(Clone, Copy)]
struct Reject {
    vector: u32,
    reason: Reason,
}

type Res<T> = Result<T, Reject>;

fn reject<T>(reason: Reason) -> Res<T> {
    reject_vector(4, reason)
}

fn reject_vector<T>(vector: u32, reason: Reason) -> Res<T> {
    Err(Reject { vector, reason })
}

fn require(legal: bool) -> Res<()> {
    if legal {
        Ok(())
    } else {
        reject(Reason::Unassigned)
    }
}

struct Cursor<'a> {
    remaining: &'a [u8],
    pc: i64,
    length: i64,
}

impl Cursor<'_> {
    fn position(&self) -> i64 {
        self.pc + self.length
    }

    fn read<const N: usize>(&mut self) -> Res<[u8; N]> {
        let Some((bytes, rest)) = self.remaining.split_first_chunk() else {
            return reject(Reason::Truncated);
        };
        self.remaining = rest;
        self.length += N as i64;
        Ok(*bytes)
    }

    fn word(&mut self) -> Res<i64> {
        Ok(i64::from(u16::from_be_bytes(self.read()?)))
    }

    fn signed_word(&mut self) -> Res<i64> {
        Ok(i64::from(i16::from_be_bytes(self.read()?)))
    }

    fn long(&mut self) -> Res<i64> {
        Ok(i64::from(u32::from_be_bytes(self.read()?)))
    }

    fn signed_long(&mut self) -> Res<i64> {
        Ok(i64::from(i32::from_be_bytes(self.read()?)))
    }

    fn immediate(&mut self, size: Size) -> Res<i64> {
        match size {
            Size::Byte => Ok(self.word()? & 0xff),
            Size::Word => self.word(),
            Size::Long => self.long(),
        }
    }
}

fn field(word: i64, shift: u32, mask: i64) -> i64 {
    (word >> shift) & mask
}

fn bit(word: i64, shift: u32) -> bool {
    field(word, shift, 1) != 0
}

fn signed_byte(word: i64) -> i64 {
    (word & 127) - (word & 128)
}

fn register(code: i64) -> Reg {
    if bit(code, 3) {
        Reg::A((code & 7) as u8)
    } else {
        Reg::D((code & 7) as u8)
    }
}

fn size(code: i64) -> Res<Size> {
    match code {
        0 => Ok(Size::Byte),
        1 => Ok(Size::Word),
        2 => Ok(Size::Long),
        _ => reject(Reason::Unassigned),
    }
}

fn word_or_long(long: bool) -> Size {
    if long { Size::Long } else { Size::Word }
}

fn nonzero_quick(n: i64) -> i64 {
    if n == 0 { 8 } else { n }
}

fn condition(code: i64) -> Cond {
    match code {
        0 => Cond::T,
        1 => Cond::F,
        2 => Cond::Hi,
        3 => Cond::Ls,
        4 => Cond::Cc,
        5 => Cond::Cs,
        6 => Cond::Ne,
        7 => Cond::Eq,
        8 => Cond::Vc,
        9 => Cond::Vs,
        10 => Cond::Pl,
        11 => Cond::Mi,
        12 => Cond::Ge,
        13 => Cond::Lt,
        14 => Cond::Gt,
        _ => Cond::Le,
    }
}

/// Mame_default: reserved full-format bits are interpreted field by field.
fn indexed(input: &mut Cursor, base: Base) -> Res<Ea> {
    let ext = input.word()?;
    let index = Index {
        reg: register(ext >> 12),
        long: bit(ext, 11),
        scale: (1 << field(ext, 9, 3)) as u8,
    };
    if !bit(ext, 8) {
        return Ok(Ea::Indexed {
            base,
            disp: signed_byte(ext),
            index: Some(index),
            indirect: Indirect::Direct,
        });
    }
    let base = if bit(ext, 7) { Base::Suppressed } else { base };
    let index = if bit(ext, 6) { None } else { Some(index) };
    let disp = match field(ext, 4, 3) {
        2 => input.signed_word()?,
        3 => input.signed_long()?,
        _ => 0,
    };
    let selector = ext & 7;
    let indirect = if selector == 0 {
        Indirect::Direct
    } else {
        let outer = match selector & 3 {
            2 => input.signed_word()?,
            3 => input.signed_long()?,
            _ => 0,
        };
        // When the index is suppressed, both indirect orders resolve identically.
        if bit(selector, 2) && index.is_some() {
            Indirect::Post(outer)
        } else {
            Indirect::Pre(outer)
        }
    };
    Ok(Ea::Indexed {
        base,
        disp,
        index,
        indirect,
    })
}

/// A six-bit EA field is kept intact until its mode has been validated.
fn ea(input: &mut Cursor, size: Size, code: i64) -> Res<Ea> {
    let reg = (code & 7) as u8;
    match code >> 3 {
        0 => Ok(Ea::Register(Reg::D(reg))),
        1 => Ok(Ea::Register(Reg::A(reg))),
        2 => Ok(Ea::Ind(reg)),
        3 => Ok(Ea::Postinc(reg)),
        4 => Ok(Ea::Predec(reg)),
        5 => Ok(Ea::Disp {
            reg,
            disp: input.signed_word()?,
        }),
        6 => indexed(input, Base::Areg(reg)),
        _ => match reg {
            0 => Ok(Ea::Absolute(address(input.signed_word()?))),
            1 => Ok(Ea::Absolute(input.long()? as u32)),
            2 => {
                let base = input.position();
                Ok(Ea::PcRel(address(base + input.signed_word()?)))
            }
            3 => {
                let base = input.position();
                indexed(input, Base::PcAt(base as u32))
            }
            4 => Ok(Ea::Immediate(input.immediate(size)?)),
            _ => reject(Reason::Unassigned),
        },
    }
}

fn data_register(code: i64) -> bool {
    code < 8
}
fn address_register(code: i64) -> bool {
    (8..16).contains(&code)
}
fn memory_alterable(code: i64) -> bool {
    (16..=57).contains(&code)
}
fn data_alterable(code: i64) -> bool {
    data_register(code) || memory_alterable(code)
}
fn pc_relative(code: i64) -> bool {
    code == 58 || code == 59
}
fn data(code: i64) -> bool {
    data_alterable(code) || pc_relative(code) || code == 60
}
fn control_alterable(code: i64) -> bool {
    code >> 3 == 2 || (40..=57).contains(&code)
}
fn control(code: i64) -> bool {
    control_alterable(code) || pc_relative(code)
}
fn any_ea(code: i64) -> bool {
    code <= 60
}

fn pair(memory: bool, src: i64, dst: i64) -> (Ea, Ea) {
    if memory {
        (Ea::Predec(src as u8), Ea::Predec(dst as u8))
    } else {
        (
            Ea::Register(Reg::D(src as u8)),
            Ea::Register(Reg::D(dst as u8)),
        )
    }
}

fn move_op(input: &mut Cursor, opcode: i64, width: Size) -> Res<Op> {
    let src = opcode & 63;
    let dst = (field(opcode, 6, 7) << 3) | field(opcode, 9, 7);
    let address_allowed = width != Size::Byte;
    require(data(src) || (address_allowed && address_register(src)))?;
    require(data_alterable(dst) || (address_allowed && address_register(dst)))?;
    let src = ea(input, width, src)?;
    if address_register(dst) {
        Ok(Op::Movea(width, src, (dst & 7) as u8))
    } else {
        Ok(Op::Move(width, src, ea(input, width, dst)?))
    }
}

fn bit_operation(input: &mut Cursor, opcode: i64, code: i64) -> Res<Op> {
    let operation = match field(opcode, 6, 3) {
        0 => BitOp::Btst,
        1 => BitOp::Bchg,
        2 => BitOp::Bclr,
        _ => BitOp::Bset,
    };
    let dynamic = bit(opcode, 8);
    require(
        data_alterable(code)
            || (operation == BitOp::Btst && (pc_relative(code) || (dynamic && code == 60))),
    )?;
    let number = if dynamic {
        Count::DataRegister(field(opcode, 9, 7) as u8)
    } else {
        Count::Constant(input.immediate(Size::Byte)?)
    };
    // The bit index wraps at 32 for Dn and at 8 for all other EAs.
    let width = if data_register(code) {
        Size::Long
    } else {
        Size::Byte
    };
    Ok(Op::Bit(operation, number, ea(input, width, code)?))
}

fn cas_registers(ext: i64) -> CasRegisters {
    CasRegisters {
        compare: (ext & 7) as u8,
        update: field(ext, 6, 7) as u8,
    }
}

fn cas_operand(input: &mut Cursor) -> Res<CasOperand> {
    let ext = input.word()?;
    Ok(CasOperand {
        address: register(ext >> 12),
        registers: cas_registers(ext),
    })
}

fn immediate_group(input: &mut Cursor, opcode: i64) -> Res<Op> {
    let code = opcode & 63;
    let opmode = field(opcode, 6, 3);
    let group = field(opcode, 9, 7);
    if bit(opcode, 8) {
        if address_register(code) {
            let width = word_or_long(bit(opcode, 6));
            let mem = Ea::Disp {
                reg: (code & 7) as u8,
                disp: input.signed_word()?,
            };
            let reg = Ea::Register(Reg::D(group as u8));
            return Ok(if bit(opcode, 7) {
                Op::Movep(width, reg, mem)
            } else {
                Op::Movep(width, mem, reg)
            });
        }
        return bit_operation(input, opcode, code);
    }
    if group == 4 {
        return bit_operation(input, opcode, code);
    }
    if opmode == 3 {
        return match group {
            0..=2 => {
                require(control(code))?;
                let ext = input.word()?;
                let width = size(group)?;
                let kind = if bit(ext, 11) {
                    Bounds::Check
                } else {
                    Bounds::Compare
                };
                let operand = ea(input, width, code)?;
                Ok(Op::Bounds(kind, width, operand, register(ext >> 12)))
            }
            3 => {
                if code < 16 {
                    Ok(Op::Rtm(register(code)))
                } else {
                    require(control(code))?;
                    let count = input.immediate(Size::Byte)?;
                    Ok(Op::Callm(count, ea(input, Size::Long, code)?))
                }
            }
            5..=7 => {
                let width = size(group - 5)?;
                if code == 60 && width != Size::Byte {
                    let first = cas_operand(input)?;
                    Ok(Op::Cas2(width, first, cas_operand(input)?))
                } else {
                    require(memory_alterable(code))?;
                    let registers = cas_registers(input.word()?);
                    Ok(Op::Cas(width, registers, ea(input, width, code)?))
                }
            }
            _ => reject(Reason::Unassigned),
        };
    }
    let width = size(opmode)?;
    if group == 7 {
        require(memory_alterable(code))?;
        let ext = input.word()?;
        let direction = if bit(ext, 11) {
            Direction::ToMemory
        } else {
            Direction::FromMemory
        };
        return Ok(Op::Moves(
            direction,
            width,
            register(ext >> 12),
            ea(input, width, code)?,
        ));
    }
    let operation = match group {
        0 => Alu::Or,
        1 => Alu::And,
        2 => Alu::Sub,
        3 => Alu::Add,
        5 => Alu::Eor,
        6 => Alu::Cmp,
        _ => return reject(Reason::Unassigned),
    };
    if code == 60 && matches!(operation, Alu::Or | Alu::And | Alu::Eor) {
        require(width != Size::Long)?;
        let status = if width == Size::Byte {
            Status::Ccr
        } else {
            Status::Sr
        };
        return Ok(Op::LogicStatus(operation, status, input.immediate(width)?));
    }
    require(data_alterable(code) || (operation == Alu::Cmp && pc_relative(code)))?;
    let value = input.immediate(width)?;
    Ok(Op::Alu(
        operation,
        width,
        Ea::Immediate(value),
        ea(input, width, code)?,
    ))
}

fn movec(input: &mut Cursor, opcode: i64) -> Res<Op> {
    let ext = input.word()?;
    let code = ext & 0xfff;
    // Mame_default: only the EC020 control registers are assigned.
    let control = match code {
        0x000 => Control::Sfc,
        0x001 => Control::Dfc,
        0x002 => Control::Cacr,
        0x800 => Control::Usp,
        0x801 => Control::Vbr,
        0x802 => Control::Caar,
        0x803 => Control::Msp,
        0x804 => Control::Isp,
        _ => return reject(Reason::MameDefault(MameDefault::MovecControl(code as u32))),
    };
    let direction = if bit(opcode, 0) {
        ControlMove::ToControl
    } else {
        ControlMove::FromControl
    };
    Ok(Op::Movec(direction, register(ext >> 12), control))
}

fn multiply_divide(input: &mut Cursor, opcode: i64, code: i64) -> Res<Op> {
    require(data(code))?;
    let ext = input.word()?;
    let low = field(ext, 12, 7) as u8;
    let high = (ext & 7) as u8;
    let sign = if bit(ext, 11) {
        Signedness::Signed
    } else {
        Signedness::Unsigned
    };
    let operand = ea(input, Size::Long, code)?;
    let wide = bit(ext, 10);
    if bit(opcode, 6) {
        let dividend = if wide {
            Dividend::Double { high, low }
        } else {
            Dividend::Single(low)
        };
        Ok(Op::DivLong {
            sign,
            operand,
            dividend,
            quotient: low,
            remainder: high,
        })
    } else {
        Ok(Op::MulLong {
            sign,
            operand,
            low,
            high: if wide { Some(high) } else { None },
        })
    }
}

fn movem(input: &mut Cursor, opcode: i64, code: i64) -> Res<Op> {
    let load = bit(opcode, 10);
    let predecrement = code >> 3 == 4;
    let postincrement = code >> 3 == 3;
    require(
        control_alterable(code)
            || (if load {
                pc_relative(code) || postincrement
            } else {
                predecrement
            }),
    )?;
    let width = word_or_long(bit(opcode, 6));
    let mask = input.word()?;
    let regs: Vec<Reg> = (0..16)
        .filter(|&position| bit(mask, position))
        .map(|position| {
            register(if predecrement {
                15 - position as i64
            } else {
                position as i64
            })
        })
        .collect();
    let direction = if load {
        Direction::FromMemory
    } else {
        Direction::ToMemory
    };
    Ok(Op::Movem(direction, width, regs, ea(input, width, code)?))
}

fn system_group(input: &mut Cursor, opcode: i64) -> Res<Op> {
    let code = opcode & 63;
    let reg = (code & 7) as u8;
    let upper_reg = field(opcode, 9, 7) as u8;
    let is = |mask: i64, value: i64| opcode & mask == value;
    match opcode {
        0x4afc => return reject(Reason::IllegalOpcode),
        0x4e70 => return Ok(Op::Reset),
        0x4e71 => return Ok(Op::Nop),
        0x4e72 => return Ok(Op::Stop(input.word()?)),
        0x4e73 => return Ok(Op::Rte),
        0x4e74 => return Ok(Op::Rtd(input.signed_word()?)),
        0x4e75 => return Ok(Op::Rts),
        0x4e76 => return Ok(Op::Trapv),
        0x4e77 => return Ok(Op::Rtr),
        0x4e7a | 0x4e7b => return movec(input, opcode),
        _ => {}
    }
    if is(0xfff0, 0x4e40) {
        return Ok(Op::Trap((opcode & 15) as u8));
    }
    if is(0xfff8, 0x4808) {
        return Ok(Op::Link(reg, input.signed_long()?));
    }
    if is(0xfff8, 0x4e50) {
        return Ok(Op::Link(reg, input.signed_word()?));
    }
    if is(0xfff8, 0x4e58) {
        return Ok(Op::Unlk(reg));
    }
    if is(0xfff0, 0x4e60) {
        let direction = if bit(opcode, 3) {
            ControlMove::FromControl
        } else {
            ControlMove::ToControl
        };
        return Ok(Op::MoveUsp(direction, reg));
    }
    if is(0xff80, 0x4e80) {
        require(control(code))?;
        let operand = ea(input, Size::Long, code)?;
        return Ok(if bit(opcode, 6) {
            Op::Jmp(operand)
        } else {
            Op::Jsr(operand)
        });
    }
    if is(0xfff8, 0x49c0) {
        return Ok(Op::Ext(Extend::ByteToLong, reg));
    }
    if is(0xf1c0, 0x41c0) {
        require(control(code))?;
        return Ok(Op::Lea(ea(input, Size::Long, code)?, upper_reg));
    }
    if is(0xf1c0, 0x4100) || is(0xf1c0, 0x4180) {
        require(data(code))?;
        let width = if bit(opcode, 7) {
            Size::Word
        } else {
            Size::Long
        };
        return Ok(Op::Chk(width, ea(input, width, code)?, upper_reg));
    }
    if is(0xfff8, 0x4840) {
        return Ok(Op::Swap(reg));
    }
    if is(0xfff8, 0x4848) {
        return reject(Reason::MameDefault(MameDefault::Breakpoint));
    }
    if is(0xffc0, 0x4840) {
        require(control(code))?;
        return Ok(Op::Pea(ea(input, Size::Long, code)?));
    }
    if is(0xfff8, 0x4880) {
        return Ok(Op::Ext(Extend::ByteToWord, reg));
    }
    if is(0xfff8, 0x48c0) {
        return Ok(Op::Ext(Extend::WordToLong, reg));
    }
    if is(0xfb80, 0x4880) {
        return movem(input, opcode, code);
    }
    if is(0xff80, 0x4c00) {
        return multiply_divide(input, opcode, code);
    }
    if is(0xffc0, 0x4800) || is(0xffc0, 0x4ac0) {
        require(data_alterable(code))?;
        let operation = if bit(opcode, 9) {
            Unary::Tas
        } else {
            Unary::Nbcd
        };
        return Ok(Op::Unary(
            operation,
            Size::Byte,
            ea(input, Size::Byte, code)?,
        ));
    }
    require(!bit(opcode, 8))?;
    let group = field(opcode, 9, 7);
    let opmode = field(opcode, 6, 3);
    if opmode == 3 {
        require(group <= 3)?;
        let status = if group == 0 || group == 3 {
            Status::Sr
        } else {
            Status::Ccr
        };
        if group < 2 {
            require(data_alterable(code))?;
            Ok(Op::FromStatus(status, ea(input, Size::Word, code)?))
        } else {
            require(data(code))?;
            Ok(Op::ToStatus(status, ea(input, Size::Word, code)?))
        }
    } else {
        let operation = match group {
            0 => Unary::Negx,
            1 => Unary::Clr,
            2 => Unary::Neg,
            3 => Unary::Not,
            5 => Unary::Tst,
            _ => return reject(Reason::Unassigned),
        };
        let width = size(opmode)?;
        require(if operation == Unary::Tst {
            data(code) || (width != Size::Byte && address_register(code))
        } else {
            data_alterable(code)
        })?;
        Ok(Op::Unary(operation, width, ea(input, width, code)?))
    }
}

fn quick_group(input: &mut Cursor, opcode: i64) -> Res<Op> {
    let code = opcode & 63;
    let opmode = field(opcode, 6, 3);
    if opmode == 3 {
        let cond = condition(field(opcode, 8, 15));
        if address_register(code) {
            let base = input.position();
            let disp = input.signed_word()?;
            return Ok(Op::Dbcc(cond, (code & 7) as u8, address(base + disp)));
        }
        if (58..=60).contains(&code) {
            let operand = match code {
                58 => Some((Size::Word, input.word()?)),
                59 => Some((Size::Long, input.long()?)),
                _ => None,
            };
            return Ok(Op::Trapcc(cond, operand));
        }
        require(data_alterable(code))?;
        return Ok(Op::Scc(cond, ea(input, Size::Byte, code)?));
    }
    let width = size(opmode)?;
    let value = nonzero_quick(field(opcode, 9, 7));
    let subtract = bit(opcode, 8);
    if address_register(code) {
        require(width != Size::Byte)?;
        let reg = (code & 7) as u8;
        return Ok(if subtract {
            Op::Suba(width, Ea::Immediate(value), reg)
        } else {
            Op::Adda(width, Ea::Immediate(value), reg)
        });
    }
    require(data_alterable(code))?;
    let operation = if subtract { Alu::Sub } else { Alu::Add };
    Ok(Op::Alu(
        operation,
        width,
        Ea::Immediate(value),
        ea(input, width, code)?,
    ))
}

fn branch(input: &mut Cursor, opcode: i64) -> Res<Op> {
    let base = input.position();
    let disp = match opcode & 255 {
        0 => input.signed_word()?,
        255 => input.signed_long()?,
        byte => signed_byte(byte),
    };
    let target = address(base + disp);
    Ok(match field(opcode, 8, 15) {
        0 => Op::Bra(target),
        1 => Op::Bsr(target),
        cond => Op::Bcc(condition(cond), target),
    })
}

fn arithmetic_group(input: &mut Cursor, opcode: i64, group: i64) -> Res<Op> {
    let code = opcode & 63;
    let src = code & 7;
    let dst = field(opcode, 9, 7);
    let mode = field(opcode, 6, 7);
    let is = |mask: i64, value: i64| opcode & mask == value;
    let operands = || pair(bit(opcode, 3), src, dst);
    let data_reg = Ea::Register(Reg::D(dst as u8));
    if is(0xf1f0, 0x8100) {
        let (src, dst) = operands();
        Ok(Op::Sbcd(src, dst))
    } else if is(0xf1f0, 0x8140) {
        let (src, dst) = operands();
        Ok(Op::Pack(src, dst, input.signed_word()?))
    } else if is(0xf1f0, 0x8180) {
        let (src, dst) = operands();
        Ok(Op::Unpk(src, dst, input.signed_word()?))
    } else if is(0xf1f0, 0xc100) {
        let (src, dst) = operands();
        Ok(Op::Abcd(src, dst))
    } else if is(0xf1f8, 0xc140) {
        Ok(Op::Exg(Reg::D(dst as u8), Reg::D(src as u8)))
    } else if is(0xf1f8, 0xc148) {
        Ok(Op::Exg(Reg::A(dst as u8), Reg::A(src as u8)))
    } else if is(0xf1f8, 0xc188) {
        Ok(Op::Exg(Reg::D(dst as u8), Reg::A(src as u8)))
    } else if mode == 3 || mode == 7 {
        let width = word_or_long(mode == 7);
        match group {
            8 | 12 => {
                require(data(code))?;
                let sign = if mode == 7 {
                    Signedness::Signed
                } else {
                    Signedness::Unsigned
                };
                let operand = ea(input, Size::Word, code)?;
                Ok(if group == 8 {
                    Op::DivWord(sign, operand, dst as u8)
                } else {
                    Op::MulWord(sign, operand, dst as u8)
                })
            }
            _ => {
                require(any_ea(code))?;
                let operand = ea(input, width, code)?;
                Ok(match group {
                    9 => Op::Suba(width, operand, dst as u8),
                    11 => Op::Cmpa(width, operand, dst as u8),
                    _ => Op::Adda(width, operand, dst as u8),
                })
            }
        }
    } else {
        let width = size(mode & 3)?;
        let operation = match group {
            8 => Alu::Or,
            9 => Alu::Sub,
            11 => {
                if mode < 4 {
                    Alu::Cmp
                } else {
                    Alu::Eor
                }
            }
            12 => Alu::And,
            _ => Alu::Add,
        };
        if mode < 4 {
            require(
                data(code)
                    || (width != Size::Byte
                        && address_register(code)
                        && matches!(operation, Alu::Add | Alu::Sub | Alu::Cmp)),
            )?;
            Ok(Op::Alu(operation, width, ea(input, width, code)?, data_reg))
        } else if (group == 9 || group == 13) && code < 16 {
            let (src, dst) = operands();
            Ok(if group == 9 {
                Op::Subx(width, src, dst)
            } else {
                Op::Addx(width, src, dst)
            })
        } else if group == 11 && address_register(code) {
            Ok(Op::Alu(
                Alu::Cmp,
                width,
                Ea::Postinc(src as u8),
                Ea::Postinc(dst as u8),
            ))
        } else {
            require(memory_alterable(code) || (group == 11 && data_register(code)))?;
            Ok(Op::Alu(operation, width, data_reg, ea(input, width, code)?))
        }
    }
}

fn shift(code: i64) -> Shift {
    match code {
        0 => Shift::Asr,
        1 => Shift::Asl,
        2 => Shift::Lsr,
        3 => Shift::Lsl,
        4 => Shift::Roxr,
        5 => Shift::Roxl,
        6 => Shift::Ror,
        _ => Shift::Rol,
    }
}

fn shift_group(input: &mut Cursor, opcode: i64) -> Res<Op> {
    let code = opcode & 63;
    let opmode = field(opcode, 6, 3);
    let upper = field(opcode, 9, 7);
    if opmode != 3 {
        let operation = shift((field(opcode, 3, 3) << 1) | field(opcode, 8, 1));
        let count = if bit(opcode, 5) {
            Count::DataRegister(upper as u8)
        } else {
            Count::Constant(nonzero_quick(upper))
        };
        return Ok(Op::Shift(
            operation,
            size(opmode)?,
            count,
            Ea::Register(Reg::D((opcode & 7) as u8)),
        ));
    }
    if !bit(opcode, 11) {
        require(memory_alterable(code))?;
        return Ok(Op::Shift(
            shift(field(opcode, 8, 7)),
            Size::Word,
            Count::Constant(1),
            ea(input, Size::Word, code)?,
        ));
    }
    let selector = field(opcode, 8, 7);
    let readonly = matches!(selector, 0 | 1 | 3 | 5);
    require(data_register(code) || control_alterable(code) || (readonly && pc_relative(code)))?;
    let ext = input.word()?;
    let reg = field(ext, 12, 7) as u8;
    let operation = match selector {
        0 => BitfieldOp::Bftst,
        1 => BitfieldOp::Bfextu(reg),
        2 => BitfieldOp::Bfchg,
        3 => BitfieldOp::Bfexts(reg),
        4 => BitfieldOp::Bfclr,
        5 => BitfieldOp::Bfffo(reg),
        6 => BitfieldOp::Bfset,
        _ => BitfieldOp::Bfins(reg),
    };
    let offset = if bit(ext, 11) {
        Count::DataRegister(field(ext, 6, 7) as u8)
    } else {
        Count::Constant(field(ext, 6, 31))
    };
    let width = if bit(ext, 5) {
        Count::DataRegister((ext & 7) as u8)
    } else {
        Count::Constant(((ext - 1) & 31) + 1)
    };
    Ok(Op::Bitfield {
        operation,
        offset,
        width,
        operand: ea(input, Size::Long, code)?,
    })
}

fn primary(input: &mut Cursor, opcode: i64) -> Res<Op> {
    match opcode >> 12 {
        0 => immediate_group(input, opcode),
        1 => move_op(input, opcode, Size::Byte),
        2 => move_op(input, opcode, Size::Long),
        3 => move_op(input, opcode, Size::Word),
        4 => system_group(input, opcode),
        5 => quick_group(input, opcode),
        6 => branch(input, opcode),
        7 => {
            require(!bit(opcode, 8))?;
            Ok(Op::Moveq(signed_byte(opcode), field(opcode, 9, 7) as u8))
        }
        10 => reject_vector(10, Reason::ALine),
        14 => shift_group(input, opcode),
        15 => reject_vector(11, Reason::MameDefault(MameDefault::FLine)),
        group => arithmetic_group(input, opcode, group),
    }
}

fn decode(input: &mut Cursor) -> Res<Op> {
    let opcode = input.word()?;
    primary(input, opcode)
}

/// Decode one instruction. Length on rejection is the number of bytes fetched.
/// MOVEC validation describes supervisor-mode decoding.
pub fn at(image: &Image, pc: Pc) -> Decoded {
    let remaining = pc
        .checked_sub(image.base)
        .and_then(|offset| image.bytes.get(offset as usize..))
        .unwrap_or_default();
    let mut input = Cursor {
        remaining,
        pc: i64::from(pc),
        length: 0,
    };
    match decode(&mut input) {
        Ok(op) => Decoded::Insn(Insn {
            pc,
            length: input.length as u32,
            op,
        }),
        Err(Reject { vector, reason }) => Decoded::Illegal(Illegal {
            vector,
            reason,
            length: input.length as u32,
        }),
    }
}

/// The entry-time exception, if any, with the current privilege applied.
/// Privilege applies before MOVEC's extension validation.
pub fn exception_vector(supervisor: bool, decoded: &Decoded) -> Option<u32> {
    match decoded {
        Decoded::Illegal(Illegal {
            reason: Reason::MameDefault(MameDefault::MovecControl(_)),
            ..
        }) if !supervisor => Some(8),
        Decoded::Illegal(illegal) => Some(illegal.vector),
        Decoded::Insn(Insn { op, .. }) if !supervisor && privileged(op) => Some(8),
        Decoded::Insn(_) => None,
    }
}
