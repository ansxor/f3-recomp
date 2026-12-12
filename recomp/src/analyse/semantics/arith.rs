//! Multiply, divide, decimal arithmetic, PACK/UNPK, CAS, CHK and bounds checks.

use super::ops::{
    Ctx, Res, a, address, advance, bin, d, int, narrow, place, read, read_place, temp, trap, write,
};
use crate::analyse::helper::Helper;
use crate::analyse::sem::{self, Arithmetic, BinOp, Expr, Producer, Register, Sem, Stmt, Width};
use crate::base::ccr::Flag;
use crate::m68k::insn::{
    Bounds, CasOperand, CasRegisters, Dividend, Ea, Op, Reg, Signedness, Unary,
};

fn bits(value: Expr, mask: i64) -> Expr {
    bin(BinOp::And, value, int(mask))
}

fn add(left: Expr, right: Expr) -> Expr {
    bin(BinOp::Add, left, right)
}

fn sub(left: Expr, right: Expr) -> Expr {
    bin(BinOp::Sub, left, right)
}

fn either(left: Expr, right: Expr) -> Expr {
    bin(BinOp::Or, left, right)
}

fn eq(left: Expr, right: Expr) -> Expr {
    bin(BinOp::Eq, left, right)
}

fn zero(value: Expr) -> Expr {
    eq(value, int(0))
}

fn negative(value: Expr) -> Expr {
    bits(value, 0x8000_0000)
}

fn signed_less(left: Expr, right: Expr) -> Expr {
    let bias = |value: Expr| bin(BinOp::Xor, value, int(0x8000_0000_i64));
    bin(BinOp::Lt, bias(left), bias(right))
}

fn sign_extend(width: Width, value: Expr) -> Expr {
    match width {
        Width::Long => value,
        Width::Byte | Width::Word => Expr::sext(width, value),
    }
}

fn multiply_word(sign: Signedness, operand: &Ea, dst: u8) -> Res<Vec<Stmt>> {
    let extend = |value: Expr| match sign {
        Signedness::Signed => sign_extend(Width::Word, value),
        Signedness::Unsigned => narrow(Width::Word, value),
    };
    let mut stmts = read(Width::Word, 0, operand)?;
    stmts.push(Stmt::Let(
        2,
        bin(BinOp::Mul, extend(temp(0)), extend(d(dst))),
    ));
    stmts.push(Stmt::SetReg(Register::D(dst), Width::Long, temp(2)));
    stmts.push(Stmt::Flags(Producer::Logic {
        result: temp(2),
        width: Width::Long,
    }));
    Ok(stmts)
}

const NO_HIGH_REGISTER: i64 = 8;

fn signed_argument(sign: Signedness) -> Expr {
    match sign {
        Signedness::Signed => int(1),
        Signedness::Unsigned => int(0),
    }
}

fn multiply_long(sign: Signedness, operand: &Ea, low: u8, high: Option<u8>) -> Res<Vec<Stmt>> {
    let high = high.map_or(NO_HIGH_REGISTER, i64::from);
    let mut stmts = read(Width::Long, 0, operand)?;
    stmts.push(Stmt::Helper(Helper::MulLong {
        signed: signed_argument(sign),
        src: temp(0),
        low: int(low),
        high: int(high),
    }));
    Ok(stmts)
}

fn divide(ctx: Ctx, width: Width, operand: &Ea, operation: Helper<Expr>) -> Res<Vec<Stmt>> {
    let mut stmts = read(width, 0, operand)?;
    stmts.push(Stmt::If(
        zero(temp(0)),
        vec![Stmt::SetFlags(vec![(Flag::C, int(0))]), trap(5, ctx.next)],
        vec![Stmt::Helper(operation)],
    ));
    Ok(stmts)
}

fn read_modify_write(
    width: Width,
    operand: &Ea,
    update: impl FnOnce(&super::ops::Place, Expr) -> Vec<Stmt>,
) -> Res<Vec<Stmt>> {
    let (mut stmts, dst, finish) = place(width, 1, operand)?;
    stmts.push(read_place(width, 0, &dst));
    stmts.extend(finish);
    stmts.extend(update(&dst, temp(0)));
    Ok(stmts)
}

