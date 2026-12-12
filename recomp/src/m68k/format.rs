//! Motorola-syntax text for decoded 68EC020 instructions, and the static
//! memory and control references an instruction makes.

use super::insn::{
    Alu, Base, BitOp, BitfieldOp, Bounds, Cond, Control, ControlMove, Count, Direction, Dividend,
    Ea, Extend, Index, Indirect, Insn, Op, Reg, Shift, Signedness, Size, Status, Unary,
};
use crate::base::pc::physical;

fn size_suffix(size: Size) -> &'static str {
    match size {
        Size::Byte => ".b",
        Size::Word => ".w",
        Size::Long => ".l",
    }
}

fn size_bytes(size: Size) -> u32 {
    match size {
        Size::Byte => 1,
        Size::Word => 2,
        Size::Long => 4,
    }
}

fn cond_name(cond: Cond) -> &'static str {
    match cond {
        Cond::T => "t",
        Cond::F => "f",
        Cond::Hi => "hi",
        Cond::Ls => "ls",
        Cond::Cc => "cc",
        Cond::Cs => "cs",
        Cond::Ne => "ne",
        Cond::Eq => "eq",
        Cond::Vc => "vc",
        Cond::Vs => "vs",
        Cond::Pl => "pl",
        Cond::Mi => "mi",
        Cond::Ge => "ge",
        Cond::Lt => "lt",
        Cond::Gt => "gt",
        Cond::Le => "le",
    }
}

fn reg_name(reg: Reg) -> String {
    match reg {
        Reg::D(n) => format!("d{n}"),
        Reg::A(n) => format!("a{n}"),
    }
}

fn dreg(n: u8) -> String {
    reg_name(Reg::D(n))
}

fn areg(n: u8) -> String {
    reg_name(Reg::A(n))
}

/// OCaml `%x` on a negative `int` prints its 63-bit two's complement.
fn hex(value: i64) -> String {
    format!("${:x}", value & i64::MAX)
}

fn signed_hex(value: i64) -> String {
    if value < 0 {
        format!("-${:x}", value.wrapping_neg() & i64::MAX)
    } else {
        hex(value)
    }
}

fn address(value: i64) -> String {
    let value = value & 0xffff_ffff;
    if value < 0x100_0000 {
        format!("${value:06x}")
    } else {
        format!("${value:08x}")
    }
}

fn number(value: i64) -> String {
    if (0..10).contains(&value) {
        value.to_string()
    } else {
        hex(value)
    }
}

fn signed_number(value: i64) -> String {
    if value > -10 && value < 10 {
        value.to_string()
    } else {
        signed_hex(value)
    }
}

fn immediate(value: i64) -> String {
    format!("#{}", number(value))
}

fn signed_immediate(value: i64) -> String {
    format!("#{}", signed_number(value))
}

fn index_text(index: &Index) -> String {
    let scale = if index.scale == 1 {
        String::new()
    } else {
        format!("*{}", index.scale)
    };
    format!(
        "{}.{}{}",
        reg_name(index.reg),
        if index.long { 'l' } else { 'w' },
        scale
    )
}

fn base_text(base: Base) -> Option<String> {
    match base {
        Base::Areg(n) => Some(areg(n)),
        Base::PcAt(_) => Some("pc".to_string()),
        Base::Suppressed => None,
    }
}

fn join(parts: Vec<Option<String>>) -> String {
    parts.into_iter().flatten().collect::<Vec<_>>().join(",")
}

fn displacement(value: i64) -> Option<String> {
    if value == 0 {
        None
    } else {
        Some(signed_hex(value))
    }
}

