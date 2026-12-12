//! Builders shared by the per-family semantics modules.

use crate::analyse::sem::{self, BinOp, Expr, Register, Sem, Stmt, Width};
use crate::base::pc::Pc;
use crate::m68k::insn::{self, Base, Ea, Index, Indirect, Reg};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Place {
    Register(Register),
    Memory(Expr),
}

/// The effective address is outside the semantic core.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnsupportedOperand;

pub type Res<T> = Result<T, UnsupportedOperand>;

/// What a family needs to know about the instruction it describes.
#[derive(Clone, Copy, Debug)]
pub struct Ctx {
    pub pc: Pc,
    pub next: Pc,
}

pub fn bin(op: BinOp, left: Expr, right: Expr) -> Expr {
    Expr::bin(op, left, right)
}

pub fn int(n: impl Into<i64>) -> Expr {
    Expr::Const(n.into())
}

pub fn temp(slot: i64) -> Expr {
    Expr::Temp(slot)
}

pub fn d(n: u8) -> Expr {
    Expr::Reg(Register::D(n))
}

pub fn a(n: u8) -> Expr {
    Expr::Reg(Register::A(n))
}

pub fn goto(pc: impl Into<i64>) -> Stmt {
    Stmt::Goto(int(pc))
}

pub fn advance(ctx: Ctx, mut body: Vec<Stmt>) -> Sem {
    body.push(goto(ctx.next));
    Sem::Body(body)
}

pub fn trap(vector: u32, return_pc: Pc) -> Stmt {
    Stmt::Raise { vector, return_pc }
}

pub fn supervisor(ctx: Ctx, body: Vec<Stmt>) -> Sem {
    Sem::Body(vec![Stmt::If(
        Expr::Supervisor,
        body,
        vec![trap(8, ctx.pc)],
    )])
}

/// The register reads and ALU temporaries are already unsigned 32-bit values.
pub fn narrow(width: Width, value: Expr) -> Expr {
    match width {
        Width::Long => value,
        Width::Byte | Width::Word => sem::truncate(width, value),
    }
}

fn index_value(index: &Index) -> Expr {
    let value = match index.reg {
        Reg::D(n) => d(n),
        Reg::A(n) => a(n),
    };
    let value = if index.long {
        value
    } else {
        Expr::sext(Width::Word, value)
    };
    match index.scale {
        1 => value,
        2 => bin(BinOp::Shl, value, int(1)),
        4 => bin(BinOp::Shl, value, int(2)),
        _ => bin(BinOp::Shl, value, int(3)),
    }
}

fn add_all(terms: Vec<Expr>) -> Expr {
    let mut terms = terms.into_iter();
    match terms.next() {
        None => int(0),
        Some(first) => terms.fold(first, |sum, term| bin(BinOp::Add, sum, term)),
    }
}

/// The effective address of a memory operand, plus the bus reads that memory
/// indirect modes need first. The pointer read uses temp `100 + slot`.
pub fn address(slot: i64, ea: &Ea) -> Res<(Vec<Stmt>, Expr)> {
    match ea {
        Ea::Ind(reg) => Ok((vec![], a(*reg))),
        Ea::Disp { reg, disp } => Ok((vec![], bin(BinOp::Add, a(*reg), int(*disp)))),
        Ea::Absolute(addr) | Ea::PcRel(addr) => Ok((vec![], int(*addr))),
        Ea::Indexed {
            base,
            disp,
            index,
            indirect,
        } => {
            let mut base_terms = match base {
                Base::Areg(n) => vec![a(*n)],
                Base::PcAt(pc) => vec![int(*pc)],
                Base::Suppressed => vec![],
            };
            if *disp != 0 {
                base_terms.push(int(*disp));
            }
            let index_term = index.as_ref().map(index_value);
            let pointer = 100 + slot;
            let outer_term = |outer: i64| (outer != 0).then(|| int(outer));
            match indirect {
                Indirect::Direct => {
                    base_terms.extend(index_term);
                    Ok((vec![], add_all(base_terms)))
                }
                Indirect::Pre(outer) => {
                    base_terms.extend(index_term);
                    let load = Stmt::Load(pointer, Width::Long, add_all(base_terms));
                    let mut terms = vec![temp(pointer)];
                    terms.extend(outer_term(*outer));
                    Ok((vec![load], add_all(terms)))
                }
                Indirect::Post(outer) => {
                    let load = Stmt::Load(pointer, Width::Long, add_all(base_terms));
                    let mut terms = vec![temp(pointer)];
                    terms.extend(index_term);
                    terms.extend(outer_term(*outer));
                    Ok((vec![load], add_all(terms)))
                }
            }
        }
        Ea::Register(_) | Ea::Postinc(_) | Ea::Predec(_) | Ea::Immediate(_) => {
            Err(UnsupportedOperand)
        }
    }
}

/// The operand's place, the statements that set it up, and those that finish
/// an auto-update after the access.
pub fn place(width: Width, slot: i64, ea: &Ea) -> Res<(Vec<Stmt>, Place, Vec<Stmt>)> {
    match ea {
        Ea::Register(Reg::D(reg)) => Ok((vec![], Place::Register(Register::D(*reg)), vec![])),
        Ea::Register(Reg::A(reg)) => Ok((vec![], Place::Register(Register::A(*reg)), vec![])),
        Ea::Predec(reg) => Ok((
            vec![
                Stmt::SetReg(
                    Register::A(*reg),
                    Width::Long,
                    bin(BinOp::Sub, a(*reg), int(insn::auto_step(width, *reg))),
                ),
                Stmt::Let(slot, a(*reg)),
            ],
            Place::Memory(temp(slot)),
            vec![],
        )),
        Ea::Postinc(reg) => Ok((
            vec![Stmt::Let(slot, a(*reg))],
            Place::Memory(temp(slot)),
            vec![Stmt::SetReg(
                Register::A(*reg),
                Width::Long,
                bin(BinOp::Add, temp(slot), int(insn::auto_step(width, *reg))),
            )],
        )),
        Ea::Immediate(_) => Err(UnsupportedOperand),
        ea => {
            let (mut reads, addr) = address(slot, ea)?;
            reads.push(Stmt::Let(slot, addr));
            Ok((reads, Place::Memory(temp(slot)), vec![]))
        }
    }
}

pub fn read_place(width: Width, slot: i64, place: &Place) -> Stmt {
    match place {
        Place::Register(reg) => Stmt::Let(slot, narrow(width, Expr::Reg(*reg))),
        Place::Memory(addr) => Stmt::Load(slot, width, addr.clone()),
    }
}

pub fn read(width: Width, slot: i64, ea: &Ea) -> Res<Vec<Stmt>> {
    match ea {
        Ea::Immediate(value) => Ok(vec![Stmt::Let(slot, int(value & sem::mask(width)))]),
        ea => {
            let (mut stmts, src, finish) = place(width, slot + 1, ea)?;
            stmts.push(read_place(width, slot, &src));
            stmts.extend(finish);
            Ok(stmts)
        }
    }
}

pub fn write(width: Width, dst: &Place, value: Expr) -> Stmt {
    match dst {
        Place::Register(reg) => Stmt::SetReg(*reg, width, value),
        Place::Memory(addr) => Stmt::Store(width, addr.clone(), value),
    }
}
