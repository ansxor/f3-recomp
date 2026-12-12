use std::collections::{BTreeMap, HashSet, VecDeque};

use super::cfg::{Boundary, Cfg};
use super::effects::{self, Effects};
use super::helper::Helper;
use super::runtime_call::RuntimeCall;
use super::sem::{self, BinOp, Expr, Register, Stmt, Width};
use super::semantics;
use crate::base::ccr::{Ccr, Flag};
use crate::base::error::{Error, Result, hex_alt};
use crate::base::image::Image;
use crate::base::pc::{Pc, physical};
use crate::base::quoted;
use crate::config::Cpu;
use crate::discover::program::Program;
use crate::m68k::insn::{Alu, Cond, Control, ControlMove, Insn, Op, Status};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    Proven(Ccr),
    Unknown { handler: Pc, at: Pc, why: String },
}

/// F3 raises levels 2 and 3. Include any other populated autovectors as
/// well. Ignore erased entries on inactive levels. A zero target on an
/// active level uses the uninitialized vector.
pub fn handlers(rom: &Image) -> Vec<Pc> {
    let vector = |slot: u32| rom.u32(4 * slot);
    let mut handlers: Vec<Pc> = (0..8u32)
        .filter_map(|i| {
            let slot = 24 + i;
            let target = vector(slot);
            let active = slot == 26 || slot == 27;
            if target == 0 {
                active.then(|| physical(vector(15)))
            } else if active || target != 0xffff_ffff {
                Some(physical(target))
            } else {
                None
            }
        })
        .collect();
    handlers.sort_unstable();
    handlers.dedup();
    handlers
}

// F3 games run supervisor-only. Assume interrupted code holds no pointers
// below its own stack pointer. The exception frame is pushed below that
// pointer, so only values derived from entry A7 can address it.
// Stack offsets are relative to entry A7. Derived marks a value whose
// offset was lost through arithmetic, a partial register write, or a spill.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Value {
    Unrelated,
    Constant(i64),
    Stack(i64),
    Derived,
}

fn derived(value: Value) -> bool {
    matches!(value, Value::Stack(_) | Value::Derived)
}