pub fn ea_to_string(ea: &Ea) -> String {
    match ea {
        Ea::Register(reg) => reg_name(*reg),
        Ea::Ind(n) => format!("({})", areg(*n)),
        Ea::Postinc(n) => format!("({})+", areg(*n)),
        Ea::Predec(n) => format!("-({})", areg(*n)),
        Ea::Disp { reg, disp } => {
            format!(
                "{}({})",
                if *disp == 0 {
                    "0".to_string()
                } else {
                    signed_hex(*disp)
                },
                areg(*reg)
            )
        }
        Ea::Indexed {
            base,
            disp,
            index,
            indirect,
        } => {
            let base = base_text(*base);
            let index = index.as_ref().map(index_text);
            match indirect {
                Indirect::Direct => match base {
                    Some(base) => {
                        let inside = join(vec![Some(base), index]);
                        let disp = if *disp == 0 {
                            "0".to_string()
                        } else {
                            signed_hex(*disp)
                        };
                        format!("{disp}({inside})")
                    }
                    None => format!("({})", join(vec![Some(signed_hex(*disp)), index])),
                },
                Indirect::Pre(outer) => format!(
                    "([{}]{})",
                    join(vec![displacement(*disp), base, index]),
                    displacement(*outer)
                        .map(|od| format!(",{od}"))
                        .unwrap_or_default()
                ),
                Indirect::Post(outer) => {
                    let tail: String = [index, displacement(*outer)]
                        .into_iter()
                        .flatten()
                        .map(|part| format!(",{part}"))
                        .collect();
                    format!("([{}]{})", join(vec![displacement(*disp), base]), tail)
                }
            }
        }
        Ea::Absolute(value) => address(i64::from(*value)),
        Ea::PcRel(value) => format!("{}(pc)", address(i64::from(*value))),
        Ea::Immediate(value) => immediate(*value),
    }
}

fn register_list(regs: &[Reg]) -> String {
    let ordinal = |reg: &Reg| match reg {
        Reg::D(n) => i64::from(*n),
        Reg::A(n) => 8 + i64::from(*n),
    };
    let mut sorted: Vec<i64> = regs.iter().map(ordinal).collect();
    sorted.sort_unstable();
    sorted.dedup();
    let name = |n: i64| {
        if n < 8 {
            dreg(n as u8)
        } else {
            areg((n - 8) as u8)
        }
    };
    let mut runs = Vec::new();
    let mut rest = sorted.as_slice();
    while let Some((&first, tail)) = rest.split_first() {
        let mut last = first;
        let mut consumed = 0;
        for &next in tail {
            if next == last + 1 && next != 8 {
                last = next;
                consumed += 1;
            } else {
                break;
            }
        }
        runs.push(if last == first {
            name(first)
        } else {
            format!("{}-{}", name(first), name(last))
        });
        rest = &tail[consumed..];
    }
    runs.join("/")
}

fn alu_name(alu: Alu) -> &'static str {
    match alu {
        Alu::Add => "add",
        Alu::Sub => "sub",
        Alu::And => "and",
        Alu::Or => "or",
        Alu::Eor => "eor",
        Alu::Cmp => "cmp",
    }
}

fn shift_name(shift: Shift) -> &'static str {
    match shift {
        Shift::Asr => "asr",
        Shift::Asl => "asl",
        Shift::Lsr => "lsr",
        Shift::Lsl => "lsl",
        Shift::Roxr => "roxr",
        Shift::Roxl => "roxl",
        Shift::Ror => "ror",
        Shift::Rol => "rol",
    }
}

fn bit_name(op: BitOp) -> &'static str {
    match op {
        BitOp::Btst => "btst",
        BitOp::Bchg => "bchg",
        BitOp::Bclr => "bclr",
        BitOp::Bset => "bset",
    }
}

fn bitfield_name(op: BitfieldOp) -> &'static str {
    match op {
        BitfieldOp::Bftst => "bftst",
        BitfieldOp::Bfextu(_) => "bfextu",
        BitfieldOp::Bfchg => "bfchg",
        BitfieldOp::Bfexts(_) => "bfexts",
        BitfieldOp::Bfclr => "bfclr",
        BitfieldOp::Bfffo(_) => "bfffo",
        BitfieldOp::Bfset => "bfset",
        BitfieldOp::Bfins(_) => "bfins",
    }
}

fn control_name(control: Control) -> &'static str {
    match control {
        Control::Sfc => "sfc",
        Control::Dfc => "dfc",
        Control::Cacr => "cacr",
        Control::Usp => "usp",
        Control::Vbr => "vbr",
        Control::Caar => "caar",
        Control::Msp => "msp",
        Control::Isp => "isp",
    }
}

fn status_name(status: Status) -> &'static str {
    match status {
        Status::Sr => "sr",
        Status::Ccr => "ccr",
    }
}

fn sign_letter(sign: Signedness) -> &'static str {
    match sign {
        Signedness::Signed => "s",
        Signedness::Unsigned => "u",
    }
}