fn decimal_flags(result: Expr, carry: Expr, unadjusted: Expr) -> Stmt {
    Stmt::SetFlags(vec![
        (Flag::X, carry.clone()),
        (Flag::C, carry),
        (Flag::N, bits(result.clone(), 0x80)),
        (
            Flag::V,
            bits(
                bin(
                    BinOp::And,
                    bin(BinOp::Xor, unadjusted, int(0xff)),
                    result.clone(),
                ),
                0x80,
            ),
        ),
        (Flag::Z, bin(BinOp::And, zero(result), Expr::Flag(Flag::Z))),
    ])
}

fn decimal_pair(operation: BinOp, src: &Ea, dst: &Ea) -> Res<Vec<Stmt>> {
    let (setup, target, finish) = place(Width::Byte, 3, dst)?;
    let low = |value: Expr| bits(value, 0xf);
    let high = |value: Expr| bits(value, 0xf0);
    let adjust = |left: Expr, right: Expr| match operation {
        BinOp::Add => sub(left, right),
        _ => add(left, right),
    };
    let mut stmts = read(Width::Byte, 0, src)?;
    stmts.extend(setup);
    stmts.push(read_place(Width::Byte, 2, &target));
    stmts.extend(finish);
    stmts.extend([
        Stmt::Let(
            4,
            bin(
                operation,
                bin(operation, low(temp(2)), low(temp(0))),
                Expr::Flag(Flag::X),
            ),
        ),
        Stmt::Let(
            5,
            bin(
                operation,
                temp(4),
                bin(BinOp::Mul, bin(BinOp::Lt, int(9), temp(4)), int(6)),
            ),
        ),
        Stmt::Let(
            6,
            add(temp(5), bin(operation, high(temp(2)), high(temp(0)))),
        ),
        Stmt::Let(7, bin(BinOp::Lt, int(0x99), temp(6))),
        Stmt::Let(
            8,
            narrow(
                Width::Byte,
                adjust(temp(6), bin(BinOp::Mul, temp(7), int(0xa0))),
            ),
        ),
        decimal_flags(temp(8), temp(7), temp(4)),
        write(Width::Byte, &target, temp(8)),
    ]);
    Ok(stmts)
}

fn negate_decimal(operand: &Ea) -> Res<Vec<Stmt>> {
    read_modify_write(Width::Byte, operand, |dst, original| {
        vec![
            Stmt::Let(
                2,
                narrow(
                    Width::Byte,
                    sub(sub(int(0x9a), original), Expr::Flag(Flag::X)),
                ),
            ),
            Stmt::If(
                eq(temp(2), int(0x9a)),
                vec![Stmt::SetFlags(vec![
                    (Flag::X, int(0)),
                    (Flag::C, int(0)),
                    (Flag::N, int(1)),
                    (Flag::V, int(0)),
                ])],
                vec![
                    Stmt::Let(
                        3,
                        narrow(
                            Width::Byte,
                            add(
                                temp(2),
                                bin(BinOp::Mul, eq(bits(temp(2), 0xf), int(0xa)), int(6)),
                            ),
                        ),
                    ),
                    decimal_flags(temp(3), int(1), temp(2)),
                    write(Width::Byte, dst, temp(3)),
                ],
            ),
        ]
    })
}

fn pack(src: &Ea, dst: &Ea, adjustment: i64) -> Res<Vec<Stmt>> {
    let (mut stmts, unpacked) = match src {
        Ea::Predec(_) => {
            let mut stmts = read(Width::Byte, 0, src)?;
            stmts.extend(read(Width::Byte, 2, src)?);
            (stmts, either(bin(BinOp::Shl, temp(0), int(8)), temp(2)))
        }
        _ => (read(Width::Word, 0, src)?, temp(0)),
    };
    let (target_setup, target, finish) = place(Width::Byte, 4, dst)?;
    stmts.push(Stmt::Let(5, add(unpacked, int(adjustment))));
    stmts.extend(target_setup);
    stmts.push(write(
        Width::Byte,
        &target,
        either(
            bits(bin(BinOp::Shr, temp(5), int(4)), 0xf0),
            bits(temp(5), 0xf),
        ),
    ));
    stmts.extend(finish);
    Ok(stmts)
}

