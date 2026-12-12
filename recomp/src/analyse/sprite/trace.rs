//! Forward provenance trace over the decoded ROM: finds the stores that write
//! sprite X/Y words through a cursor register and the record fields they copy.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use crate::analyse::sprite::groups::{
    self, ABSENT, Classification, ClassificationKind, Groups, Lane, Unresolved, Writer,
};
use crate::analyse::sprite::value::{
    Field, Fields, Kind, Offsets, State, Tags, Value, Word, address_kind, hex, ram_address,
    register_name, signed_word, sprite_address, word_mask,
};
use crate::base::error::{Error, Result};
use crate::base::json::{self, Json};
use crate::base::pc::{self, Pc, PcMap, PcSet};
use crate::base::quoted;
use crate::config::Config;
use crate::discover::program::Program;
use crate::m68k::decode::Decoded;
use crate::m68k::insn::{
    self, Alu, Base, Count, Ea, Indirect, Insn, Op, Reg, Shift, Signedness, Size, Status, Unary,
    address,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Seed {
    pub pc: Pc,
    pub lane: Option<Lane>,
}

pub struct Context {
    pub rom_size: usize,
    pub instructions: PcMap<Insn>,
    pub functions: PcSet,
    pub handlers: BTreeMap<i64, PcSet>,
    pub ram_constants: BTreeMap<u32, BTreeSet<u32>>,
    pub work_base: Option<Value>,
}

fn bytes(size: Size) -> i64 {
    match size {
        Size::Byte => 1,
        Size::Word => 2,
        Size::Long => 4,
    }
}

fn addr_register(n: u8) -> u8 {
    State::register(Reg::A(n))
}

fn direct_memory(ea: &Ea) -> Option<(u8, i64)> {
    match ea {
        Ea::Ind(reg) => Some((addr_register(*reg), 0)),
        Ea::Disp { reg, disp } => Some((addr_register(*reg), *disp)),
        _ => None,
    }
}

fn cursor_memory(ea: &Ea) -> Option<(u8, i64)> {
    match ea {
        Ea::Postinc(reg) | Ea::Predec(reg) => Some((addr_register(*reg), 0)),
        ea => direct_memory(ea),
    }
}

fn static_address(ea: &Ea) -> Option<u32> {
    match ea {
        Ea::Absolute(n) | Ea::PcRel(n) => Some(*n),
        _ => None,
    }
}

fn constant_address(state: &State, ea: &Ea) -> Option<u32> {
    match direct_memory(ea) {
        Some((base, disp)) => state.get(base).const32().map(|n| address(n + disp)),
        None => static_address(ea),
    }
}

fn tagged(roots: Fields, kind: Kind, tags: Tags) -> Value {
    Value::uniform(
        kind,
        Word {
            roots,
            tags,
            ..Word::empty()
        },
    )
}

fn read_memory(context: &Context, state: &State, size: Size, ea: &Ea) -> Value {
    match ea {
        Ea::Postinc(reg) | Ea::Predec(reg) => tagged(
            Fields::new(),
            Kind::Stream,
            state.get(addr_register(*reg)).tags().with(Kind::Stream),
        ),
        Ea::Indexed {
            base: Base::Areg(_),
            indirect: Indirect::Pre(_) | Indirect::Post(_),
            ..
        } => tagged(Fields::new(), Kind::Stream, Tags::single(Kind::Stream)),
        Ea::Indexed {
            base: Base::Areg(reg),
            indirect: Indirect::Direct,
            ..
        } => {
            let base = state.get(addr_register(*reg));
            tagged(
                base.provenance(),
                Kind::Index,
                base.tags().with(Kind::Index),
            )
        }
        Ea::Absolute(n) | Ea::PcRel(n) => {
            let kind = address_kind(context.rom_size, *n);
            tagged(Fields::new(), kind, Tags::single(kind))
        }
        _ => match direct_memory(ea) {
            None => tagged(Fields::new(), Kind::Mem, Tags::single(Kind::Mem)),
            Some((base, offset)) => {
                let value = state.get(base);
                let root = base != State::SP
                    && base != State::WORK
                    && !value.is_cursor()
                    && value.const32().is_none()
                    && value.kind != Kind::Rom
                    && value.kind != Kind::Stack;
                if root {
                    if size == Size::Long {
                        Value::words(
                            Word::field(base, offset),
                            Word::field(base, offset + 2),
                            Kind::Mem,
                        )
                    } else {
                        Value::words(Word::empty(), Word::field(base, offset), Kind::Mem)
                    }
                } else {
                    let kind = match value.kind {
                        Kind::Rom | Kind::Ram => value.kind,
                        _ => Kind::Derived,
                    };
                    tagged(value.provenance(), kind, value.tags().with(Kind::Derived))
                }
            }
        },
    }
}

fn operand_value(context: &Context, state: &State, size: Size, ea: &Ea) -> Value {
    match ea {
        Ea::Register(reg) => state.get(State::register(*reg)).clone(),
        Ea::Immediate(n) if size == Size::Long => Value::constant(context.rom_size, *n),
        Ea::Immediate(n) => {
            let mask = if size == Size::Byte { 0xff } else { 0xffff };
            Value::words(
                Word::empty(),
                Word {
                    constant: Some(n & mask),
                    ..Word::empty()
                },
                Kind::Unknown,
            )
        }
        ea => read_memory(context, state, size, ea),
    }
}

fn move_value(
    context: &Context,
    input: &State,
    current: &Value,
    address_register: bool,
    size: Size,
    source: &Ea,
) -> Value {
    let value = operand_value(context, input, size, source);
    match (size, address_register) {
        (Size::Word, true) => {
            Value::words(value.lo.sign_extension(), value.lo.clone(), Kind::Other)
        }
        (Size::Byte | Size::Word, _) => Value::words(current.hi.clone(), value.lo, Kind::Other),
        (Size::Long, _) => match source {
            Ea::Register(_) => value,
            Ea::Immediate(_) => value.without_cursor(),
            ea => match constant_address(input, ea) {
                None => value.without_cursor(),
                Some(addr) => match ea {
                    Ea::Ind(_) | Ea::Disp { .. } | Ea::Absolute(_) => {
                        let offsets = match context.ram_constants.get(&addr) {
                            Some(constants) if constants.iter().all(|&n| sprite_address(n)) => {
                                constants.iter().fold(Offsets::EMPTY, |set, n| {
                                    set.union(Offsets::single(*n & 15))
                                })
                            }
                            _ => Offsets::EMPTY,
                        };
                        value.cursor_offsets(offsets)
                    }
                    _ => value.at_address(addr),
                },
            },
        },
    }
}

fn address_arithmetic(subtract: bool, current: &Value, source_ea: &Ea, source: &Value) -> Value {
    match source_ea {
        Ea::Immediate(delta) => {
            let delta = signed_word(*delta);
            current.bump(if subtract { -delta } else { delta })
        }
        _ => {
            let kind = match current.kind {
                Kind::Param
                | Kind::Mem
                | Kind::Derived
                | Kind::Stream
                | Kind::Ram
                | Kind::Other
                | Kind::Io
                | Kind::Rom => current.kind,
                _ => Value::join_kind(current.kind, source.kind),
            };
            Value::unknown(kind)
        }
    }
}

fn data_arithmetic(subtract: bool, size: Size, current: &Value, source: &Value) -> Value {
    let hi = if size == Size::Long {
        Word::add(subtract, &current.hi, &source.hi)
    } else {
        current.hi.clone()
    };
    Value::words(
        hi,
        Word::add(subtract, &current.lo, &source.lo),
        Value::join_kind(current.kind, source.kind),
    )
}

fn logic(operation: Alu, size: Size, current: &Value, source_ea: &Ea, source: &Value) -> Value {
    let apply = |x: i64, y: i64| match operation {
        Alu::And => x & y,
        Alu::Or => x | y,
        _ => x ^ y,
    };
    let immediate = |word: &Word, mask: i64| Word {
        constant: word.constant.map(|n| apply(n, mask)),
        transformed: true,
        ..word.clone()
    };
    let (hi, lo) = match source_ea {
        Ea::Immediate(n) => {
            let hi = if size == Size::Long {
                immediate(&current.hi, word_mask(n >> 16))
            } else {
                current.hi.clone()
            };
            (
                hi,
                immediate(
                    &current.lo,
                    n & if size == Size::Byte { 0xff } else { 0xffff },
                ),
            )
        }
        _ => {
            let hi = if size == Size::Long {
                current.hi.derive(Some(&source.hi))
            } else {
                current.hi.clone()
            };
            (hi, current.lo.derive(Some(&source.lo)))
        }
    };
    Value::words(hi, lo, Kind::Data)
}

fn multiply_divide(
    context: &Context,
    operation: &dyn Fn(i64, i64) -> Option<i64>,
    current: &Value,
    source: &Value,
) -> Value {
    let constant = match (current.lo.constant, source.lo.constant) {
        (Some(x), Some(y)) => operation(x, y),
        _ => None,
    };
    match constant {
        Some(n) => Value::constant(context.rom_size, n),
        None => Value::words(
            current.hi.derive(None),
            current.lo.derive(Some(&source.lo)),
            Kind::Unknown,
        ),
    }
}

fn shift_value(
    context: &Context,
    operation: Shift,
    size: Size,
    count: Count,
    current: &Value,
) -> Value {
    if let (
        Shift::Lsl | Shift::Asl | Shift::Lsr | Shift::Asr,
        Count::Constant(count),
        Some(value),
    ) = (operation, count, current.lo.constant)
    {
        let count = (count & 63) as u32;
        let shifted = match operation {
            Shift::Lsl | Shift::Asl => ((value as u64) << count) as i64,
            Shift::Lsr => ((value as u64) >> count) as i64,
            _ => {
                let value = if size == Size::Word {
                    signed_word(value)
                } else {
                    value
                };
                value >> count
            }
        };
        return Value::constant(
            context.rom_size,
            if size == Size::Long {
                shifted
            } else {
                word_mask(shifted)
            },
        );
    }
    Value::words(
        current.hi.derive(None),
        current.lo.derive(None),
        Kind::Unknown,
    )
}

fn unary(operation: Unary, size: Size, current: &Value) -> Value {
    let zero = Word {
        constant: Some(0),
        ..Word::empty()
    };
    match operation {
        Unary::Clr => Value::words(
            if size == Size::Long {
                zero.clone()
            } else {
                current.hi.clone()
            },
            zero,
            Kind::Const,
        ),
        Unary::Not => Value::words(current.hi.derive(None), current.lo.derive(None), Kind::Data),
        Unary::Neg | Unary::Negx => {
            let hi = Word {
                transformed: true,
                ..current.hi.clone()
            };
            let lo = Word {
                transformed: true,
                constant: current.lo.constant.map(|n| word_mask(-n)),
                ..current.lo.clone()
            };
            Value::words(hi, lo, Kind::Data)
        }
        Unary::Tst => current.clone(),
        Unary::Nbcd | Unary::Tas => Value::unknown(Kind::Unknown),
    }
}

/// The operand size and up to two effective addresses whose auto-increment
/// side effects the transfer must apply.
fn operands(op: &Op) -> (Size, [Option<&Ea>; 2]) {
    match op {
        Op::Move(size, src, dst)
        | Op::Alu(_, size, src, dst)
        | Op::Addx(size, src, dst)
        | Op::Subx(size, src, dst)
        | Op::Movep(size, src, dst) => (*size, [Some(src), Some(dst)]),
        Op::Movea(size, src, _)
        | Op::Adda(size, src, _)
        | Op::Suba(size, src, _)
        | Op::Cmpa(size, src, _) => (*size, [Some(src), None]),
        Op::Unary(_, size, ea)
        | Op::Shift(_, size, _, ea)
        | Op::Movem(_, size, _, ea)
        | Op::Chk(size, ea, _)
        | Op::Moves(_, size, _, ea)
        | Op::Cas(size, _, ea) => (*size, [Some(ea), None]),
        Op::MulWord(_, ea, _) | Op::DivWord(_, ea, _) => (Size::Word, [Some(ea), None]),
        Op::Abcd(src, dst) | Op::Sbcd(src, dst) | Op::Pack(src, dst, _) | Op::Unpk(src, dst, _) => {
            (Size::Long, [Some(src), Some(dst)])
        }
        Op::Bit(_, _, ea)
        | Op::Lea(ea, _)
        | Op::Pea(ea)
        | Op::Jmp(ea)
        | Op::Jsr(ea)
        | Op::Callm(_, ea)
        | Op::MulLong { operand: ea, .. }
        | Op::DivLong { operand: ea, .. }
        | Op::Bounds(_, _, ea, _)
        | Op::Bitfield { operand: ea, .. } => (Size::Long, [Some(ea), None]),
        Op::FromStatus(_, ea) | Op::ToStatus(_, ea) => (Size::Word, [Some(ea), None]),
        _ => (Size::Long, [None, None]),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    Before,
    After,
}

fn auto_update(stage: Stage, size: Size, state: State, ea: &Ea) -> State {
    match (stage, ea) {
        (Stage::Before, Ea::Predec(reg)) | (Stage::After, Ea::Postinc(reg)) => {
            let index = addr_register(*reg);
            let delta = bytes(size) * if stage == Stage::Before { -1 } else { 1 };
            let bumped = state.get(index).bump(delta);
            state.update(index, bumped)
        }
        _ => state,
    }
}

/// The transfer tracks record fields and sprite cursor positions. It does
/// not simulate the instruction's flags, memory contents or full arithmetic.
fn transfer_with(context: &Context, insn: &Insn, input: &State) -> State {
    let (size, eas) = operands(&insn.op);
    let mut before = input.clone();
    for ea in eas.into_iter().flatten() {
        before = auto_update(Stage::Before, size, before, ea);
    }
    let get = |reg: Reg| before.get(State::register(reg)).clone();
    let put = |reg: Reg, value: Value| before.update(State::register(reg), value);
    let update =
        |reg: Reg, f: &dyn Fn(&Value) -> Value| put(reg, f(before.get(State::register(reg))));
    let source = |size: Size, ea: &Ea| operand_value(context, input, size, ea);
    let unknown = |reg: Reg| put(reg, Value::unknown(Kind::Unknown));
    let arithmetic = |subtract: bool, size: Size, ea: &Ea, reg: Reg| {
        let data = source(size, ea);
        match reg {
            Reg::A(_) => update(reg, &|current| {
                address_arithmetic(subtract, current, ea, &data)
            }),
            Reg::D(_) => update(reg, &|current| {
                data_arithmetic(subtract, size, current, &data)
            }),
        }
    };
    let product = |operation: &dyn Fn(i64, i64) -> Option<i64>, size: Size, ea: &Ea, reg: u8| {
        let data = source(size, ea);
        update(Reg::D(reg), &|current| {
            multiply_divide(context, operation, current, &data)
        })
    };
    let multiply = |sign: Signedness| {
        move |x: i64, y: i64| {
            Some(if sign == Signedness::Signed {
                signed_word(x) * signed_word(y)
            } else {
                x * y
            })
        }
    };
    let after = match &insn.op {
        Op::Move(size, ea, Ea::Register(reg)) => update(*reg, &|current| {
            move_value(context, input, current, false, *size, ea)
        }),
        Op::Movea(size, ea, reg) => update(Reg::A(*reg), &|current| {
            move_value(context, input, current, true, *size, ea)
        }),
        Op::Moveq(n, reg) => put(Reg::D(*reg), Value::constant(context.rom_size, *n)),
        Op::Lea(ea, reg) => {
            let value = match constant_address(input, ea) {
                None => Value::unknown(Kind::Addr),
                Some(addr) => Value::constant(context.rom_size, i64::from(addr)).at_address(addr),
            };
            put(Reg::A(*reg), value)
        }
        Op::Alu(operation @ (Alu::Add | Alu::Sub), size, ea, Ea::Register(reg)) => {
            arithmetic(*operation == Alu::Sub, *size, ea, *reg)
        }
        Op::Adda(size, ea, reg) => arithmetic(false, *size, ea, Reg::A(*reg)),
        Op::Suba(size, ea, reg) => arithmetic(true, *size, ea, Reg::A(*reg)),
        Op::Alu(operation @ (Alu::And | Alu::Or | Alu::Eor), size, ea, Ea::Register(reg)) => {
            let data = source(*size, ea);
            update(*reg, &|current| {
                logic(*operation, *size, current, ea, &data)
            })
        }
        Op::Unary(operation, size, Ea::Register(reg)) => {
            update(*reg, &|current| unary(*operation, *size, current))
        }
        Op::Shift(operation, size, count, Ea::Register(reg)) => update(*reg, &|current| {
            shift_value(context, *operation, *size, *count, current)
        }),
        Op::MulWord(sign, ea, reg) => product(&multiply(*sign), Size::Word, ea, *reg),
        Op::MulLong {
            sign,
            operand,
            low,
            high: None,
        } => product(&multiply(*sign), Size::Long, operand, *low),
        Op::DivWord(sign, ea, reg) => {
            let sign = *sign;
            product(
                &move |x, y| {
                    if sign == Signedness::Unsigned && y != 0 {
                        Some(x / y)
                    } else {
                        None
                    }
                },
                Size::Word,
                ea,
                *reg,
            )
        }
        Op::Bit(
            insn::BitOp::Bchg | insn::BitOp::Bclr | insn::BitOp::Bset,
            _,
            Ea::Register(reg),
        ) => update(*reg, &|value| {
            Value::words(value.hi.derive(None), value.lo.derive(None), Kind::Data)
        }),
        Op::Dbcc(_, reg, _) => update(Reg::D(*reg), &|value| Value {
            lo: Word {
                constant: value.lo.constant.map(|n| word_mask(n - 1)),
                ..value.lo.clone()
            },
            ..value.clone()
        }),
        Op::Ext(_, reg) => update(Reg::D(*reg), &|value| {
            Value::words(value.lo.sign_extension(), value.lo.clone(), Kind::Data)
        }),
        Op::Swap(reg) => update(Reg::D(*reg), &|value| Value {
            hi: value.lo.clone(),
            lo: value.hi.clone(),
            ..value.clone()
        }),
        Op::Exg(a, b) => {
            let swapped = put(*a, get(*b));
            swapped.update(State::register(*b), get(*a))
        }
        Op::Link(reg, _) => put(Reg::A(*reg), Value::unknown(Kind::Stack)),
        Op::Unlk(reg) => put(Reg::A(7), get(Reg::A(*reg))),
        Op::Addx(_, _, Ea::Register(reg))
        | Op::Subx(_, _, Ea::Register(reg))
        | Op::Abcd(_, Ea::Register(reg))
        | Op::Sbcd(_, Ea::Register(reg))
        | Op::Scc(_, Ea::Register(reg))
        | Op::FromStatus(_, Ea::Register(reg)) => unknown(*reg),
        _ => before.clone(),
    };
    match insn.op {
        Op::Jmp(_) | Op::Jsr(_) => after,
        _ => eas.into_iter().flatten().fold(after, |state, ea| {
            auto_update(Stage::After, size, state, ea)
        }),
    }
}

fn add_to_set(map: &mut BTreeMap<u32, BTreeSet<u32>>, key: u32, value: u32) {
    map.entry(key).or_default().insert(value);
}

fn scan_handlers(instructions: &PcMap<Insn>) -> BTreeMap<i64, PcSet> {
    let mut handlers: BTreeMap<i64, PcSet> = BTreeMap::new();
    for insn in instructions.values() {
        if let Op::Move(Size::Long, Ea::Immediate(target), Ea::Disp { disp, .. }) = &insn.op {
            let target = address(*target);
            if instructions.contains_key(&target) {
                handlers.entry(*disp).or_default().insert(target);
            }
        }
    }
    handlers
}

fn scan_work_bases(instructions: &PcMap<Insn>) -> BTreeSet<u32> {
    let mut bases = BTreeSet::new();
    for insn in instructions.values() {
        if let Op::Lea(ea, 5) | Op::Movea(_, ea, 5) = &insn.op
            && let Some(base) = static_address(ea)
            && (0x400000..0x420000).contains(&base)
        {
            bases.insert(base);
        }
    }
    bases
}

fn scan_ram_constants(
    instructions: &PcMap<Insn>,
    work_bases: &BTreeSet<u32>,
) -> BTreeMap<u32, BTreeSet<u32>> {
    let mut summary = BTreeMap::new();
    for insn in instructions.values() {
        if let Op::Move(size, Ea::Immediate(value), destination) = &insn.op {
            let value = match size {
                Size::Byte => (value & 0xff) as u32,
                Size::Word => word_mask(*value) as u32,
                Size::Long => address(*value),
            };
            let addresses: Vec<u32> = match (destination, direct_memory(destination)) {
                (Ea::Absolute(addr), _) => vec![*addr],
                (_, Some((base, disp))) if base == State::WORK => work_bases
                    .iter()
                    .map(|work| address(i64::from(*work) + disp))
                    .collect(),
                _ => Vec::new(),
            };
            for addr in addresses {
                if ram_address(addr) || sprite_address(addr) {
                    add_to_set(&mut summary, addr, value);
                }
            }
        }
    }
    summary
}

impl Context {
    pub fn of_program(program: &Program) -> Context {
        let rom_size = program.game.rom.len();
        let instructions: PcMap<Insn> = program
            .decoded
            .iter()
            .filter_map(|(pc, decoded)| match decoded {
                Decoded::Insn(insn) if (*pc as usize) < rom_size => Some((*pc, insn.clone())),
                _ => None,
            })
            .collect();
        let work_bases = scan_work_bases(&instructions);
        let work_base = work_bases.iter().fold(None, |value: Option<Value>, base| {
            let constant = Value::constant(rom_size, i64::from(*base));
            Some(match value {
                None => constant,
                Some(value) => value.merge(&constant),
            })
        });
        Context {
            rom_size,
            functions: program.functions.clone(),
            work_base,
            handlers: scan_handlers(&instructions),
            ram_constants: scan_ram_constants(&instructions, &work_bases),
            instructions,
        }
    }
}

fn direct_target(context: &Context, op: &Op) -> Option<Pc> {
    let target = match op {
        Op::Bcc(_, pc) | Op::Dbcc(_, _, pc) | Op::Bra(pc) | Op::Bsr(pc) => Some(*pc),
        Op::Jmp(ea) | Op::Jsr(ea) => static_address(ea),
        _ => None,
    };
    target.filter(|pc| (*pc as usize) < context.rom_size && pc & 1 == 0)
}

/// Traverse the same local edges as the provenance analysis's reference.
/// Calls propagate to the callee and return site. A PC-indexed jump table
/// does not use the record-handler assignments collected by scan_handlers.
fn static_successors(context: &Context, insn: &Insn) -> Vec<Pc> {
    let next = insn.pc.saturating_add(insn.length);
    let targets: Vec<Pc> = match &insn.op {
        Op::Jmp(Ea::Indexed {
            base: Base::Areg(_),
            disp,
            indirect: Indirect::Pre(_),
            ..
        })
        | Op::Jsr(Ea::Indexed {
            base: Base::Areg(_),
            disp,
            indirect: Indirect::Pre(_),
            ..
        })
        | Op::Jmp(Ea::Indexed {
            base: Base::Areg(_),
            indirect: Indirect::Post(disp),
            ..
        })
        | Op::Jsr(Ea::Indexed {
            base: Base::Areg(_),
            indirect: Indirect::Post(disp),
            ..
        }) => context
            .handlers
            .get(disp)
            .map(|pcs| pcs.iter().copied().collect())
            .unwrap_or_default(),
        op => direct_target(context, op).into_iter().collect(),
    };
    let mut candidates = match insn.op {
        Op::Rts | Op::Rtd(_) | Op::Rtr | Op::Rte => Vec::new(),
        Op::Bra(_) | Op::Jmp(_) => targets,
        _ => std::iter::once(next).chain(targets).collect(),
    };
    candidates.retain(|pc| (*pc as usize) < context.rom_size);
    candidates.sort_unstable();
    candidates.dedup();
    candidates
}

fn dynamic_successors<'a>(
    context: &Context,
    insn: &Insn,
    state: &State,
    static_targets: &'a [Pc],
) -> Cow<'a, [Pc]> {
    if let Op::Jsr(ea) | Op::Jmp(ea) = &insn.op
        && direct_memory(ea).is_some()
        && let Some(pc) = constant_address(state, ea)
        && context.instructions.contains_key(&pc)
    {
        let mut targets = static_targets.to_vec();
        targets.push(pc);
        targets.sort_unstable();
        targets.dedup();
        return Cow::Owned(targets);
    }
    Cow::Borrowed(static_targets)
}