fn unary_name(op: Unary) -> &'static str {
    match op {
        Unary::Negx => "negx",
        Unary::Neg => "neg",
        Unary::Not => "not",
        Unary::Clr => "clr",
        Unary::Tst => "tst",
        Unary::Nbcd => "nbcd",
        Unary::Tas => "tas",
    }
}

fn quick(ea: &Ea) -> bool {
    matches!(ea, Ea::Immediate(value) if (1..=8).contains(value))
}

fn div_long_name(sign: Signedness, dividend: &Dividend, quotient: u8, remainder: u8) -> String {
    let base = format!("div{}", sign_letter(sign));
    match dividend {
        Dividend::Single(_) if quotient != remainder => format!("{base}l.l"),
        _ => format!("{base}.l"),
    }
}

/// Mnemonic with its size suffix, e.g. `"move.l"`, `"adda.w"`, `"bne"`,
/// `"movem.l"`, `"cas2.l"`. The decoder does not record whether an
/// ADD/SUB/ADDA/SUBA immediate used the quick or the full encoding, so
/// immediates from 1 to 8 print as `addq`/`subq` and the rest as `addi`/`subi`.
pub fn mnemonic(op: &Op) -> String {
    let sized = |name: &str, size: Size| format!("{name}{}", size_suffix(size));
    match op {
        Op::Move(size, ..) => sized("move", *size),
        Op::Movea(size, ..) => sized("movea", *size),
        Op::Moveq(..) => "moveq".to_string(),
        Op::Alu(Alu::Cmp, size, Ea::Postinc(_), Ea::Postinc(_)) => sized("cmpm", *size),
        Op::Alu(alu @ (Alu::Add | Alu::Sub), size, src, _) if quick(src) => {
            format!("{}q{}", alu_name(*alu), size_suffix(*size))
        }
        Op::Alu(alu, size, Ea::Immediate(_), _) => {
            format!("{}i{}", alu_name(*alu), size_suffix(*size))
        }
        Op::Alu(alu, size, ..) => sized(alu_name(*alu), *size),
        Op::Adda(size, src, _) => sized(if quick(src) { "addq" } else { "adda" }, *size),
        Op::Suba(size, src, _) => sized(if quick(src) { "subq" } else { "suba" }, *size),
        Op::Cmpa(size, ..) => sized("cmpa", *size),
        Op::Addx(size, ..) => sized("addx", *size),
        Op::Subx(size, ..) => sized("subx", *size),
        Op::Unary(op @ (Unary::Nbcd | Unary::Tas), ..) => unary_name(*op).to_string(),
        Op::Unary(op, size, _) => sized(unary_name(*op), *size),
        Op::Ext(Extend::ByteToWord, _) => "ext.w".to_string(),
        Op::Ext(Extend::WordToLong, _) => "ext.l".to_string(),
        Op::Ext(Extend::ByteToLong, _) => "extb.l".to_string(),
        Op::Swap(_) => "swap".to_string(),
        Op::Shift(op, size, ..) => sized(shift_name(*op), *size),
        Op::Bit(op, ..) => bit_name(*op).to_string(),
        Op::Bitfield { operation, .. } => bitfield_name(*operation).to_string(),
        Op::MulWord(sign, ..) => format!("mul{}.w", sign_letter(*sign)),
        Op::MulLong { sign, .. } => format!("mul{}.l", sign_letter(*sign)),
        Op::DivWord(sign, ..) => format!("div{}.w", sign_letter(*sign)),
        Op::DivLong {
            sign,
            dividend,
            quotient,
            remainder,
            ..
        } => div_long_name(*sign, dividend, *quotient, *remainder),
        Op::Abcd(..) => "abcd".to_string(),
        Op::Sbcd(..) => "sbcd".to_string(),
        Op::Pack(..) => "pack".to_string(),
        Op::Unpk(..) => "unpk".to_string(),
        Op::Cas(size, ..) => sized("cas", *size),
        Op::Cas2(size, ..) => sized("cas2", *size),
        Op::Chk(size, ..) => sized("chk", *size),
        Op::Bounds(Bounds::Check, size, ..) => sized("chk2", *size),
        Op::Bounds(Bounds::Compare, size, ..) => sized("cmp2", *size),
        Op::Bra(_) => "bra".to_string(),
        Op::Bsr(_) => "bsr".to_string(),
        Op::Bcc(cond, _) => format!("b{}", cond_name(*cond)),
        Op::Dbcc(Cond::F, ..) => "dbra".to_string(),
        Op::Dbcc(cond, ..) => format!("db{}", cond_name(*cond)),
        Op::Scc(cond, _) => format!("s{}", cond_name(*cond)),
        Op::Jmp(_) => "jmp".to_string(),
        Op::Jsr(_) => "jsr".to_string(),
        Op::Rts => "rts".to_string(),
        Op::Rtd(_) => "rtd".to_string(),
        Op::Rtr => "rtr".to_string(),
        Op::Rte => "rte".to_string(),
        Op::Trap(_) => "trap".to_string(),
        Op::Trapcc(cond, None) => format!("trap{}", cond_name(*cond)),
        Op::Trapcc(cond, Some((size, _))) => {
            format!("trap{}{}", cond_name(*cond), size_suffix(*size))
        }
        Op::Trapv => "trapv".to_string(),
        Op::Callm(..) => "callm".to_string(),
        Op::Rtm(_) => "rtm".to_string(),
        Op::Lea(..) => "lea".to_string(),
        Op::Pea(_) => "pea".to_string(),
        Op::Link(_, disp) => if *disp < -0x8000 || *disp > 0x7fff {
            "link.l"
        } else {
            "link"
        }
        .to_string(),
        Op::Unlk(_) => "unlk".to_string(),
        Op::Exg(..) => "exg".to_string(),
        Op::Movem(_, size, ..) => sized("movem", *size),
        Op::Movep(size, ..) => sized("movep", *size),
        Op::Moves(_, size, ..) => sized("moves", *size),
        Op::Movec(..) => "movec".to_string(),
        Op::FromStatus(..) | Op::ToStatus(..) | Op::MoveUsp(..) => "move".to_string(),
        Op::LogicStatus(alu, ..) => format!("{}i", alu_name(*alu)),
        Op::Stop(_) => "stop".to_string(),
        Op::Reset => "reset".to_string(),
        Op::Nop => "nop".to_string(),
    }
}

