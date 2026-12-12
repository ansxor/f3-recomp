//! Family a: moves, LEA/PEA, MOVEM, MOVEP, EXG, LINK/UNLK.

use super::ops::{
    Ctx, Place, Res, UnsupportedOperand, a, address, advance, bin, d, int, place, read, temp, write,
};
use crate::analyse::sem::{self, BinOp, Expr, Producer, Register, Sem, Stmt, Width};
use crate::m68k::insn::{Direction, Ea, Op, Reg};

fn store_predecrement(width: Width, addr: Expr, value: Expr) -> Stmt {
    match width {
        Width::Long => Stmt::StoreLongLowFirst(addr, value),
        _ => Stmt::Store(width, addr, value),
    }
}

fn mov(width: Width, src: &Ea, dst: &Ea) -> Res<Vec<Stmt>> {
    let mut stmts = read(width, 0, src)?;
    let (setup, dest, finish) = place(width, 2, dst)?;
    let store = match (dst, &dest) {
        (Ea::Predec(_), Place::Memory(addr)) => store_predecrement(width, addr.clone(), temp(0)),
        _ => write(width, &dest, temp(0)),
    };
    // A source auto-update is visible even to a destination using the same An.
    stmts.extend(setup);
    stmts.push(store);
    stmts.extend(finish);
    stmts.push(Stmt::Flags(Producer::Logic {
        result: temp(0),
        width,
    }));
    Ok(stmts)
}

fn register(reg: Reg) -> Register {
    match reg {
        Reg::D(n) => Register::D(n),
        Reg::A(n) => Register::A(n),
    }
}

fn push(value: Expr) -> Vec<Stmt> {
    vec![
        Stmt::SetReg(Register::A(7), Width::Long, bin(BinOp::Sub, a(7), int(4))),
        Stmt::Store(Width::Long, a(7), value),
    ]
}

fn lea(src: &Ea, dst: u8) -> Res<Vec<Stmt>> {
    let (mut stmts, addr) = address(0, src)?;
    stmts.push(Stmt::SetReg(Register::A(dst), Width::Long, addr));
    Ok(stmts)
}

fn pea(src: &Ea) -> Res<Vec<Stmt>> {
    let (mut stmts, addr) = address(0, src)?;
    stmts.push(Stmt::Let(0, addr));
    stmts.extend(push(temp(0)));
    Ok(stmts)
}

fn movem(direction: Direction, width: Width, regs: &[Reg], ea: &Ea) -> Res<Vec<Stmt>> {
    let (mut stmts, base) = match ea {
        Ea::Predec(reg) | Ea::Postinc(reg) => (vec![], a(*reg)),
        _ => address(0, ea)?,
    };
    let stride = sem::bytes(width);
    let offset = |n: i64| bin(BinOp::Add, temp(0), int(n));
    stmts.push(Stmt::Let(0, base));
    // The decoder lists registers in transfer order, including predecrement.
    for (index, reg) in regs.iter().enumerate() {
        let index = index as i64;
        let reg = register(*reg);
        match (direction, ea) {
            (Direction::FromMemory, _) => {
                let slot = index + 1;
                stmts.push(Stmt::Load(slot, width, offset(index * stride)));
                if !matches!(ea, Ea::Postinc(base) if reg == Register::A(*base)) {
                    stmts.push(Stmt::SetReg(
                        reg,
                        Width::Long,
                        Expr::sext(width, temp(slot)),
                    ));
                }
            }
            (Direction::ToMemory, Ea::Predec(base)) => {
                let addr = offset(-((index + 1) * stride));
                // The 68020 stores the original base minus one operand when the
                // base register itself is in the list (Motorola PRM, MOVEM).
                let value = if reg == Register::A(*base) {
                    offset(-stride)
                } else {
                    Expr::Reg(reg)
                };
                stmts.push(store_predecrement(width, addr, value));
            }
            (Direction::ToMemory, _) => {
                stmts.push(Stmt::Store(width, offset(index * stride), Expr::Reg(reg)));
            }
        }
    }
    let total = regs.len() as i64 * stride;
    match ea {
        Ea::Predec(reg) => stmts.push(Stmt::SetReg(Register::A(*reg), Width::Long, offset(-total))),
        Ea::Postinc(reg) => stmts.push(Stmt::SetReg(Register::A(*reg), Width::Long, offset(total))),
        _ => {}
    }
    Ok(stmts)
}

