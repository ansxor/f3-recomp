//! The semantic core: what an instruction does, as a small expression and
//! statement language the effects analysis and the C lowering both read.

use crate::base::ccr::Flag;
use crate::base::pc::Pc;
use crate::m68k::insn::Cond;

pub use crate::m68k::insn::Size as Width;

use super::helper::Helper;
use super::runtime_call::RuntimeCall;

pub type Temp = i64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Register {
    D(u8),
    A(u8),
    Usp,
    Sfc,
    Dfc,
    Cacr,
    Vbr,
    Caar,
    Msp,
    Isp,
}

/// `Shr` is logical, `Sar` arithmetic (on the 32-bit value); `Mul` keeps the
/// low 32 bits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BinOp {
    Add,
    Sub,
    And,
    Or,
    Xor,
    Shl,
    Shr,
    Sar,
    Mul,
    Eq,
    Ne,
    Lt,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Expr {
    Const(i64),
    Temp(Temp),
    Reg(Register),
    Sr,
    Ccr,
    Supervisor,
    Bin(BinOp, Box<Expr>, Box<Expr>),
    Sext(Width, Box<Expr>),
    Cond(Cond),
    Flag(Flag),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Arithmetic {
    pub src: Expr,
    pub dst: Expr,
    pub result: Expr,
    pub width: Width,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Producer {
    Logic { result: Expr, width: Width },
    Add(Arithmetic),
    Sub(Arithmetic),
    Cmp(Arithmetic),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Stmt {
    Let(Temp, Expr),
    Load(Temp, Width, Expr),
    Store(Width, Expr, Expr),
    StoreLongLowFirst(Expr, Expr),
    SetReg(Register, Width, Expr),
    Flags(Producer),
    SetFlags(Vec<(Flag, Expr)>),
    SetCcr(Expr),
    If(Expr, Vec<Stmt>, Vec<Stmt>),
    Helper(Helper<Expr>),
    Runtime(RuntimeCall<Expr>),
    Raise {
        vector: u32,
        return_pc: Pc,
    },
    Goto(Expr),
    Stop(Pc),
    /// Falling through the body starts the next iteration.
    Repeat(Vec<Stmt>),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Sem {
    Body(Vec<Stmt>),
    Unsupported(String),
}

pub fn bytes(width: Width) -> i64 {
    match width {
        Width::Byte => 1,
        Width::Word => 2,
        Width::Long => 4,
    }
}

pub fn mask(width: Width) -> i64 {
    match width {
        Width::Byte => 0xff,
        Width::Word => 0xffff,
        Width::Long => 0xffff_ffff,
    }
}

pub fn sign(width: Width) -> i64 {
    (mask(width) >> 1) + 1
}

pub fn truncate(width: Width, expr: Expr) -> Expr {
    Expr::bin(BinOp::And, expr, Expr::Const(mask(width)))
}

impl Expr {
    pub fn bin(op: BinOp, left: Expr, right: Expr) -> Expr {
        Expr::Bin(op, Box::new(left), Box::new(right))
    }

    pub fn sext(width: Width, value: Expr) -> Expr {
        Expr::Sext(width, Box::new(value))
    }
}