fn count_text(count: &Count) -> String {
    match count {
        Count::Constant(n) => immediate(*n),
        Count::DataRegister(r) => dreg(*r),
    }
}

fn field_text(count: &Count) -> String {
    match count {
        Count::Constant(n) => n.to_string(),
        Count::DataRegister(r) => dreg(*r),
    }
}

fn pair(first: String, second: String) -> String {
    format!("{first},{second}")
}

/// Operands, comma separated, empty when there are none. Branch targets and
/// absolute addresses print as `"$009b32"`; PC-relative operands print their
/// resolved address as `"$00a1b2(pc)"`.
pub fn operands(op: &Op) -> String {
    match op {
        Op::Move(_, src, dst)
        | Op::Alu(_, _, src, dst)
        | Op::Addx(_, src, dst)
        | Op::Subx(_, src, dst)
        | Op::Abcd(src, dst)
        | Op::Sbcd(src, dst)
        | Op::Movep(_, src, dst) => pair(ea_to_string(src), ea_to_string(dst)),
        Op::Movea(_, src, reg)
        | Op::Adda(_, src, reg)
        | Op::Suba(_, src, reg)
        | Op::Cmpa(_, src, reg) => pair(ea_to_string(src), areg(*reg)),
        Op::Moveq(value, reg) => pair(signed_immediate(*value), dreg(*reg)),
        Op::Unary(_, _, ea) | Op::Scc(_, ea) | Op::Jmp(ea) | Op::Jsr(ea) | Op::Pea(ea) => {
            ea_to_string(ea)
        }
        Op::Ext(_, reg) | Op::Swap(reg) => dreg(*reg),
        Op::Shift(_, _, count, ea @ Ea::Register(_)) => pair(count_text(count), ea_to_string(ea)),
        Op::Shift(_, _, _, ea) => ea_to_string(ea),
        Op::Bit(_, count, ea) => pair(count_text(count), ea_to_string(ea)),
        Op::Bitfield {
            operation,
            offset,
            width,
            operand,
        } => {
            let field = format!(
                "{}{{{}:{}}}",
                ea_to_string(operand),
                field_text(offset),
                field_text(width)
            );
            match operation {
                BitfieldOp::Bfextu(reg) | BitfieldOp::Bfexts(reg) | BitfieldOp::Bfffo(reg) => {
                    pair(field, dreg(*reg))
                }
                BitfieldOp::Bfins(reg) => pair(dreg(*reg), field),
                BitfieldOp::Bftst | BitfieldOp::Bfchg | BitfieldOp::Bfclr | BitfieldOp::Bfset => {
                    field
                }
            }
        }
        Op::MulWord(_, ea, reg) | Op::DivWord(_, ea, reg) | Op::Chk(_, ea, reg) => {
            pair(ea_to_string(ea), dreg(*reg))
        }
        Op::MulLong {
            operand, low, high, ..
        } => {
            let result = match high {
                Some(high) => format!("{}:{}", dreg(*high), dreg(*low)),
                None => dreg(*low),
            };
            pair(ea_to_string(operand), result)
        }
        Op::DivLong {
            operand,
            dividend,
            quotient,
            remainder,
            ..
        } => {
            let result = match dividend {
                Dividend::Single(_) if quotient == remainder => dreg(*quotient),
                _ => format!("{}:{}", dreg(*remainder), dreg(*quotient)),
            };
            pair(ea_to_string(operand), result)
        }
        Op::Pack(src, dst, adjust) | Op::Unpk(src, dst, adjust) => [
            ea_to_string(src),
            ea_to_string(dst),
            signed_immediate(*adjust),
        ]
        .join(","),
        Op::Cas(_, registers, ea) => [
            dreg(registers.compare),
            dreg(registers.update),
            ea_to_string(ea),
        ]
        .join(","),
        Op::Cas2(_, first, second) => {
            let compare = format!(
                "{}:{}",
                dreg(first.registers.compare),
                dreg(second.registers.compare)
            );
            let update = format!(
                "{}:{}",
                dreg(first.registers.update),
                dreg(second.registers.update)
            );
            let pointers = format!(
                "({}):({})",
                reg_name(first.address),
                reg_name(second.address)
            );
            [compare, update, pointers].join(",")
        }
        Op::Bounds(_, _, ea, reg) => pair(ea_to_string(ea), reg_name(*reg)),
        Op::Bra(target) | Op::Bsr(target) | Op::Bcc(_, target) => address(i64::from(*target)),
        Op::Dbcc(_, reg, target) => pair(dreg(*reg), address(i64::from(*target))),
        Op::Rts | Op::Rtr | Op::Rte | Op::Trapv | Op::Reset | Op::Nop | Op::Trapcc(_, None) => {
            String::new()
        }
        Op::Rtd(disp) => signed_immediate(*disp),
        Op::Trap(vector) => format!("#{vector}"),
        Op::Trapcc(_, Some((_, value))) => immediate(*value),
        Op::Callm(count, ea) => pair(immediate(*count), ea_to_string(ea)),
        Op::Rtm(reg) => reg_name(*reg),
        Op::Lea(ea, reg) => pair(ea_to_string(ea), areg(*reg)),
        Op::Link(reg, disp) => pair(areg(*reg), signed_immediate(*disp)),
        Op::Unlk(reg) => areg(*reg),
        Op::Exg(left, right) => pair(reg_name(*left), reg_name(*right)),
        Op::Movem(Direction::ToMemory, _, regs, ea) => pair(register_list(regs), ea_to_string(ea)),
        Op::Movem(Direction::FromMemory, _, regs, ea) => {
            pair(ea_to_string(ea), register_list(regs))
        }
        Op::Moves(Direction::ToMemory, _, reg, ea) => pair(reg_name(*reg), ea_to_string(ea)),
        Op::Moves(Direction::FromMemory, _, reg, ea) => pair(ea_to_string(ea), reg_name(*reg)),
        Op::Movec(ControlMove::FromControl, reg, control) => {
            pair(control_name(*control).to_string(), reg_name(*reg))
        }
        Op::Movec(ControlMove::ToControl, reg, control) => {
            pair(reg_name(*reg), control_name(*control).to_string())
        }
        Op::FromStatus(status, ea) => pair(status_name(*status).to_string(), ea_to_string(ea)),
        Op::ToStatus(status, ea) => pair(ea_to_string(ea), status_name(*status).to_string()),
        Op::MoveUsp(ControlMove::FromControl, reg) => pair("usp".to_string(), areg(*reg)),
        Op::MoveUsp(ControlMove::ToControl, reg) => pair(areg(*reg), "usp".to_string()),
        Op::LogicStatus(_, status, value) => {
            pair(immediate(*value), status_name(*status).to_string())
        }
        Op::Stop(value) => immediate(*value),
    }
}