/// A total order over registers for the state maps.
fn key(register: Register) -> (u8, u8) {
    match register {
        Register::D(n) => (0, n),
        Register::A(n) => (1, n),
        Register::Usp => (2, 0),
        Register::Sfc => (3, 0),
        Register::Dfc => (4, 0),
        Register::Cacr => (5, 0),
        Register::Vbr => (6, 0),
        Register::Caar => (7, 0),
        Register::Msp => (8, 0),
        Register::Isp => (9, 0),
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct State {
    registers: BTreeMap<(u8, u8), Value>,
    slots: BTreeMap<i64, Value>,
    /// Direct calls in flight: (entry, resume PC, stack slot), most recent last.
    calls: Vec<(Pc, Pc, i64)>,
    inherited: Ccr,
}

fn register(state: &State, reg: Register) -> Value {
    state
        .registers
        .get(&key(reg))
        .copied()
        .unwrap_or(Value::Unrelated)
}

fn combine(left: Value, right: Value) -> Value {
    if derived(left) || derived(right) {
        Value::Derived
    } else {
        Value::Unrelated
    }
}

const ADDRESS_MASK: i64 = 0xffff_ffff;

type Temps = BTreeMap<i64, Value>;

fn value(state: &State, temps: &Temps, expr: &Expr) -> Value {
    match expr {
        Expr::Const(n) => Value::Constant(*n),
        Expr::Reg(reg) => register(state, *reg),
        Expr::Temp(n) => temps.get(n).copied().unwrap_or(Value::Unrelated),
        Expr::Sext(Width::Long, expr) => value(state, temps, expr),
        Expr::Sext(width, expr) => match value(state, temps, expr) {
            Value::Constant(n) => {
                let sign = sem::sign(*width);
                Value::Constant((((n & sem::mask(*width)) ^ sign) - sign) & ADDRESS_MASK)
            }
            v => combine(v, Value::Unrelated),
        },
        Expr::Bin(BinOp::And, left, right)
            if matches!((&**left, &**right), (Expr::Sr, Expr::Const(0x1000))) =>
        {
            Value::Constant(0)
        }
        Expr::Bin(op, left, right) => {
            let left = value(state, temps, left);
            let right = value(state, temps, right);
            match (op, left, right) {
                (BinOp::Add, Value::Stack(a), Value::Constant(b))
                | (BinOp::Add, Value::Constant(b), Value::Stack(a)) => {
                    Value::Stack((a + b) & ADDRESS_MASK)
                }
                (BinOp::Sub, Value::Stack(a), Value::Constant(b)) => {
                    Value::Stack((a - b) & ADDRESS_MASK)
                }
                (BinOp::Eq, Value::Constant(a), Value::Constant(b)) => {
                    Value::Constant(i64::from(a == b))
                }
                (BinOp::Ne, Value::Constant(a), Value::Constant(b)) => {
                    Value::Constant(i64::from(a != b))
                }
                (BinOp::And, v, Value::Constant(mask)) if mask == ADDRESS_MASK => v,
                _ => combine(left, right),
            }
        }
        Expr::Sr | Expr::Ccr | Expr::Supervisor | Expr::Cond(_) | Expr::Flag(_) => Value::Unrelated,
    }
}

fn set_register(state: &State, reg: Register, width: Width, v: Value) -> State {
    let v = match (width, v) {
        (Width::Long, Value::Constant(_)) => Value::Unrelated,
        (Width::Long, _) => v,
        _ => combine(register(state, reg), v),
    };
    let mut state = state.clone();
    match v {
        Value::Unrelated => {
            state.registers.remove(&key(reg));
        }
        _ => {
            state.registers.insert(key(reg), v);
        }
    }
    state
}

// Work RAM is mirrored every 128 KiB. Treat possible mirrors as aliases
// even when the absolute address of entry A7 is unavailable.
const STACK_RAM_MASK: i64 = 0x1ffff;

fn covers(start: i64, length: i64, byte: i64) -> bool {
    ((byte - start) & STACK_RAM_MASK) < length
}

fn overlaps(start: i64, length: i64, other: i64, other_length: i64) -> bool {
    covers(start, length, other) || covers(other, other_length, start)
}

// Saved aliases live in private stack slots. They are inaccessible once
// no register can address the old stack.
fn frame_reachable(state: &State) -> bool {
    state.registers.values().any(|&v| derived(v))
}

pub fn status_logic(op: Alu, immediate: i64) -> Ccr {
    let changed = if op == Alu::And {
        !immediate
    } else {
        immediate
    };
    [
        (Flag::X, 16),
        (Flag::N, 8),
        (Flag::Z, 4),
        (Flag::V, 2),
        (Flag::C, 1),
    ]
    .into_iter()
    .fold(Ccr::NONE, |mask, (flag, bit)| {
        if changed & bit != 0 {
            mask.union(Ccr::singleton(flag))
        } else {
            mask
        }
    })
}

struct Unresolved {
    at: Pc,
    why: String,
}

type Step<T> = std::result::Result<T, Unresolved>;

fn unknown<T>(at: Pc, why: &str) -> Step<T> {
    Err(Unresolved {
        at,
        why: why.to_string(),
    })
}

fn check_read(pc: Pc, addr: Value, length: i64) -> Step<()> {
    match addr {
        Value::Stack(start) if covers(start, length, 1) => {
            unknown(pc, "memory read may observe stacked CCR")
        }
        Value::Derived => unknown(pc, "memory read may observe stacked CCR"),
        _ => Ok(()),
    }
}

fn check_store(pc: Pc, state: &State, start: i64, length: i64) -> Step<()> {
    if state
        .calls
        .iter()
        .any(|&(_, _, slot)| overlaps(start, length, slot, 4))
    {
        return unknown(pc, "store may overwrite a direct-call return address");
    }
    if covers(start, length, 0) || overlaps(start, length, 2, 6) {
        return unknown(pc, "store modifies exception return frame");
    }
    Ok(())
}

fn store(pc: Pc, state: &State, width: Width, addr: Value, v: Value) -> Step<State> {
    let length = sem::bytes(width);
    match addr {
        Value::Stack(start) => {
            check_store(pc, state, start, length)?;
            let mut slots: BTreeMap<i64, Value> = state
                .slots
                .iter()
                .filter_map(|(&slot, &old)| {
                    if !overlaps(start, length, slot, 4) {
                        Some((slot, old))
                    } else if start == slot && length == 4 {
                        None
                    } else {
                        Some((slot, Value::Derived))
                    }
                })
                .collect();
            if derived(v) {
                if width != Width::Long {
                    return unknown(pc, "partial store of a stack-derived value");
                }
                // Caller-owned slots can also be read through pre-existing pointers.
                if !(ADDRESS_MASK - STACK_RAM_MASK..=ADDRESS_MASK - 3).contains(&start) {
                    return unknown(
                        pc,
                        "stack-derived value escapes the handler's private stack",
                    );
                }
                slots.insert(start, v);
            }
            Ok(State {
                slots,
                ..state.clone()
            })
        }
        Value::Derived => unknown(pc, "store through an imprecise stack address"),
        Value::Unrelated | Value::Constant(_) => {
            if derived(v) {
                return unknown(pc, "stack-derived value escapes to memory");
            }
            Ok(state.clone())
        }
    }
}

fn check_status(pc: Pc, status: Value) -> Step<()> {
    match status {
        Value::Constant(sr) if sr & 0x3000 == 0x2000 => Ok(()),
        _ => unknown(pc, "SR write may switch away from the interrupt stack"),
    }
}

fn data_register(n: i64) -> Register {
    Register::D(n as u8)
}

struct Analysis {
    flags: Ccr,
    work: VecDeque<(Pc, State)>,
    seen: HashSet<(Pc, State)>,
}

impl Analysis {
    fn apply_flags(&mut self, state: &State, reads: Ccr, writes: Ccr) -> State {
        self.flags = self.flags.union(state.inherited.inter(reads));
        State {
            inherited: state.inherited.diff(writes),
            ..state.clone()
        }
    }

    fn ordinary(&mut self, state: &State, stmt: &Stmt) -> State {
        let summary = Effects::of_stmt(stmt);
        self.apply_flags(state, summary.reads, summary.writes)
    }

    fn enqueue(&mut self, pc: Pc, state: State) -> Step<()> {
        if (frame_reachable(&state) || state.inherited != Ccr::NONE)
            && !self.seen.contains(&(pc, state.clone()))
        {
            if self.seen.len() >= 100_000 {
                return unknown(pc, "interrupt analysis state limit reached");
            }
            self.seen.insert((pc, state.clone()));
            self.work.push_back((pc, state));
        }
        Ok(())
    }

    fn helper(&self, pc: Pc, state: &State, temps: &Temps, call: &Helper<Expr>) -> Step<State> {
        let eval = |expr: &Expr| value(state, temps, expr);
        match call {
            Helper::Bitfield {
                operation: Expr::Const(op),
                memory: Expr::Const(memory),
                location,
                offset,
                width,
                result_reg: Expr::Const(result),
            } => {
                let (op, memory, result) = (*op, *memory, *result);
                let loc = eval(location);
                match (memory, loc) {
                    (1, Value::Stack(start)) => match (eval(offset), eval(width)) {
                        (Value::Constant(offset), Value::Constant(width)) => {
                            let offset = i64::from(offset as i32);
                            let first = offset >> 3;
                            let length = (((offset & 7) + ((width - 1) & 31)) / 8) + 1;
                            let start = (start + first) & ADDRESS_MASK;
                            check_read(pc, Value::Stack(start), length)?;
                            if [2, 4, 6, 7].contains(&op) {
                                if op == 7 && derived(register(state, data_register(result))) {
                                    return unknown(
                                        pc,
                                        "bitfield stores part of a stack-derived value",
                                    );
                                }
                                check_store(pc, state, start, length)?;
                                if state
                                    .slots
                                    .keys()
                                    .any(|&slot| overlaps(start, length, slot, 4))
                                {
                                    return unknown(
                                        pc,
                                        "bitfield modifies a saved stack-derived value",
                                    );
                                }
                            }
                        }
                        _ => return unknown(pc, "stack bitfield has a variable offset or width"),
                    },
                    (1, Value::Derived) => return unknown(pc, "bitfield may observe stacked CCR"),
                    (1, _) if derived(eval(offset)) => {
                        return unknown(pc, "bitfield offset is stack-derived");
                    }
                    (1, _) if op == 7 && derived(register(state, data_register(result))) => {
                        return unknown(pc, "stack-derived value escapes through a bitfield");
                    }
                    _ => {}
                }
                let input = match (memory, loc) {
                    (0, Value::Constant(reg)) => register(state, data_register(reg)),
                    (1, _) => {
                        if state.slots.is_empty() {
                            Value::Unrelated
                        } else {
                            Value::Derived
                        }
                    }
                    _ => Value::Derived,
                };
                if [1, 3, 5].contains(&op) {
                    Ok(set_register(
                        state,
                        data_register(result),
                        Width::Long,
                        combine(input, eval(offset)),
                    ))
                } else {
                    match (memory, loc) {
                        (0, Value::Constant(reg)) if [2, 4, 6, 7].contains(&op) => {
                            let insert = if op == 7 {
                                register(state, data_register(result))
                            } else {
                                Value::Unrelated
                            };
                            Ok(set_register(
                                state,
                                data_register(reg),
                                Width::Long,
                                combine(input, insert),
                            ))
                        }
                        _ => Ok(state.clone()),
                    }
                }
            }
            Helper::MulLong {
                src,
                low: Expr::Const(low),
                high: Expr::Const(high),
                ..
            } => {
                let v = combine(eval(src), register(state, data_register(*low)));
                let state = set_register(state, data_register(*low), Width::Long, v);
                if *high < 8 {
                    Ok(set_register(&state, data_register(*high), Width::Long, v))
                } else {
                    Ok(state)
                }
            }
            Helper::Btst { .. } | Helper::Shift { .. } => Ok(state.clone()),
            _ => unknown(pc, "unmodelled helper in interrupt handler"),
        }
    }

    fn inspect<'s>(
        &mut self,
        pc: Pc,
        state: &State,
        temps: &Temps,
        stmts: &[&'s Stmt],
    ) -> Step<Vec<State>> {
        let Some((&stmt, rest)) = stmts.split_first() else {
            return Ok(vec![state.clone()]);
        };
        let eval = |expr: &Expr| value(state, temps, expr);
        match stmt {
            Stmt::Let(n, expr) => {
                let v = eval(expr);
                let state = self.ordinary(state, stmt);
                self.inspect(pc, &state, &with(temps, *n, v), rest)
            }
            Stmt::Load(n, width, addr) => {
                let addr = eval(addr);
                check_read(pc, addr, sem::bytes(*width))?;
                let loaded = match addr {
                    Value::Stack(start) => match state.slots.get(&start) {
                        Some(&v) if *width == Width::Long => v,
                        _ => {
                            if state
                                .slots
                                .keys()
                                .any(|&slot| overlaps(start, sem::bytes(*width), slot, 4))
                            {
                                Value::Derived
                            } else {
                                Value::Unrelated
                            }
                        }
                    },
                    _ => Value::Unrelated,
                };
                let state = self.ordinary(state, stmt);
                self.inspect(pc, &state, &with(temps, *n, loaded), rest)
            }
            Stmt::Store(width, addr, v) => {
                let stored = store(pc, state, *width, eval(addr), eval(v))?;
                let state = self.ordinary(&stored, stmt);
                self.inspect(pc, &state, temps, rest)
            }
            Stmt::StoreLongLowFirst(addr, v) => {
                let stored = store(pc, state, Width::Long, eval(addr), eval(v))?;
                let state = self.ordinary(&stored, stmt);
                self.inspect(pc, &state, temps, rest)
            }
            Stmt::SetReg(reg, width, expr) => {
                let updated = set_register(state, *reg, *width, eval(expr));
                let state = self.ordinary(&updated, stmt);
                self.inspect(pc, &state, temps, rest)
            }
            Stmt::If(Expr::Supervisor | Expr::Cond(Cond::T), yes, _)
            | Stmt::If(Expr::Cond(Cond::F), _, yes) => {
                let body: Vec<&Stmt> = yes.iter().chain(rest.iter().copied()).collect();
                self.inspect(pc, state, temps, &body)
            }
            Stmt::If(test, yes, no) => {
                let taken = |branch: &'s Vec<Stmt>| -> Vec<&'s Stmt> {
                    branch.iter().chain(rest.iter().copied()).collect()
                };
                match eval(test) {
                    Value::Constant(n) => {
                        let body = taken(if n == 0 { no } else { yes });
                        self.inspect(pc, state, temps, &body)
                    }
                    _ => {
                        let state = self.apply_flags(state, effects::expr(test), Ccr::NONE);
                        let mut states = self.inspect(pc, &state, temps, &taken(yes))?;
                        states.extend(self.inspect(pc, &state, temps, &taken(no))?);
                        Ok(states)
                    }
                }
            }
            Stmt::Runtime(RuntimeCall::SetSr(expr)) => {
                check_status(pc, eval(expr))?;
                let state = self.apply_flags(state, effects::expr(expr), Ccr::ALL);
                self.inspect(pc, &state, temps, rest)
            }
            Stmt::Runtime(RuntimeCall::ResetDevices) => self.inspect(pc, state, temps, rest),
            Stmt::Helper(call) => {
                let updated = self.helper(pc, state, temps, call)?;
                match call {
                    Helper::Shift {
                        value: shifted,
                        count,
                        result,
                        ..
                    } => {
                        let v = combine(eval(shifted), eval(count));
                        let state = self.ordinary(&updated, stmt);
                        self.inspect(pc, &state, &with(temps, *result, v), rest)
                    }
                    _ => {
                        let state = self.ordinary(&updated, stmt);
                        self.inspect(pc, &state, temps, rest)
                    }
                }
            }
            Stmt::Raise { .. } | Stmt::Repeat(_) => unknown(pc, "handler may raise an exception"),
            Stmt::Stop(resume) => {
                self.enqueue(*resume, state.clone())?;
                Ok(Vec::new())
            }
            Stmt::Flags(_) | Stmt::SetFlags(_) | Stmt::SetCcr(_) | Stmt::Goto(_) => {
                let state = self.ordinary(state, stmt);
                self.inspect(pc, &state, temps, rest)
            }
        }
    }

    fn continue_at(&mut self, at: Pc, pc: Pc, state: State) -> Step<()> {
        match register(&state, Register::A(7)) {
            Value::Derived => return unknown(at, "stack pointer lost"),
            Value::Unrelated | Value::Constant(_) if frame_reachable(&state) => {
                return unknown(at, "stack pointer lost");
            }
            _ => {}
        }
        self.enqueue(pc, state)
    }

    fn follow(&mut self, pc: Pc, node: &super::cfg::Node, state: &State) -> Step<()> {
        for boundary in &node.boundaries {
            match boundary {
                // Feasible raises were checked in the body.
                Boundary::Raises => {}
                Boundary::LeavesNative(target) => self.continue_at(pc, *target, state.clone())?,
                _ => return unknown(pc, "control leaves the handler graph"),
            }
        }
        for &target in &node.succ {
            self.continue_at(pc, target, state.clone())?;
        }
        Ok(())
    }
}

fn with(temps: &Temps, n: i64, v: Value) -> Temps {
    let mut temps = temps.clone();
    temps.insert(n, v);
    temps
}

fn run<'i>(instruction: &dyn Fn(Pc) -> Option<&'i Insn>, cfg: &Cfg, handler: Pc) -> Step<Ccr> {
    let mut analysis = Analysis {
        flags: Ccr::NONE,
        work: VecDeque::new(),
        seen: HashSet::new(),
    };
    let initial = State {
        registers: BTreeMap::from([(key(Register::A(7)), Value::Stack(0))]),
        slots: BTreeMap::new(),
        calls: Vec::new(),
        inherited: Ccr::ALL,
    };
    analysis.enqueue(handler, initial)?;
    while let Some((pc, state)) = analysis.work.pop_front() {
        let (Some(insn), Some(node)) = (instruction(pc), cfg.nodes.get(&pc)) else {
            return unknown(pc, "handler reaches code outside the native graph");
        };
        if !cfg.native(pc) {
            return unknown(pc, "handler reaches code outside the native graph");
        }
        let next = physical(insn.next_address());
        let body = |analysis: &mut Analysis| -> Step<Vec<State>> {
            match semantics::of_insn(insn) {
                sem::Sem::Body(stmts) => {
                    let stmts: Vec<&Stmt> = stmts.iter().collect();
                    analysis.inspect(pc, &state, &Temps::new(), &stmts)
                }
                sem::Sem::Unsupported(why) => unknown(pc, &why),
            }
        };
        match &insn.op {
            // Restoring the original SR to resume interrupted code is not a
            // handler observation of the saved CCR.
            Op::Rte => {
                if !state.calls.is_empty() {
                    return unknown(pc, "exception return with a pending direct call");
                }
                if register(&state, Register::A(7)) != Value::Stack(0) {
                    return unknown(pc, "RTE at a nonzero stack offset");
                }
            }
            Op::Rts | Op::Rtd(_) => match state.calls.last() {
                Some(&(_, resume, slot))
                    if register(&state, Register::A(7)) == Value::Stack(slot) =>
                {
                    for mut after in body(&mut analysis)? {
                        after.calls.pop();
                        analysis.continue_at(pc, resume, after)?;
                    }
                }
                _ => return unknown(pc, "return does not use a saved direct-call address"),
            },
            Op::Bsr(_) | Op::Jsr(_) => match (node.succ.as_slice(), node.boundaries.as_slice()) {
                ([target], []) => {
                    let target = *target;
                    if target == handler || state.calls.iter().any(|&(entry, _, _)| entry == target)
                    {
                        return unknown(pc, "recursive direct call");
                    }
                    for mut after in body(&mut analysis)? {
                        match register(&after, Register::A(7)) {
                            Value::Stack(slot) => {
                                after.calls.push((target, next, slot));
                                analysis.continue_at(pc, target, after)?;
                            }
                            _ => return unknown(pc, "stack pointer lost at direct call"),
                        }
                    }
                }
                _ => return unknown(pc, "cannot resolve call target"),
            },
            Op::Movec(ControlMove::FromControl, _, Control::Msp) => {
                return unknown(pc, "MSP may address a master-mode interrupt frame");
            }
            Op::LogicStatus(op, status, immediate) => {
                let writes = status_logic(*op, *immediate);
                let reads = if writes == Ccr::NONE {
                    Ccr::NONE
                } else {
                    Ccr::ALL
                };
                if *status == Status::Sr {
                    let mode = 0x2000;
                    let mask = 0x3000;
                    let result = match op {
                        Alu::And => mode & immediate,
                        Alu::Or => mode | immediate,
                        Alu::Eor => mode ^ immediate,
                        _ => unreachable!("status logic is AND, OR or EOR"),
                    };
                    check_status(pc, Value::Constant(result & mask))?;
                }
                let after = analysis.apply_flags(&state, reads, writes);
                analysis.follow(pc, node, &after)?;
            }
            // The interrupt mask blocks every level raised on F3, and trace is off.
            Op::Stop(sr) if sr & 0xc700 == 0x0700 => check_status(pc, Value::Constant(*sr))?,
            _ => {
                for after in body(&mut analysis)? {
                    analysis.follow(pc, node, &after)?;
                }
            }
        }
    }
    Ok(analysis.flags)
}

pub fn analyse<'i>(
    instruction: &dyn Fn(Pc) -> Option<&'i Insn>,
    cfg: &Cfg,
    handler: Pc,
) -> Verdict {
    match run(instruction, cfg, handler) {
        Ok(flags) => Verdict::Proven(flags),
        Err(Unresolved { at, why }) => Verdict::Unknown { handler, at, why },
    }
}

