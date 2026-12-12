//! Family e: control flow and privileged or status-register instructions.

use super::ops::{
    Ctx, Res, a, address, advance, bin, d, goto, int, place, read, read_place, supervisor, temp,
    trap, write,
};
use crate::analyse::runtime_call::RuntimeCall;
use crate::analyse::sem::{BinOp, Expr, Register, Sem, Stmt, Width, truncate};
use crate::base::pc::Pc;
use crate::m68k::insn::{Alu, Cond, Control, ControlMove, Direction, Ea, Op, Reg, Status};

fn stack_at(offset: i64) -> Expr {
    bin(BinOp::Add, a(7), int(offset))
}

fn adjust_stack(offset: i64) -> Stmt {
    Stmt::SetReg(Register::A(7), Width::Long, stack_at(offset))
}

fn call(ctx: Ctx, target: Expr) -> Vec<Stmt> {
    vec![
        adjust_stack(-4),
        Stmt::Store(Width::Long, a(7), int(ctx.next)),
        Stmt::Goto(target),
    ]
}

fn ret(displacement: i64) -> Vec<Stmt> {
    vec![
        Stmt::Load(0, Width::Long, a(7)),
        adjust_stack(4 + displacement),
        Stmt::Goto(temp(0)),
    ]
}

fn rte(ctx: Ctx) -> Sem {
    let (format, status) = (temp(1), temp(2));
    let resume = vec![
        Stmt::Load(3, Width::Long, stack_at(2)),
        Stmt::If(
            bin(BinOp::Eq, format.clone(), int(2)),
            vec![adjust_stack(12)],
            vec![adjust_stack(8)],
        ),
        Stmt::Runtime(RuntimeCall::SetSr(status.clone())),
        Stmt::Goto(temp(3)),
    ];
    // The runtime builds formats 0 and 2, and a format 1 throwaway frame when
    // an interrupt switches from the master stack to the interrupt stack.
    supervisor(
        ctx,
        vec![Stmt::Repeat(vec![
            Stmt::Load(0, Width::Word, stack_at(6)),
            Stmt::Let(1, bin(BinOp::Shr, temp(0), int(12))),
            Stmt::If(
                bin(BinOp::Lt, format.clone(), int(3)),
                vec![
                    Stmt::Load(2, Width::Word, a(7)),
                    Stmt::If(
                        bin(BinOp::Eq, format, int(1)),
                        vec![adjust_stack(8), Stmt::Runtime(RuntimeCall::SetSr(status))],
                        resume,
                    ),
                ],
                vec![trap(14, ctx.pc)],
            ),
        ])],
    )
}

fn general(reg: Reg) -> Register {
    match reg {
        Reg::D(n) => Register::D(n),
        Reg::A(n) => Register::A(n),
    }
}

fn control_register(control: Control) -> Register {
    match control {
        Control::Sfc => Register::Sfc,
        Control::Dfc => Register::Dfc,
        Control::Cacr => Register::Cacr,
        Control::Usp => Register::Usp,
        Control::Vbr => Register::Vbr,
        Control::Caar => Register::Caar,
        Control::Msp => Register::Msp,
        Control::Isp => Register::Isp,
    }
}

fn movec(ctx: Ctx, direction: ControlMove, reg: Reg, control: Control) -> Sem {
    let reg = general(reg);
    let register = control_register(control);
    let transfer = |control: Register| match direction {
        ControlMove::FromControl => {
            // The 68020 CACR cache clear commands always read as zero.
            let value = if control == Register::Cacr {
                bin(BinOp::And, Expr::Reg(control), int(3))
            } else {
                Expr::Reg(control)
            };
            Stmt::SetReg(reg, Width::Long, value)
        }
        ControlMove::ToControl => {
            let value = match control {
                Register::Sfc | Register::Dfc => bin(BinOp::And, Expr::Reg(reg), int(7)),
                Register::Cacr => bin(BinOp::And, Expr::Reg(reg), int(3)),
                _ => Expr::Reg(reg),
            };
            Stmt::SetReg(control, Width::Long, value)
        }
    };
    let movement = match register {
        Register::Msp | Register::Isp => {
            let master = bin(BinOp::And, Expr::Sr, int(0x1000));
            let op = if register == Register::Msp {
                BinOp::Ne
            } else {
                BinOp::Eq
            };
            Stmt::If(
                bin(op, master, int(0)),
                vec![transfer(Register::A(7))],
                vec![transfer(register)],
            )
        }
        _ => transfer(register),
    };
    supervisor(ctx, vec![movement, goto(ctx.next)])
}

pub fn invalid_movec(pc: Pc) -> Sem {
    supervisor(Ctx { pc, next: pc }, vec![trap(4, pc)])
}

fn moves(ctx: Ctx, direction: Direction, width: Width, reg: Reg, ea: &Ea) -> Res<Sem> {
    let (mut stmts, location, finish) = place(width, 0, ea)?;
    let reg = general(reg);
    // F3 exposes a single memory map through the ABI. An auto-update takes
    // effect before reading the transfer register, which may alias the base.
    stmts.extend(finish);
    match direction {
        Direction::ToMemory => stmts.push(write(width, &location, Expr::Reg(reg))),
        Direction::FromMemory => {
            let (destination_width, value) = match reg {
                Register::A(_) => (Width::Long, Expr::sext(width, temp(1))),
                _ => (width, temp(1)),
            };
            stmts.push(read_place(width, 1, &location));
            stmts.push(Stmt::SetReg(reg, destination_width, value));
        }
    }
    stmts.push(goto(ctx.next));
    Ok(supervisor(ctx, stmts))
}