/// `mnemonic` alone, or `mnemonic ^ " " ^ operands`.
pub fn to_string(insn: &Insn) -> String {
    let operands = operands(&insn.op);
    if operands.is_empty() {
        mnemonic(&insn.op)
    } else {
        format!("{} {operands}", mnemonic(&insn.op))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Role {
    Read,
    Write,
    Rmw,
    Call,
    Branch,
    Lea,
}

pub fn role_name(role: Role) -> &'static str {
    match role {
        Role::Read => "read",
        Role::Write => "write",
        Role::Rmw => "rmw",
        Role::Call => "call",
        Role::Branch => "branch",
        Role::Lea => "lea",
    }
}

/// One static memory or code address an instruction names. `target` is the
/// resolved address, folded to 32 bits. It is known for absolute, PC-relative,
/// zero-base and, when `a5` is given, `disp(a5)` operands. `a5_disp` keeps the
/// displacement of `disp(a5)` operands even when `a5` is unknown. `size` is
/// the access width in bytes (0 for code addresses and LEA/PEA). `indexed`
/// marks operands where a run-time index is added to `target`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Reference {
    pub role: Role,
    pub target: Option<u32>,
    pub a5_disp: Option<i64>,
    pub size: u32,
    pub indexed: bool,
}

fn fold32(value: i64) -> u32 {
    (value & 0xffff_ffff) as u32
}