fn entry_seeds(context: &Context, writers: &PcSet) -> Vec<Pc> {
    let exists = |pc: &Pc| context.instructions.contains_key(pc);
    let functions: PcSet = context.functions.iter().copied().filter(exists).collect();
    let extra: Vec<Pc> = writers
        .iter()
        .copied()
        .filter(|pc| exists(pc) && !functions.contains(pc))
        .collect();
    let seeds: Vec<Pc> = functions.iter().copied().chain(extra).collect();
    if seeds.is_empty() {
        context
            .instructions
            .keys()
            .next()
            .copied()
            .into_iter()
            .collect()
    } else {
        seeds
    }
}

type Graph = HashMap<Pc, Vec<Pc>>;

fn static_graph(context: &Context, seeds: &[Pc]) -> (Graph, HashSet<Pc>) {
    let mut graph: Graph = HashMap::new();
    let mut incoming = HashSet::new();
    let mut pending: Vec<Pc> = seeds.iter().rev().copied().collect();
    while let Some(pc) = pending.pop() {
        if graph.contains_key(&pc) {
            continue;
        }
        let Some(insn) = context.instructions.get(&pc) else {
            continue;
        };
        let targets = static_successors(context, insn);
        for target in &targets {
            incoming.insert(*target);
        }
        pending.extend(targets.iter().rev().copied());
        graph.insert(pc, targets);
    }
    (graph, incoming)
}