fn unpack(src: &Ea, dst: &Ea, adjustment: i64) -> Res<Vec<Stmt>> {
    let mut stmts = read(Width::Byte, 0, src)?;
    stmts.push(Stmt::Let(
        2,
        add(
            either(
                bits(bin(BinOp::Shl, temp(0), int(4)), 0xf00),
                bits(temp(0), 0xf),
            ),
            int(adjustment),
        ),
    ));
    let store = |width: Width, slot: i64, value: Expr| -> Res<Vec<Stmt>> {
        let (mut stmts, target, finish) = place(width, slot, dst)?;
        stmts.push(write(width, &target, value));
        stmts.extend(finish);
        Ok(stmts)
    };
    match dst {
        Ea::Predec(_) => {
            stmts.extend(store(Width::Byte, 3, bin(BinOp::Shr, temp(2), int(8)))?);
            stmts.extend(store(Width::Byte, 4, temp(2))?);
        }
        _ => stmts.extend(store(Width::Word, 3, temp(2))?),
    }
    Ok(stmts)
}

fn comparison(width: Width, src: Expr, dst: Expr, result: i64) -> Vec<Stmt> {
    vec![
        Stmt::Let(result, narrow(width, sub(dst.clone(), src.clone()))),
        Stmt::Flags(Producer::Cmp(Arithmetic {
            src,
            dst,
            result: temp(result),
            width,
        })),
    ]
}

fn compare_and_swap(width: Width, regs: CasRegisters, operand: &Ea) -> Res<Vec<Stmt>> {
    let CasRegisters { compare, update } = regs;
    let (mut stmts, target, finish) = place(width, 1, operand)?;
    stmts.extend(finish);
    stmts.push(read_place(width, 0, &target));
    stmts.push(Stmt::Let(2, narrow(width, d(compare))));
    stmts.extend(comparison(width, temp(2), temp(0), 3));
    stmts.push(Stmt::If(
        zero(temp(3)),
        vec![write(width, &target, d(update))],
        vec![Stmt::SetReg(Register::D(compare), width, temp(0))],
    ));
    Ok(stmts)
}

fn register_value(reg: Reg) -> Expr {
    match reg {
        Reg::D(reg) => d(reg),
        Reg::A(reg) => a(reg),
    }
}

fn compare_and_swap_pair(width: Width, first: CasOperand, second: CasOperand) -> Vec<Stmt> {
    let read_operand = |slot: i64, operand: &CasOperand| {
        vec![
            Stmt::Let(slot, register_value(operand.address)),
            Stmt::Load(slot + 1, width, temp(slot)),
            Stmt::Let(slot + 2, narrow(width, d(operand.registers.compare))),
        ]
    };
    let restore = |slot: i64, operand: &CasOperand| {
        // The pinned core sign-extends CAS2.W loads addressed through An.
        let (width, value) = match (width, operand.address) {
            (Width::Word, Reg::A(_)) => (Width::Long, Expr::sext(Width::Word, temp(slot))),
            _ => (width, temp(slot)),
        };
        Stmt::SetReg(Register::D(operand.registers.compare), width, value)
    };
    // A failed CAS2 with aliased compare registers returns the first operand.
    let failed = if first.registers.compare == second.registers.compare {
        vec![restore(1, &first)]
    } else {
        vec![restore(1, &first), restore(5, &second)]
    };
    let mut stmts = read_operand(0, &first);
    stmts.extend(read_operand(4, &second));
    stmts.extend(comparison(width, temp(2), temp(1), 3));
    let mut second_stage = comparison(width, temp(6), temp(5), 7);
    second_stage.push(Stmt::If(
        zero(temp(7)),
        vec![
            Stmt::Store(width, temp(0), d(first.registers.update)),
            Stmt::Store(width, temp(4), d(second.registers.update)),
        ],
        failed.clone(),
    ));
    stmts.push(Stmt::If(zero(temp(3)), second_stage, failed));
    stmts
}

fn check(ctx: Ctx, width: Width, operand: &Ea, reg: u8) -> Res<Vec<Stmt>> {
    let value = temp(2);
    let mut stmts = read(width, 0, operand)?;
    stmts.push(Stmt::Let(2, sign_extend(width, d(reg))));
    stmts.push(Stmt::SetFlags(vec![
        (Flag::Z, zero(value.clone())),
        (Flag::V, int(0)),
        (Flag::C, int(0)),
    ]));
    stmts.push(Stmt::If(
        either(
            negative(value.clone()),
            signed_less(sign_extend(width, temp(0)), value.clone()),
        ),
        vec![
            Stmt::SetFlags(vec![(Flag::N, negative(value))]),
            trap(6, ctx.next),
        ],
        vec![],
    ));
    Ok(stmts)
}