type Static = (Option<u32>, Option<i64>, bool);

/// The static address of an operand and whether an index register is added.
fn static_target(a5: Option<i64>, ea: &Ea) -> Static {
    let from_a5 = |disp: i64| a5.map(|a5| fold32(a5 + disp));
    match ea {
        Ea::Absolute(value) | Ea::PcRel(value) => (Some(*value), None, false),
        Ea::Disp { reg: 5, disp } => (from_a5(*disp), Some(*disp), false),
        Ea::Indexed {
            indirect: Indirect::Direct,
            base,
            disp,
            index,
        } => {
            let indexed = index.is_some();
            match base {
                Base::Suppressed => (Some(fold32(*disp)), None, indexed),
                Base::PcAt(pc) => (Some(fold32(i64::from(*pc) + disp)), None, indexed),
                Base::Areg(5) => (from_a5(*disp), Some(*disp), indexed),
                Base::Areg(_) => (None, None, indexed),
            }
        }
        _ => (None, None, false),
    }
}

fn reference_of(a5: Option<i64>, role: Role, size: u32, ea: &Ea) -> Option<Reference> {
    match static_target(a5, ea) {
        (None, None, _) => None,
        (target, a5_disp, indexed) => Some(Reference {
            role,
            target,
            a5_disp,
            size,
            indexed,
        }),
    }
}