struct Solver<'a> {
    context: &'a Context,
    entries: HashMap<Pc, State>,
    queued: HashSet<Pc>,
    queue: Vec<Pc>,
}

impl Solver<'_> {
    fn enqueue(&mut self, pc: Pc) {
        if self.queued.insert(pc) {
            self.queue.push(pc);
        }
    }

    fn propagate(&mut self, pc: Pc, state: &State) {
        if !self.context.instructions.contains_key(&pc) {
            return;
        }
        let state = match &self.context.work_base {
            Some(value) if self.context.functions.contains(&pc) => {
                state.update(State::WORK, value.clone())
            }
            _ => state.clone(),
        };
        match self.entries.get(&pc) {
            None => {
                self.entries.insert(pc, state);
                self.enqueue(pc);
            }
            Some(previous) => {
                if let Some(merged) = previous.merge(&state) {
                    self.entries.insert(pc, merged);
                    self.enqueue(pc);
                }
            }
        }
    }
}

fn solve(context: &Context, writers: &PcSet) -> Result<HashMap<Pc, State>> {
    let seeds = entry_seeds(context, writers);
    // A seeded function with a known incoming edge inherits the caller's
    // state. Mixing in fresh parameters would erase that provenance.
    let (mut graph, incoming) = static_graph(context, &seeds);
    let default = State::default_state(context.work_base.as_ref());
    let mut solver = Solver {
        context,
        entries: HashMap::with_capacity(graph.len()),
        queued: HashSet::with_capacity(seeds.len()),
        queue: Vec::new(),
    };
    for &pc in &seeds {
        if !incoming.contains(&pc) {
            solver.entries.insert(pc, default.clone());
        }
        solver.enqueue(pc);
    }
    let mut transfers = 0u64;
    while let Some(pc) = solver.queue.pop() {
        solver.queued.remove(&pc);
        let Some(state) = solver.entries.get(&pc).cloned() else {
            continue;
        };
        transfers += 1;
        if transfers > 4_000_000 {
            return Err(Error::msg("sprite trace did not converge"));
        }
        let insn = &context.instructions[&pc];
        let static_targets = graph
            .entry(pc)
            .or_insert_with(|| static_successors(context, insn));
        let static_targets = static_targets.clone();
        let output = transfer_with(context, insn, &state);
        for target in dynamic_successors(context, insn, &state, &static_targets).iter() {
            solver.propagate(*target, &output);
        }
    }
    let mut entries = solver.entries;
    for pc in writers {
        if context.instructions.contains_key(pc) {
            entries.entry(*pc).or_insert_with(|| default.clone());
        }
    }
    Ok(entries)
}