fn movep(width: Width, src: &Ea, dst: &Ea) -> Res<Vec<Stmt>> {
    let count = sem::bytes(width);
    let byte_addr = |index: i64| bin(BinOp::Add, temp(0), int(2 * index));
    match (src, dst) {
        (Ea::Register(Reg::D(reg)), mem) => {
            let (mut stmts, addr) = address(0, mem)?;
            stmts.push(Stmt::Let(0, addr));
            for index in 0..count {
                let shift = 8 * (count - index - 1);
                stmts.push(Stmt::Store(
                    Width::Byte,
                    byte_addr(index),
                    bin(BinOp::Shr, d(*reg), int(shift)),
                ));
            }
            Ok(stmts)
        }
        (mem, Ea::Register(Reg::D(reg))) => {
            let (mut stmts, addr) = address(0, mem)?;
            stmts.push(Stmt::Let(0, addr));
            for index in 0..count {
                stmts.push(Stmt::Load(index + 1, Width::Byte, byte_addr(index)));
            }
            let value = (0..count).fold(int(0), |value, index| {
                bin(BinOp::Or, bin(BinOp::Shl, value, int(8)), temp(index + 1))
            });
            stmts.push(Stmt::SetReg(Register::D(*reg), width, value));
            Ok(stmts)
        }
        _ => Err(UnsupportedOperand),
    }
}

fn exg(left: Reg, right: Reg) -> Vec<Stmt> {
    let left = register(left);
    let right = register(right);
    vec![
        Stmt::Let(0, Expr::Reg(left)),
        Stmt::SetReg(left, Width::Long, Expr::Reg(right)),
        Stmt::SetReg(right, Width::Long, temp(0)),
    ]
}

fn link(reg: u8, disp: i64) -> Vec<Stmt> {
    // LINK A7 pushes the already decremented stack pointer.
    let mut stmts = push(a(reg));
    stmts.push(Stmt::SetReg(Register::A(reg), Width::Long, a(7)));
    stmts.push(Stmt::SetReg(
        Register::A(7),
        Width::Long,
        bin(BinOp::Add, a(7), int(disp)),
    ));
    stmts
}

fn unlk(reg: u8) -> Vec<Stmt> {
    vec![
        Stmt::SetReg(Register::A(7), Width::Long, a(reg)),
        Stmt::Load(0, Width::Long, a(7)),
        Stmt::SetReg(Register::A(7), Width::Long, bin(BinOp::Add, a(7), int(4))),
        Stmt::SetReg(Register::A(reg), Width::Long, temp(0)),
    ]
}

pub fn of_op(ctx: Ctx, op: &Op) -> Res<Option<Sem>> {
    Ok(Some(match op {
        Op::Move(width, src, dst) => advance(ctx, mov(*width, src, dst)?),
        Op::Movea(width, src, dst) => {
            let mut stmts = read(*width, 0, src)?;
            stmts.push(Stmt::SetReg(
                Register::A(*dst),
                Width::Long,
                Expr::sext(*width, temp(0)),
            ));
            advance(ctx, stmts)
        }
        Op::Moveq(value, dst) => advance(
            ctx,
            vec![
                Stmt::SetReg(Register::D(*dst), Width::Long, int(*value)),
                Stmt::Flags(Producer::Logic {
                    result: int(*value),
                    width: Width::Long,
                }),
            ],
        ),
        Op::Lea(src, dst) => advance(ctx, lea(src, *dst)?),
        Op::Pea(src) => advance(ctx, pea(src)?),
        Op::Movem(direction, width, regs, ea) => advance(ctx, movem(*direction, *width, regs, ea)?),
        Op::Movep(width, src, dst) => advance(ctx, movep(*width, src, dst)?),
        Op::Exg(left, right) => advance(ctx, exg(*left, *right)),
        Op::Link(reg, disp) => advance(ctx, link(*reg, *disp)),
        Op::Unlk(reg) => advance(ctx, unlk(*reg)),
        _ => return Ok(None),
    }))
}