/// Memory operands with how the instruction uses them.
fn accesses(op: &Op) -> Vec<(Role, u32, Ea)> {
    use Role::{Branch, Call, Read, Rmw, Write};
    let bytes = size_bytes;
    match op {
        Op::Move(size, src, dst) => {
            vec![
                (Read, bytes(*size), src.clone()),
                (Write, bytes(*size), dst.clone()),
            ]
        }
        Op::Movea(size, src, _)
        | Op::Adda(size, src, _)
        | Op::Suba(size, src, _)
        | Op::Cmpa(size, src, _) => vec![(Read, bytes(*size), src.clone())],
        Op::Alu(Alu::Cmp, size, src, dst) => {
            vec![
                (Read, bytes(*size), src.clone()),
                (Read, bytes(*size), dst.clone()),
            ]
        }
        Op::Alu(_, size, src, dst) | Op::Addx(size, src, dst) | Op::Subx(size, src, dst) => {
            vec![
                (Read, bytes(*size), src.clone()),
                (Rmw, bytes(*size), dst.clone()),
            ]
        }
        Op::Unary(Unary::Tst, size, ea) => vec![(Read, bytes(*size), ea.clone())],
        Op::Unary(Unary::Clr, size, ea) => vec![(Write, bytes(*size), ea.clone())],
        Op::Unary(Unary::Nbcd | Unary::Tas, _, ea) => vec![(Rmw, 1, ea.clone())],
        Op::Unary(_, size, ea) => vec![(Rmw, bytes(*size), ea.clone())],
        Op::Shift(_, _, _, ea) => vec![(Rmw, 2, ea.clone())],
        Op::Bit(BitOp::Btst, _, ea) => vec![(Read, 1, ea.clone())],
        Op::Bit(_, _, ea) => vec![(Rmw, 1, ea.clone())],
        Op::Bitfield {
            operation:
                BitfieldOp::Bftst | BitfieldOp::Bfextu(_) | BitfieldOp::Bfexts(_) | BitfieldOp::Bfffo(_),
            operand,
            ..
        } => vec![(Read, 1, operand.clone())],
        Op::Bitfield { operand, .. } => vec![(Rmw, 1, operand.clone())],
        Op::MulWord(_, ea, _) | Op::DivWord(_, ea, _) => vec![(Read, 2, ea.clone())],
        Op::MulLong { operand, .. } | Op::DivLong { operand, .. } => {
            vec![(Read, 4, operand.clone())]
        }
        Op::Abcd(src, dst) | Op::Sbcd(src, dst) => {
            vec![(Read, 1, src.clone()), (Rmw, 1, dst.clone())]
        }
        Op::Pack(src, dst, _) | Op::Unpk(src, dst, _) => {
            vec![(Read, 1, src.clone()), (Write, 1, dst.clone())]
        }
        Op::Cas(size, _, ea) => vec![(Rmw, bytes(*size), ea.clone())],
        Op::Chk(size, ea, _) | Op::Bounds(_, size, ea, _) => vec![(Read, bytes(*size), ea.clone())],
        Op::Scc(_, ea) => vec![(Write, 1, ea.clone())],
        Op::Callm(_, ea) => vec![(Read, 1, ea.clone())],
        Op::Bra(target) | Op::Bcc(_, target) | Op::Dbcc(_, _, target) => {
            vec![(Branch, 0, Ea::Absolute(*target))]
        }
        Op::Bsr(target) => vec![(Call, 0, Ea::Absolute(*target))],
        Op::Jmp(ea) => vec![(Branch, 0, ea.clone())],
        Op::Jsr(ea) => vec![(Call, 0, ea.clone())],
        Op::Lea(ea, _) | Op::Pea(ea) => vec![(Role::Lea, 0, ea.clone())],
        Op::Movem(Direction::ToMemory, size, regs, ea) => {
            vec![(Write, bytes(*size) * regs.len() as u32, ea.clone())]
        }
        Op::Movem(Direction::FromMemory, size, regs, ea) => {
            vec![(Read, bytes(*size) * regs.len() as u32, ea.clone())]
        }
        Op::Movep(size, src, dst) => {
            vec![
                (Read, bytes(*size), src.clone()),
                (Write, bytes(*size), dst.clone()),
            ]
        }
        Op::Moves(Direction::ToMemory, size, _, ea) => vec![(Write, bytes(*size), ea.clone())],
        Op::Moves(Direction::FromMemory, size, _, ea) => vec![(Read, bytes(*size), ea.clone())],
        Op::FromStatus(_, ea) => vec![(Write, 2, ea.clone())],
        Op::ToStatus(_, ea) => vec![(Read, 2, ea.clone())],
        Op::Moveq(..)
        | Op::Ext(..)
        | Op::Swap(_)
        | Op::Cas2(..)
        | Op::Rts
        | Op::Rtd(_)
        | Op::Rtr
        | Op::Rte
        | Op::Trap(_)
        | Op::Trapcc(..)
        | Op::Trapv
        | Op::Rtm(_)
        | Op::Link(..)
        | Op::Unlk(_)
        | Op::Exg(..)
        | Op::Movec(..)
        | Op::MoveUsp(..)
        | Op::LogicStatus(..)
        | Op::Stop(_)
        | Op::Reset
        | Op::Nop => Vec::new(),
    }
}

pub fn references(a5: Option<i64>, insn: &Insn) -> Vec<Reference> {
    accesses(&insn.op)
        .into_iter()
        .filter_map(|(role, size, ea)| {
            let mut reference = reference_of(a5, role, size, &ea)?;
            if matches!(role, Role::Call | Role::Branch) {
                reference.target = reference.target.map(physical);
            }
            Some(reference)
        })
        .collect()
}