#[derive(Clone, Debug)]
enum StoreSource {
    Operand(Ea),
    Status(Status),
}

struct Store {
    size: Size,
    source: Option<StoreSource>,
    destination: Ea,
    mnemonic: &'static str,
    read_modify_write: bool,
}

fn store(op: &Op) -> Option<Store> {
    let make = |mnemonic: &'static str,
                read_modify_write: bool,
                size: Size,
                source: Option<StoreSource>,
                destination: &Ea| {
        match destination {
            Ea::Register(_) | Ea::Immediate(_) => None,
            _ => Some(Store {
                size,
                source,
                destination: destination.clone(),
                mnemonic,
                read_modify_write,
            }),
        }
    };
    let binary = |name: &'static str, size: Size, src: &Ea, dst: &Ea| {
        make(
            name,
            true,
            size,
            Some(StoreSource::Operand(src.clone())),
            dst,
        )
    };
    match op {
        Op::FromStatus(status, dst) => make(
            "move",
            false,
            Size::Word,
            Some(StoreSource::Status(*status)),
            dst,
        ),
        Op::Move(size, src, dst) => make(
            "move",
            false,
            *size,
            Some(StoreSource::Operand(src.clone())),
            dst,
        ),
        Op::Movep(size, src, dst) => make(
            "movep",
            false,
            *size,
            Some(StoreSource::Operand(src.clone())),
            dst,
        ),
        Op::Alu(Alu::Cmp, ..) => None,
        Op::Alu(operation, size, src, dst) => {
            let name = match operation {
                Alu::Add => "add",
                Alu::Sub => "sub",
                Alu::And => "and",
                Alu::Or => "or",
                Alu::Eor => "eor",
                Alu::Cmp => "cmp",
            };
            binary(name, *size, src, dst)
        }
        Op::Addx(size, src, dst) => binary("addx", *size, src, dst),
        Op::Subx(size, src, dst) => binary("subx", *size, src, dst),
        Op::Abcd(src, dst) => make(
            "abcd",
            false,
            Size::Long,
            Some(StoreSource::Operand(src.clone())),
            dst,
        ),
        Op::Sbcd(src, dst) => make(
            "sbcd",
            false,
            Size::Long,
            Some(StoreSource::Operand(src.clone())),
            dst,
        ),
        Op::Unary(operation @ (Unary::Clr | Unary::Tas), size, dst) => make(
            if *operation == Unary::Clr {
                "clr"
            } else {
                "tas"
            },
            false,
            *size,
            None,
            dst,
        ),
        Op::Unary(operation @ (Unary::Neg | Unary::Negx | Unary::Not), size, dst) => {
            let name = match operation {
                Unary::Neg => "neg",
                Unary::Negx => "negx",
                _ => "not",
            };
            make(name, true, *size, None, dst)
        }
        Op::Shift(operation, size, _, dst) => {
            let name = match operation {
                Shift::Asr => "asr",
                Shift::Asl => "asl",
                Shift::Lsr => "lsr",
                Shift::Lsl => "lsl",
                Shift::Roxr => "roxr",
                Shift::Roxl => "roxl",
                Shift::Ror => "ror",
                Shift::Rol => "rol",
            };
            make(name, true, *size, None, dst)
        }
        Op::Bit(
            operation @ (insn::BitOp::Bchg | insn::BitOp::Bclr | insn::BitOp::Bset),
            count,
            dst,
        ) => {
            let name = match operation {
                insn::BitOp::Bchg => "bchg",
                insn::BitOp::Bclr => "bclr",
                _ => "bset",
            };
            let src = match count {
                Count::Constant(n) => Ea::Immediate(*n),
                Count::DataRegister(n) => Ea::Register(Reg::D(*n)),
            };
            binary(name, Size::Byte, &src, dst)
        }
        Op::Scc(cond @ (insn::Cond::T | insn::Cond::F | insn::Cond::Cc), dst) => {
            let name = match cond {
                insn::Cond::T => "st",
                insn::Cond::F => "sf",
                _ => "scc",
            };
            make(name, false, Size::Byte, None, dst)
        }
        _ => None,
    }
}

