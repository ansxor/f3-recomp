//! Shifts, rotates, bit operations, bitfields and Scc.

use super::ops::{Ctx, Res, address, advance, bin, d, int, place, read, read_place, temp, write};
use crate::analyse::helper::Helper;
use crate::analyse::sem::{self, BinOp, Expr, Sem, Stmt, Width};
use crate::m68k::insn::{BitOp, BitfieldOp, Cond, Count, Ea, Op, Reg, Shift};

fn count_value(count: Count) -> Expr {
    match count {
        Count::Constant(value) => int(value),
        Count::DataRegister(reg) => d(reg),
    }
}

fn shift(ctx: Ctx, operation: Shift, width: Width, count: Count, ea: &Ea) -> Res<Sem> {
    let (mut stmts, dst, finish) = place(width, 1, ea)?;
    let nonzero_count = match count {
        Count::Constant(value) => value & 63 != 0,
        Count::DataRegister(_) => false,
    };
    stmts.push(read_place(width, 0, &dst));
    stmts.push(Stmt::Helper(Helper::Shift {
        operation,
        value: temp(0),
        count: count_value(count),
        bytes: int(sem::bytes(width)),
        nonzero_count,
        result: 2,
    }));
    stmts.push(write(width, &dst, temp(2)));
    stmts.extend(finish);
    Ok(advance(ctx, stmts))
}

fn bit(ctx: Ctx, operation: BitOp, count: Count, ea: &Ea) -> Res<Sem> {
    let width = match ea {
        Ea::Register(Reg::D(_)) => Width::Long,
        _ => Width::Byte,
    };
    let bit = count_value(count);
    let test = Stmt::Helper(Helper::Btst {
        value: temp(0),
        bit: bit.clone(),
        bytes: int(sem::bytes(width)),
    });
    let bit_mask = bin(
        BinOp::Shl,
        int(1),
        bin(BinOp::And, bit, int(8 * sem::bytes(width) - 1)),
    );
    let update = match operation {
        BitOp::Btst => None,
        BitOp::Bchg => Some(bin(BinOp::Xor, temp(0), bit_mask)),
        BitOp::Bclr => Some(bin(
            BinOp::And,
            temp(0),
            bin(BinOp::Xor, bit_mask, int(sem::mask(width))),
        )),
        BitOp::Bset => Some(bin(BinOp::Or, temp(0), bit_mask)),
    };
    match update {
        None => {
            let mut stmts = read(width, 0, ea)?;
            stmts.push(test);
            Ok(advance(ctx, stmts))
        }
        Some(value) => {
            let (mut stmts, dst, finish) = place(width, 1, ea)?;
            stmts.push(read_place(width, 0, &dst));
            stmts.push(test);
            stmts.push(write(width, &dst, value));
            stmts.extend(finish);
            Ok(advance(ctx, stmts))
        }
    }
}

fn bitfield(
    ctx: Ctx,
    operation: BitfieldOp,
    offset: Count,
    width: Count,
    operand: &Ea,
) -> Res<Sem> {
    let (operation, result_reg) = match operation {
        BitfieldOp::Bftst => (0, 0),
        BitfieldOp::Bfextu(reg) => (1, reg),
        BitfieldOp::Bfchg => (2, 0),
        BitfieldOp::Bfexts(reg) => (3, reg),
        BitfieldOp::Bfclr => (4, 0),
        BitfieldOp::Bfffo(reg) => (5, reg),
        BitfieldOp::Bfset => (6, 0),
        BitfieldOp::Bfins(reg) => (7, reg),
    };
    let (mut stmts, memory, location) = match operand {
        Ea::Register(Reg::D(reg)) => (vec![], 0, int(*reg)),
        ea => {
            let (setup, location) = address(1, ea)?;
            (setup, 1, location)
        }
    };
    stmts.push(Stmt::Helper(Helper::Bitfield {
        operation: int(operation),
        memory: int(memory),
        location,
        offset: count_value(offset),
        width: count_value(width),
        result_reg: int(result_reg),
    }));
    Ok(advance(ctx, stmts))
}

fn scc(ctx: Ctx, condition: Cond, ea: &Ea) -> Res<Sem> {
    let (mut stmts, dst, finish) = place(Width::Byte, 1, ea)?;
    let value = match condition {
        Cond::T => int(0xff),
        Cond::F => int(0),
        _ => bin(BinOp::Mul, Expr::Cond(condition), int(0xff)),
    };
    stmts.push(write(Width::Byte, &dst, value));
    stmts.extend(finish);
    Ok(advance(ctx, stmts))
}

pub fn of_op(ctx: Ctx, op: &Op) -> Res<Option<Sem>> {
    Ok(Some(match op {
        Op::Shift(operation, width, count, ea) => shift(ctx, *operation, *width, *count, ea)?,
        Op::Bit(operation, count, ea) => bit(ctx, *operation, *count, ea)?,
        Op::Bitfield {
            operation,
            offset,
            width,
            operand,
        } => bitfield(ctx, *operation, *offset, *width, operand)?,
        Op::Scc(condition, ea) => scc(ctx, *condition, ea)?,
        _ => return Ok(None),
    }))
}
