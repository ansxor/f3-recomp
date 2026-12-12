//! Family b: ADD/SUB/CMP/AND/OR/EOR/NEG/NOT/CLR/TST/EXT/SWAP, quick and
//! immediate forms, ADDX/SUBX/NEGX.

use super::ops::{Ctx, Res, a, advance, bin, d, int, narrow, place, read, read_place, temp, write};
use crate::analyse::sem::{self, Arithmetic, BinOp, Expr, Producer, Register, Sem, Stmt, Width};
use crate::base::ccr::Flag;
use crate::m68k::insn::{Alu, Ea, Extend, Op, Unary};

fn alu(operation: Alu, width: Width, src: &Ea, dst: &Ea) -> Res<Vec<Stmt>> {
    let (setup, dest, finish) = place(width, 3, dst)?;
    let op = match operation {
        Alu::Add => BinOp::Add,
        Alu::Sub | Alu::Cmp => BinOp::Sub,
        Alu::And => BinOp::And,
        Alu::Or => BinOp::Or,
        Alu::Eor => BinOp::Xor,
    };
    let (src_value, dst_value, result) = (temp(0), temp(2), temp(4));
    let arithmetic = Arithmetic {
        src: src_value.clone(),
        dst: dst_value.clone(),
        result: result.clone(),
        width,
    };
    let flags = match operation {
        Alu::Add => Producer::Add(arithmetic),
        Alu::Sub => Producer::Sub(arithmetic),
        Alu::Cmp => Producer::Cmp(arithmetic),
        Alu::And | Alu::Or | Alu::Eor => Producer::Logic {
            result: result.clone(),
            width,
        },
    };
    // CMPM can use the same address register for both postincrements.
    let mut stmts = read(width, 0, src)?;
    stmts.extend(setup);
    stmts.push(read_place(width, 2, &dest));
    stmts.push(Stmt::Let(4, narrow(width, bin(op, dst_value, src_value))));
    if operation != Alu::Cmp {
        stmts.push(write(width, &dest, result));
    }
    stmts.extend(finish);
    stmts.push(Stmt::Flags(flags));
    Ok(stmts)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AddressOp {
    Add,
    Sub,
    Cmp,
}

fn address_alu(operation: AddressOp, width: Width, src: &Ea, reg: u8) -> Res<Vec<Stmt>> {
    let source = match width {
        Width::Word => Expr::sext(Width::Word, temp(0)),
        Width::Byte | Width::Long => temp(0),
    };
    let dst = a(reg);
    // Source auto-update takes effect before reading the destination register.
    let mut stmts = read(width, 0, src)?;
    match operation {
        AddressOp::Add => {
            stmts.push(Stmt::SetReg(
                Register::A(reg),
                Width::Long,
                bin(BinOp::Add, dst, source),
            ));
        }
        AddressOp::Sub => {
            stmts.push(Stmt::SetReg(
                Register::A(reg),
                Width::Long,
                bin(BinOp::Sub, dst, source),
            ));
        }
        AddressOp::Cmp => {
            stmts.push(Stmt::Let(2, source));
            stmts.push(Stmt::Let(3, bin(BinOp::Sub, dst.clone(), temp(2))));
            stmts.push(Stmt::Flags(Producer::Cmp(Arithmetic {
                src: temp(2),
                dst,
                result: temp(3),
                width: Width::Long,
            })));
        }
    }
    Ok(stmts)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Carry {
    Add,
    Sub,
}

/// Split the operation into two width-limited steps so carry and borrow also
/// work at long width without a wider intermediate.
pub fn with_extend(
    operation: Carry,
    width: Width,
    src: Expr,
    dst: Expr,
    store: impl FnOnce(Expr) -> Vec<Stmt>,
) -> Vec<Stmt> {
    let (intermediate, result) = (temp(4), temp(5));
    let (op, carry, overflow) = match operation {
        Carry::Add => (
            BinOp::Add,
            bin(
                BinOp::Or,
                bin(BinOp::Lt, intermediate.clone(), src.clone()),
                bin(BinOp::Lt, result.clone(), intermediate.clone()),
            ),
            bin(
                BinOp::And,
                bin(BinOp::Xor, src.clone(), result.clone()),
                bin(BinOp::Xor, dst.clone(), result.clone()),
            ),
        ),
        Carry::Sub => (
            BinOp::Sub,
            bin(
                BinOp::Or,
                bin(BinOp::Lt, dst.clone(), src.clone()),
                bin(BinOp::Lt, intermediate.clone(), result.clone()),
            ),
            bin(
                BinOp::And,
                bin(BinOp::Xor, dst.clone(), src.clone()),
                bin(BinOp::Xor, dst.clone(), result.clone()),
            ),
        ),
    };
    let negative = |value: Expr| {
        bin(
            BinOp::Ne,
            bin(BinOp::And, value, int(sem::sign(width))),
            int(0),
        )
    };
    let mut stmts = vec![
        Stmt::Let(4, narrow(width, bin(op, dst, src))),
        Stmt::Let(5, narrow(width, bin(op, intermediate, Expr::Flag(Flag::X)))),
    ];
    stmts.extend(store(result.clone()));
    // A zero result preserves Z across a multi-precision operation.
    stmts.push(Stmt::SetFlags(vec![
        (Flag::X, carry.clone()),
        (Flag::C, carry),
        (Flag::V, negative(overflow)),
        (Flag::N, negative(result.clone())),
        (
            Flag::Z,
            bin(
                BinOp::And,
                Expr::Flag(Flag::Z),
                bin(BinOp::Eq, result, int(0)),
            ),
        ),
    ]));
    stmts
}

fn extended_alu(operation: Carry, width: Width, src: &Ea, dst: &Ea) -> Res<Vec<Stmt>> {
    let (setup, dest, finish) = place(width, 3, dst)?;
    let mut stmts = read(width, 0, src)?;
    stmts.extend(setup);
    stmts.push(read_place(width, 2, &dest));
    stmts.extend(with_extend(operation, width, temp(0), temp(2), |result| {
        let mut stmts = vec![write(width, &dest, result)];
        stmts.extend(finish);
        stmts
    }));
    Ok(stmts)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Modify {
    Clr,
    Not,
    Neg,
    Negx,
}

fn modify(operation: Modify, width: Width, operand: &Ea) -> Res<Vec<Stmt>> {
    let (mut stmts, dest, finish) = place(width, 1, operand)?;
    let (src, result) = (temp(0), temp(2));
    let store = |value: Expr| {
        let mut stmts = vec![write(width, &dest, value)];
        stmts.extend(finish.iter().cloned());
        stmts
    };
    let compute = |value: Expr, flags: Producer| {
        let mut stmts = vec![read_place(width, 0, &dest), Stmt::Let(2, value)];
        stmts.extend(store(result.clone()));
        stmts.push(Stmt::Flags(flags));
        stmts
    };
    match operation {
        Modify::Clr => {
            stmts.extend(store(int(0)));
            stmts.push(Stmt::Flags(Producer::Logic {
                result: int(0),
                width,
            }));
        }
        Modify::Not => stmts.extend(compute(
            bin(BinOp::Xor, src, int(sem::mask(width))),
            Producer::Logic {
                result: result.clone(),
                width,
            },
        )),
        Modify::Neg => stmts.extend(compute(
            narrow(width, bin(BinOp::Sub, int(0), src.clone())),
            Producer::Sub(Arithmetic {
                src,
                dst: int(0),
                result: result.clone(),
                width,
            }),
        )),
        Modify::Negx => {
            stmts.push(read_place(width, 0, &dest));
            stmts.extend(with_extend(Carry::Sub, width, src, int(0), store));
        }
    }
    Ok(stmts)
}

fn data_result(width: Width, reg: u8, value: Expr) -> Vec<Stmt> {
    vec![
        Stmt::Let(0, value),
        Stmt::SetReg(Register::D(reg), width, temp(0)),
        Stmt::Flags(Producer::Logic {
            result: temp(0),
            width,
        }),
    ]
}

fn extend(kind: Extend, reg: u8) -> Vec<Stmt> {
    let (src, dst) = match kind {
        Extend::ByteToWord => (Width::Byte, Width::Word),
        Extend::ByteToLong => (Width::Byte, Width::Long),
        Extend::WordToLong => (Width::Word, Width::Long),
    };
    data_result(dst, reg, narrow(dst, Expr::sext(src, d(reg))))
}

fn swap(reg: u8) -> Vec<Stmt> {
    let half = int(16);
    data_result(
        Width::Long,
        reg,
        bin(
            BinOp::Or,
            bin(BinOp::Shl, d(reg), half.clone()),
            bin(BinOp::Shr, d(reg), half),
        ),
    )
}

pub fn of_op(ctx: Ctx, op: &Op) -> Res<Option<Sem>> {
    Ok(Some(match op {
        Op::Alu(operation, width, src, dst) => advance(ctx, alu(*operation, *width, src, dst)?),
        Op::Adda(width, src, reg) => advance(ctx, address_alu(AddressOp::Add, *width, src, *reg)?),
        Op::Suba(width, src, reg) => advance(ctx, address_alu(AddressOp::Sub, *width, src, *reg)?),
        Op::Cmpa(width, src, reg) => advance(ctx, address_alu(AddressOp::Cmp, *width, src, *reg)?),
        Op::Addx(width, src, dst) => advance(ctx, extended_alu(Carry::Add, *width, src, dst)?),
        Op::Subx(width, src, dst) => advance(ctx, extended_alu(Carry::Sub, *width, src, dst)?),
        Op::Unary(Unary::Clr, width, dst) => advance(ctx, modify(Modify::Clr, *width, dst)?),
        Op::Unary(Unary::Not, width, dst) => advance(ctx, modify(Modify::Not, *width, dst)?),
        Op::Unary(Unary::Neg, width, dst) => advance(ctx, modify(Modify::Neg, *width, dst)?),
        Op::Unary(Unary::Negx, width, dst) => advance(ctx, modify(Modify::Negx, *width, dst)?),
        Op::Unary(Unary::Tst, width, src) => {
            let mut stmts = read(*width, 0, src)?;
            stmts.push(Stmt::Flags(Producer::Logic {
                result: temp(0),
                width: *width,
            }));
            advance(ctx, stmts)
        }
        Op::Ext(kind, reg) => advance(ctx, extend(*kind, *reg)),
        Op::Swap(reg) => advance(ctx, swap(*reg)),
        _ => return Ok(None),
    }))
}