fn signed_hex(n: i64) -> String {
    if n < 0 {
        format!("-${:x}", -n)
    } else {
        format!("${n:x}")
    }
}

fn describe_ea(ea: &Ea) -> String {
    match ea {
        Ea::Register(reg) => register_name(State::register(*reg)),
        Ea::Ind(reg) => format!("(a{reg})"),
        Ea::Postinc(reg) => format!("(a{reg})+"),
        Ea::Predec(reg) => format!("-(a{reg})"),
        Ea::Disp { reg, disp } => format!("{}(a{reg})", signed_hex(*disp)),
        Ea::Immediate(n) => format!("#{}", signed_hex(*n)),
        Ea::Absolute(n) | Ea::PcRel(n) => signed_hex(i64::from(*n)),
        Ea::Indexed { .. } => "(indexed)".to_string(),
    }
}

fn describe_store(store: &Store) -> String {
    let suffix = match store.size {
        Size::Byte => "b",
        Size::Word => "w",
        Size::Long => "l",
    };
    let mut operands: Vec<String> = store
        .source
        .iter()
        .map(|source| match source {
            StoreSource::Operand(ea) => describe_ea(ea),
            StoreSource::Status(Status::Sr) => "sr".to_string(),
            StoreSource::Status(Status::Ccr) => "ccr".to_string(),
        })
        .collect();
    operands.push(describe_ea(&store.destination));
    format!("{}.{suffix} {}", store.mnemonic, operands.join(", "))
}

