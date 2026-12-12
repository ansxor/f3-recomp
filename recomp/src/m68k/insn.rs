use crate::base::pc::Pc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Size {
    Byte,
    Word,
    Long,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Cond {
    T,
    F,
    Hi,
    Ls,
    Cc,
    Cs,
    Ne,
    Eq,
    Vc,
    Vs,
    Pl,
    Mi,
    Ge,
    Lt,
    Gt,
    Le,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Reg {
    D(u8),
    A(u8),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Index {
    pub reg: Reg,
    pub long: bool,
    pub scale: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Base {
    Areg(u8),
    PcAt(u32),
    Suppressed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Indirect {
    Direct,
    Pre(i64),
    Post(i64),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Ea {
    Register(Reg),
    Ind(u8),
    Postinc(u8),
    Predec(u8),
    Disp {
        reg: u8,
        disp: i64,
    },
    Indexed {
        base: Base,
        disp: i64,
        index: Option<Index>,
        indirect: Indirect,
    },
    Absolute(u32),
    PcRel(u32),
    Immediate(i64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Alu {
    Add,
    Sub,
    And,
    Or,
    Eor,
    Cmp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Unary {
    Negx,
    Neg,
    Not,
    Clr,
    Tst,
    Nbcd,
    Tas,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Extend {
    ByteToWord,
    WordToLong,
    ByteToLong,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Direction {
    ToMemory,
    FromMemory,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Status {
    Sr,
    Ccr,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Signedness {
    Signed,
    Unsigned,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Shift {
    Asr,
    Asl,
    Lsr,
    Lsl,
    Roxr,
    Roxl,
    Ror,
    Rol,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BitOp {
    Btst,
    Bchg,
    Bclr,
    Bset,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Count {
    Constant(i64),
    DataRegister(u8),
}

/// The register-carrying variants hold the destination data register.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BitfieldOp {
    Bftst,
    Bfextu(u8),
    Bfchg,
    Bfexts(u8),
    Bfclr,
    Bfffo(u8),
    Bfset,
    Bfins(u8),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Bounds {
    Check,
    Compare,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Control {
    Sfc,
    Dfc,
    Cacr,
    Usp,
    Vbr,
    Caar,
    Msp,
    Isp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ControlMove {
    FromControl,
    ToControl,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CasRegisters {
    pub compare: u8,
    pub update: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CasOperand {
    pub address: Reg,
    pub registers: CasRegisters,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Dividend {
    Single(u8),
    Double { high: u8, low: u8 },
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Op {
    Move(Size, Ea, Ea),
    Movea(Size, Ea, u8),
    Moveq(i64, u8),
    Alu(Alu, Size, Ea, Ea),
    Adda(Size, Ea, u8),
    Suba(Size, Ea, u8),
    Cmpa(Size, Ea, u8),
    Addx(Size, Ea, Ea),
    Subx(Size, Ea, Ea),
    Unary(Unary, Size, Ea),
    Ext(Extend, u8),
    Swap(u8),
    Shift(Shift, Size, Count, Ea),
    Bit(BitOp, Count, Ea),
    Bitfield {
        operation: BitfieldOp,
        offset: Count,
        width: Count,
        operand: Ea,
    },
    MulWord(Signedness, Ea, u8),
    MulLong {
        sign: Signedness,
        operand: Ea,
        low: u8,
        high: Option<u8>,
    },
    DivWord(Signedness, Ea, u8),
    DivLong {
        sign: Signedness,
        operand: Ea,
        dividend: Dividend,
        quotient: u8,
        remainder: u8,
    },
    Abcd(Ea, Ea),
    Sbcd(Ea, Ea),
    Pack(Ea, Ea, i64),
    Unpk(Ea, Ea, i64),
    Cas(Size, CasRegisters, Ea),
    Cas2(Size, CasOperand, CasOperand),
    Chk(Size, Ea, u8),
    Bounds(Bounds, Size, Ea, Reg),
    Bra(u32),
    Bsr(u32),
    Bcc(Cond, u32),
    Dbcc(Cond, u8, u32),
    Scc(Cond, Ea),
    Jmp(Ea),
    Jsr(Ea),
    Rts,
    Rtd(i64),
    Rtr,
    Rte,
    Trap(u8),
    Trapcc(Cond, Option<(Size, i64)>),
    Trapv,
    Callm(i64, Ea),
    Rtm(Reg),
    Lea(Ea, u8),
    Pea(Ea),
    Link(u8, i64),
    Unlk(u8),
    Exg(Reg, Reg),
    Movem(Direction, Size, Vec<Reg>, Ea),
    Movep(Size, Ea, Ea),
    Moves(Direction, Size, Reg, Ea),
    Movec(ControlMove, Reg, Control),
    FromStatus(Status, Ea),
    ToStatus(Status, Ea),
    MoveUsp(ControlMove, u8),
    LogicStatus(Alu, Status, i64),
    Stop(i64),
    Reset,
    Nop,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Insn {
    pub pc: Pc,
    pub length: u32,
    pub op: Op,
}

/// Fold a value to a 32-bit address (`Insn.address`).
pub fn address(value: i64) -> u32 {
    (value & 0xffff_ffff) as u32
}

impl Insn {
    /// `Insn.address (pc + length)`; apply `pc::physical` where OCaml wrapped it.
    pub fn next_address(&self) -> u32 {
        address(i64::from(self.pc) + i64::from(self.length))
    }
}

pub fn static_address(ea: &Ea) -> Option<u32> {
    match ea {
        Ea::Absolute(pc) | Ea::PcRel(pc) => Some(*pc),
        Ea::Indexed {
            base: Base::Suppressed,
            disp,
            index: None,
            indirect: Indirect::Direct,
        } => Some(address(*disp)),
        Ea::Indexed {
            base: Base::PcAt(pc),
            disp,
            index: None,
            indirect: Indirect::Direct,
        } => Some(address(i64::from(*pc) + *disp)),
        _ => None,
    }
}

pub fn auto_step(size: Size, reg: u8) -> u32 {
    match size {
        Size::Byte => {
            if reg == 7 {
                2
            } else {
                1
            }
        }
        Size::Word => 2,
        Size::Long => 4,
    }
}

pub fn privileged(op: &Op) -> bool {
    matches!(
        op,
        Op::Movec(..)
            | Op::Moves(..)
            | Op::MoveUsp(..)
            | Op::FromStatus(Status::Sr, _)
            | Op::ToStatus(Status::Sr, _)
            | Op::LogicStatus(_, Status::Sr, _)
            | Op::Stop(_)
            | Op::Reset
            | Op::Rte
    )
}

/// The op constructor name as spelled by the OCaml implementation
/// (`Mul_word`, `From_status`, ...), for reports and test coverage.
pub fn op_name(op: &Op) -> &'static str {
    match op {
        Op::Move(..) => "Move",
        Op::Movea(..) => "Movea",
        Op::Moveq(..) => "Moveq",
        Op::Alu(..) => "Alu",
        Op::Adda(..) => "Adda",
        Op::Suba(..) => "Suba",
        Op::Cmpa(..) => "Cmpa",
        Op::Addx(..) => "Addx",
        Op::Subx(..) => "Subx",
        Op::Unary(..) => "Unary",
        Op::Ext(..) => "Ext",
        Op::Swap(..) => "Swap",
        Op::Shift(..) => "Shift",
        Op::Bit(..) => "Bit",
        Op::Bitfield { .. } => "Bitfield",
        Op::MulWord(..) => "Mul_word",
        Op::MulLong { .. } => "Mul_long",
        Op::DivWord(..) => "Div_word",
        Op::DivLong { .. } => "Div_long",
        Op::Abcd(..) => "Abcd",
        Op::Sbcd(..) => "Sbcd",
        Op::Pack(..) => "Pack",
        Op::Unpk(..) => "Unpk",
        Op::Cas(..) => "Cas",
        Op::Cas2(..) => "Cas2",
        Op::Chk(..) => "Chk",
        Op::Bounds(..) => "Bounds",
        Op::Bra(..) => "Bra",
        Op::Bsr(..) => "Bsr",
        Op::Bcc(..) => "Bcc",
        Op::Dbcc(..) => "Dbcc",
        Op::Scc(..) => "Scc",
        Op::Jmp(..) => "Jmp",
        Op::Jsr(..) => "Jsr",
        Op::Rts => "Rts",
        Op::Rtd(..) => "Rtd",
        Op::Rtr => "Rtr",
        Op::Rte => "Rte",
        Op::Trap(..) => "Trap",
        Op::Trapcc(..) => "Trapcc",
        Op::Trapv => "Trapv",
        Op::Callm(..) => "Callm",
        Op::Rtm(..) => "Rtm",
        Op::Lea(..) => "Lea",
        Op::Pea(..) => "Pea",
        Op::Link(..) => "Link",
        Op::Unlk(..) => "Unlk",
        Op::Exg(..) => "Exg",
        Op::Movem(..) => "Movem",
        Op::Movep(..) => "Movep",
        Op::Moves(..) => "Moves",
        Op::Movec(..) => "Movec",
        Op::FromStatus(..) => "From_status",
        Op::ToStatus(..) => "To_status",
        Op::MoveUsp(..) => "Move_usp",
        Op::LogicStatus(..) => "Logic_status",
        Op::Stop(..) => "Stop",
        Op::Reset => "Reset",
        Op::Nop => "Nop",
    }
}