/// Analyse one interrupt handler against the retained native graph.
pub fn analyse_handler(program: &Program, cfg: &Cfg, handler: Pc) -> Verdict {
    analyse(&|pc| program.insn(pc), cfg, handler)
}

pub fn observed(program: &Program, cfg: &Cfg) -> Vec<Verdict> {
    handlers(&program.game.rom)
        .into_iter()
        .map(|handler| analyse_handler(program, cfg, handler))
        .collect()
}

pub fn require(
    cpu: &Cpu,
    allow_unproven: bool,
    handlers: &[Pc],
    verdicts: &[Verdict],
) -> Result<String> {
    let unknown: Vec<String> = verdicts
        .iter()
        .filter_map(|verdict| match verdict {
            Verdict::Unknown { handler, at, why } => Some(format!(
                "handler {}, site {}: {why}",
                hex_alt(i64::from(*handler)),
                hex_alt(i64::from(*at))
            )),
            Verdict::Proven(_) => None,
        })
        .collect();
    let undeclared: Vec<String> = handlers
        .iter()
        .zip(verdicts)
        .filter_map(|(handler, verdict)| match verdict {
            Verdict::Proven(flags) if !flags.subset(cpu.interrupt_observes) => Some(format!(
                "handler {} observes {flags}, configure interrupt_observes",
                hex_alt(i64::from(*handler))
            )),
            _ => None,
        })
        .collect();
    let mut overrides = Vec::new();
    if cpu.interrupt_observes_explicit {
        let observes = if cpu.interrupt_observes == Ccr::NONE {
            "none".to_string()
        } else {
            cpu.interrupt_observes.to_string()
        };
        overrides.push(format!("interrupt_observes = {observes}"));
    }
    if let Some(evidence) = &cpu.interrupt_handlers_trusted {
        overrides.push(format!(
            "interrupt_handlers_trusted = {}",
            quoted::json(evidence)
        ));
    }
    let unresolved: Vec<String> = if !unknown.is_empty() && overrides.is_empty() {
        vec![
            "Unproven interrupt handlers".to_string(),
            unknown.join("\n"),
            "Set [cpu] interrupt_observes or interrupt_handlers_trusted with evidence.".to_string(),
        ]
    } else {
        Vec::new()
    };
    let violations: Vec<&String> = undeclared
        .iter()
        .chain(if allow_unproven {
            [].iter()
        } else {
            unresolved.iter()
        })
        .collect();
    if !violations.is_empty() {
        let message: Vec<&str> = violations.iter().map(|issue| issue.as_str()).collect();
        return Err(Error::at("interrupt contract", message.join("\n")));
    }
    if !overrides.is_empty() {
        Ok(overrides.join(", "))
    } else if unresolved.is_empty() {
        Ok("proven".to_string())
    } else {
        eprintln!("warning: {}", unresolved.join("\n"));
        Ok("--allow-unproven-irq".to_string())
    }
}