fn bounds(ctx: Ctx, kind: Bounds, width: Width, operand: &Ea, reg: Reg) -> Res<Vec<Stmt>> {
    let (mut stmts, addr) = address(0, operand)?;
    let value = match reg {
        Reg::D(_) => sign_extend(width, register_value(reg)),
        Reg::A(_) => register_value(reg),
    };
    let lower = sign_extend(width, temp(2));
    let upper = sign_extend(width, temp(3));
    let below = signed_less(temp(1), lower.clone());
    let above = signed_less(upper.clone(), temp(1));
    // Reversed limits describe a range that wraps around the signed endpoints.
    let reversed = signed_less(upper.clone(), lower.clone());
    let outside = either(
        bin(BinOp::And, below.clone(), above.clone()),
        bin(BinOp::And, zero(reversed), either(below, above)),
    );
    stmts.extend([
        Stmt::Let(0, addr),
        Stmt::Let(1, value),
        Stmt::Load(2, width, temp(0)),
        Stmt::Load(3, width, add(temp(0), int(sem::bytes(width)))),
        Stmt::Let(4, outside),
        Stmt::SetFlags(vec![
            (Flag::Z, either(eq(temp(1), lower), eq(temp(1), upper))),
            (Flag::C, temp(4)),
        ]),
    ]);
    if kind == Bounds::Check {
        stmts.push(Stmt::If(temp(4), vec![trap(6, ctx.next)], vec![]));
    }
    Ok(stmts)
}

pub fn of_op(ctx: Ctx, op: &Op) -> Res<Option<Sem>> {
    Ok(Some(match op {
        Op::MulWord(sign, src, dst) => advance(ctx, multiply_word(*sign, src, *dst)?),
        Op::MulLong {
            sign,
            operand,
            low,
            high,
        } => advance(ctx, multiply_long(*sign, operand, *low, *high)?),
        Op::DivWord(sign, operand, dst) => advance(
            ctx,
            divide(
                ctx,
                Width::Word,
                operand,
                Helper::DivWord {
                    signed: signed_argument(*sign),
                    src: temp(0),
                    dst: int(*dst),
                },
            )?,
        ),
        Op::DivLong {
            sign,
            operand,
            dividend,
            quotient,
            remainder,
        } => {
            let high = match dividend {
                Dividend::Single(_) => NO_HIGH_REGISTER,
                Dividend::Double { high, .. } => i64::from(*high),
            };
            advance(
                ctx,
                divide(
                    ctx,
                    Width::Long,
                    operand,
                    Helper::DivLong {
                        signed: signed_argument(*sign),
                        src: temp(0),
                        high: int(high),
                        quotient: int(*quotient),
                        remainder: int(*remainder),
                    },
                )?,
            )
        }
        Op::Abcd(src, dst) => advance(ctx, decimal_pair(BinOp::Add, src, dst)?),
        Op::Sbcd(src, dst) => advance(ctx, decimal_pair(BinOp::Sub, src, dst)?),
        Op::Unary(Unary::Nbcd, Width::Byte, operand) => advance(ctx, negate_decimal(operand)?),
        Op::Unary(Unary::Tas, Width::Byte, operand) => advance(
            ctx,
            read_modify_write(Width::Byte, operand, |dst, result| {
                vec![
                    Stmt::Flags(Producer::Logic {
                        result: result.clone(),
                        width: Width::Byte,
                    }),
                    write(Width::Byte, dst, either(result, int(0x80))),
                ]
            })?,
        ),
        Op::Pack(src, dst, adjustment) => advance(ctx, pack(src, dst, *adjustment)?),
        Op::Unpk(src, dst, adjustment) => advance(ctx, unpack(src, dst, *adjustment)?),
        Op::Cas(width, regs, operand) => advance(ctx, compare_and_swap(*width, *regs, operand)?),
        Op::Cas2(width, first, second) => {
            advance(ctx, compare_and_swap_pair(*width, *first, *second))
        }
        Op::Chk(width, operand, reg) => advance(ctx, check(ctx, *width, operand, *reg)?),
        Op::Bounds(kind, width, operand, reg) => {
            advance(ctx, bounds(ctx, *kind, *width, operand, *reg)?)
        }
        _ => return Ok(None),
    }))
}