fn store_value(context: &Context, state: &State, size: Size, source: &StoreSource) -> Value {
    match source {
        StoreSource::Operand(ea) => operand_value(context, state, size, ea),
        StoreSource::Status(_) => Value::unknown(Kind::Unknown),
    }
}

fn writer_lane(
    lanes: &PcMap<Lane>,
    pc: Pc,
    store: &Store,
    base: u8,
    disp: i64,
    state: &State,
) -> Option<Lane> {
    let cursor = state.get(base);
    match (lanes.get(&pc), store.size) {
        (Some(&lane @ (Lane::X | Lane::Y)), Size::Word) | (Some(&lane @ Lane::XY), Size::Long) => {
            Some(lane)
        }
        _ if cursor.offsets.len() == 1 => {
            let slot = (i64::from(cursor.offsets.min().unwrap_or(0)) + disp) & 15;
            match (store.size, slot) {
                (Size::Word, 4) => Some(Lane::X),
                (Size::Word, 6) => Some(Lane::Y),
                (Size::Long, 4) => Some(Lane::XY),
                _ => None,
            }
        }
        _ => None,
    }
}

fn classify_writer(
    context: &Context,
    pc: Pc,
    store: &Store,
    src: &StoreSource,
    cursor_reg: u8,
    lane: Lane,
    state: &State,
) -> std::result::Result<Writer, Unresolved> {
    let source = store_value(context, state, store.size, src);
    let x_word = if store.size == Size::Long {
        &source.hi
    } else {
        &source.lo
    };
    let y_word = &source.lo;
    let x = if lane == Lane::Y {
        None
    } else {
        x_word.anchor()
    };
    let y = if lane == Lane::X {
        None
    } else {
        y_word.anchor()
    };
    let mut roots: Vec<Field> = x.into_iter().chain(y).collect();
    roots.sort();
    roots.dedup();
    let base = roots.first().map_or(cursor_reg, |field| field.base);
    let unresolved = |reason: String| Unresolved {
        pc,
        cursor_reg,
        base_reg: x.map_or(base, |root| root.base),
        lane,
        destination: describe_ea(&store.destination),
        reason,
    };
    let mut missing = Vec::new();
    if lane != Lane::Y && x.is_none() {
        missing.push(format!("X: {}", x_word.unresolved_reason()));
    }
    if lane != Lane::X && y.is_none() {
        missing.push(format!("Y: {}", y_word.unresolved_reason()));
    }
    if !missing.is_empty() {
        return Err(unresolved(missing.join("; ")));
    }
    if let (Some(x), Some(y)) = (x, y)
        && x.base != y.base
    {
        let fields: Fields = roots.iter().copied().collect();
        return Err(unresolved(format!(
            "ambiguous root base: {}",
            Word::describe_fields(&fields)
        )));
    }
    let offset = |field: Option<Field>| field.map_or(ABSENT, |field| field.offset);
    let rigid = (lane == Lane::Y || x_word.rigid()) && (lane == Lane::X || y_word.rigid());
    Ok(Writer {
        pc,
        cursor_reg,
        base,
        lane,
        x_offset: offset(x),
        y_offset: offset(y),
        group_class: 0,
        rigid,
        root_offsets: roots,
    })
}