fn logic_status(ctx: Ctx, operation: Alu, status: Status, immediate: i64) -> Sem {
    let op = match operation {
        Alu::And => BinOp::And,
        Alu::Or => BinOp::Or,
        Alu::Eor => BinOp::Xor,
        _ => panic!("invalid status-register logic operation"),
    };
    match status {
        Status::Ccr => advance(ctx, vec![Stmt::SetCcr(bin(op, Expr::Ccr, int(immediate)))]),
        Status::Sr => supervisor(
            ctx,
            vec![
                Stmt::Runtime(RuntimeCall::SetSr(bin(op, Expr::Sr, int(immediate)))),
                goto(ctx.next),
            ],
        ),
    }
}

pub fn of_op(ctx: Ctx, op: &Op) -> Res<Option<Sem>> {
    let next = ctx.next;
    Ok(Some(match op {
        Op::Bra(target) => Sem::Body(vec![goto(*target)]),
        Op::Bsr(target) => Sem::Body(call(ctx, int(*target))),
        Op::Bcc(cond, target) => Sem::Body(vec![Stmt::If(
            Expr::Cond(*cond),
            vec![goto(*target)],
            vec![goto(next)],
        )]),
        Op::Dbcc(cond, reg, target) => {
            let decrement = Stmt::Let(0, truncate(Width::Word, bin(BinOp::Sub, d(*reg), int(1))));
            Sem::Body(vec![Stmt::If(
                Expr::Cond(*cond),
                vec![goto(next)],
                vec![
                    decrement,
                    Stmt::SetReg(Register::D(*reg), Width::Word, temp(0)),
                    Stmt::If(
                        bin(BinOp::Eq, temp(0), int(0xffff)),
                        vec![goto(next)],
                        vec![goto(*target)],
                    ),
                ],
            )])
        }
        Op::Jmp(ea) => {
            let (mut stmts, target) = address(0, ea)?;
            stmts.push(Stmt::Goto(target));
            Sem::Body(stmts)
        }
        Op::Jsr(ea) => {
            let (mut stmts, target) = match address(0, ea)? {
                (reads, target @ Expr::Const(_)) if reads.is_empty() => (reads, target),
                (mut reads, target) => {
                    reads.push(Stmt::Let(0, target));
                    (reads, temp(0))
                }
            };
            stmts.extend(call(ctx, target));
            Sem::Body(stmts)
        }
        Op::Rts => Sem::Body(ret(0)),
        Op::Rtd(displacement) => Sem::Body(ret(*displacement)),
        Op::Rtr => Sem::Body(vec![
            Stmt::Load(0, Width::Word, a(7)),
            adjust_stack(2),
            Stmt::SetCcr(temp(0)),
            Stmt::Load(1, Width::Long, a(7)),
            adjust_stack(4),
            Stmt::Goto(temp(1)),
        ]),
        Op::Rte => rte(ctx),
        Op::Trap(number) => Sem::Body(vec![trap(32 + u32::from(*number), next)]),
        Op::Trapv => Sem::Body(vec![Stmt::If(
            Expr::Cond(Cond::Vs),
            vec![trap(7, next)],
            vec![goto(next)],
        )]),
        Op::Trapcc(cond, _) => Sem::Body(vec![Stmt::If(
            Expr::Cond(*cond),
            vec![trap(7, next)],
            vec![goto(next)],
        )]),
        Op::Callm(..) | Op::Rtm(..) => Sem::Unsupported(
            "module calls require MC68020 module-frame and access-control support".to_string(),
        ),
        Op::Movec(direction, reg, control) => movec(ctx, *direction, *reg, *control),
        Op::Moves(direction, width, reg, ea) => moves(ctx, *direction, *width, *reg, ea)?,
        Op::LogicStatus(operation, status, immediate) => {
            logic_status(ctx, *operation, *status, *immediate)
        }
        Op::FromStatus(Status::Ccr, dst) => {
            let (mut stmts, dest, finish) = place(Width::Word, 0, dst)?;
            stmts.push(write(Width::Word, &dest, Expr::Ccr));
            stmts.extend(finish);
            advance(ctx, stmts)
        }
        Op::FromStatus(Status::Sr, dst) => {
            let (mut stmts, dest, finish) = place(Width::Word, 0, dst)?;
            stmts.push(write(Width::Word, &dest, Expr::Sr));
            stmts.extend(finish);
            stmts.push(goto(next));
            supervisor(ctx, stmts)
        }
        Op::ToStatus(Status::Ccr, src) => {
            let mut stmts = read(Width::Word, 0, src)?;
            stmts.push(Stmt::SetCcr(temp(0)));
            advance(ctx, stmts)
        }
        Op::ToStatus(Status::Sr, src) => {
            let mut stmts = read(Width::Word, 0, src)?;
            stmts.push(Stmt::Runtime(RuntimeCall::SetSr(temp(0))));
            stmts.push(goto(next));
            supervisor(ctx, stmts)
        }
        Op::MoveUsp(ControlMove::FromControl, reg) => supervisor(
            ctx,
            vec![
                Stmt::SetReg(Register::A(*reg), Width::Long, Expr::Reg(Register::Usp)),
                goto(next),
            ],
        ),
        Op::MoveUsp(ControlMove::ToControl, reg) => supervisor(
            ctx,
            vec![
                Stmt::SetReg(Register::Usp, Width::Long, a(*reg)),
                goto(next),
            ],
        ),
        Op::Reset => supervisor(
            ctx,
            vec![Stmt::Runtime(RuntimeCall::ResetDevices), goto(next)],
        ),
        Op::Stop(sr) => supervisor(
            ctx,
            vec![
                Stmt::Runtime(RuntimeCall::SetSr(int(*sr))),
                Stmt::Stop(next),
            ],
        ),
        Op::Nop => advance(ctx, vec![]),
        _ => return Ok(None),
    }))
}