fn collect_writers(
    context: &Context,
    entries: &HashMap<Pc, State>,
    lanes: &PcMap<Lane>,
) -> (Vec<Writer>, Vec<Unresolved>) {
    let mut pcs: Vec<Pc> = entries.keys().copied().collect();
    pcs.sort_unstable();
    let mut writers = Vec::new();
    let mut unresolved = Vec::new();
    for pc in pcs {
        let insn = &context.instructions[&pc];
        let state = &entries[&pc];
        let Some(store) = store(&insn.op) else {
            continue;
        };
        let Some(src) = &store.source else { continue };
        let Some((base, disp)) = cursor_memory(&store.destination) else {
            continue;
        };
        let Some(lane) = writer_lane(lanes, pc, &store, base, disp, state) else {
            continue;
        };
        match classify_writer(context, pc, &store, src, base, lane, state) {
            Ok(writer) => writers.push(writer),
            Err(writer) => unresolved.push(writer),
        }
    }
    (groups::assign_classes(writers), unresolved)
}

/// A store whose bytes cover record fields: the first covered `field`, the
/// further covered ones in `more`, and the store's first byte offset `start`.
struct FieldStore<'a> {
    pc: Pc,
    store: &'a Store,
    field: Field,
    more: &'a [Field],
    start: i64,
}

fn field_write(
    context: &Context,
    entries: &HashMap<Pc, State>,
    default: &State,
    covered: &FieldStore,
) -> Classification {
    let FieldStore {
        pc,
        store,
        field,
        more,
        start,
    } = *covered;
    let instruction = describe_store(store);
    let (kind, detail) = match (store.read_modify_write, &store.source) {
        (true, _) => (
            ClassificationKind::Continuation,
            " (read-modify-write of the field)".to_string(),
        ),
        (false, None) => (ClassificationKind::Reset, String::new()),
        (false, Some(source)) => {
            let state = entries.get(&pc).unwrap_or(default);
            let value = store_value(context, state, store.size, source);
            let word = if store.size == Size::Long && field.offset == start {
                &value.hi
            } else {
                &value.lo
            };
            let roots = word.provenance();
            if roots.contains(&field) {
                (ClassificationKind::Continuation, " <- field".to_string())
            } else {
                let same_record =
                    !roots.is_empty() && roots.iter().all(|root| root.base == field.base);
                let projected = roots.len() >= 2 || (roots.len() == 1 && word.transformed);
                let fields = Word::describe_fields(&roots);
                if same_record && word.exact && projected {
                    (
                        ClassificationKind::Continuation,
                        format!(" <- same-record projection from {fields}"),
                    )
                } else {
                    (ClassificationKind::Reset, format!(" <- {fields}"))
                }
            }
        }
    };
    let additional = if more.is_empty() {
        String::new()
    } else {
        let offsets: Vec<String> = more
            .iter()
            .map(|root| {
                let digits = hex(root.offset);
                format!("+0x{}{digits}", if digits.len() < 2 { "0" } else { "" })
            })
            .collect();
        format!(" (also writes {})", offsets.join(", "))
    };
    Classification {
        pc,
        base: field.base,
        offset: field.offset,
        kind,
        evidence: format!("{instruction}{detail}{additional}"),
        instruction,
    }
}

fn classify_fields(
    context: &Context,
    entries: &HashMap<Pc, State>,
    writers: &[Writer],
) -> Vec<Classification> {
    let fields = groups::fields(writers);
    let default = State::default_state(context.work_base.as_ref());
    if fields.is_empty() {
        return Vec::new();
    }
    let mut classifications = Vec::new();
    for (pc, insn) in &context.instructions {
        let Some(store) = store(&insn.op) else {
            continue;
        };
        let Some((base, start)) = direct_memory(&store.destination) else {
            continue;
        };
        let covers = |field: &&Field| {
            base == field.base
                && start <= field.offset
                && field.offset + 2 <= start + bytes(store.size)
                && (field.offset - start) & 1 == 0
        };
        let covered: Vec<Field> = fields.iter().filter(covers).copied().collect();
        if let Some((field, more)) = covered.split_first() {
            let covered = FieldStore {
                pc: *pc,
                store: &store,
                field: *field,
                more,
                start,
            };
            classifications.push(field_write(context, entries, &default, &covered));
        }
    }
    classifications
}

pub fn run(program: &Program, config: &Config, writers: &[Seed]) -> Result<Groups> {
    let context = Context::of_program(program);
    let mut seeds = PcSet::new();
    let mut lanes = PcMap::new();
    for seed in writers {
        let pc = pc::physical(seed.pc);
        if let Some(lane) = seed.lane {
            lanes.insert(pc, lane);
        }
        seeds.insert(pc);
    }
    let entries = solve(&context, &seeds)?;
    let (writers, unresolved) = collect_writers(&context, &entries, &lanes);
    let classifications = classify_fields(&context, &entries, &writers);
    let dispatch_targets: usize = context.handlers.values().map(|targets| targets.len()).sum();
    Ok(Groups::make(
        &config.game.id,
        context.instructions.len(),
        entries.len(),
        dispatch_targets,
        writers,
        unresolved,
        classifications,
    ))
}

/// Read sprite writer seeds: an array of PCs or `{"pc": .., "lane": ..}`
/// objects, or an object whose `writers` member is such an array. Other JSON
/// values on captures are ignored.
pub fn load_writer_seeds(path: &str) -> Result<Vec<Seed>> {
    let fail = |what: String| Error::at(path, what);
    let text = std::fs::read_to_string(path).map_err(|error| fail(error.to_string()))?;
    let data = json::parse(&text)
        .map_err(|message| fail(format!("invalid sprite writers JSON: {message}")))?;
    let records = match &data {
        Json::Array(records) => records.as_slice(),
        Json::Object(_) => match json::member(&data, "writers") {
            Some(Json::Array(records)) => records.as_slice(),
            None => &[],
            Some(_) => return Err(fail("'writers' must be an array".to_string())),
        },
        _ => {
            return Err(fail(
                "sprite writers file must contain an array or an object with 'writers'".to_string(),
            ));
        }
    };
    let lane = |record: &Json| -> Result<Option<Lane>> {
        match json::member(record, "lane") {
            None | Some(Json::Null) => Ok(None),
            Some(Json::String(name)) => match name.to_ascii_uppercase().as_str() {
                "X" => Ok(Some(Lane::X)),
                "Y" => Ok(Some(Lane::Y)),
                "XY" => Ok(Some(Lane::XY)),
                _ => Err(fail(format!(
                    "invalid sprite writer lane {}",
                    quoted::json(name)
                ))),
            },
            Some(_) => Err(fail("invalid sprite writer lane".to_string())),
        }
    };
    let validate = |pc: i64, lane: Option<Lane>| -> Result<Seed> {
        if pc < 0 || pc & 1 != 0 {
            return Err(fail(format!(
                "sprite writer PC must be an even non-negative integer: {pc}"
            )));
        }
        let pc = Pc::try_from(pc)
            .map_err(|_| fail(format!("sprite writer PC exceeds 32 bits: {pc}")))?;
        Ok(Seed { pc, lane })
    };
    records
        .iter()
        .map(|record| match record {
            Json::Number(number) => match number.as_i64() {
                Some(pc) => validate(pc, None),
                None => Err(fail("invalid sprite writer record".to_string())),
            },
            Json::Object(_) => match json::member(record, "pc").and_then(Json::as_i64) {
                Some(pc) => validate(pc, lane(record)?),
                None => Err(fail(
                    "sprite writer PC must be an even non-negative integer".to_string(),
                )),
            },
            _ => Err(fail("invalid sprite writer record".to_string())),
        })
        .collect()
}
