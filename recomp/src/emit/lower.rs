//! Lowering of semantic bodies to C statements, specialising flag producers
//! for the flags live after them.

use super::c::{self, BinOp as CBin, Expr as CExpr, Stmt as CStmt, Typ};
use super::memory_path::MemoryPath;
use crate::analyse::effects::{self, Effects};
use crate::analyse::flags::{self, Pending};
use crate::analyse::sem::{self, BinOp, Expr, Producer, Register, Sem, Stmt, Width};
use crate::base::ccr::{Ccr, Flag};
use crate::m68k::insn::Cond;

pub use crate::analyse::liveness::FlagMode;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct Counts {
    pub lazy_producers: usize,
    /// Standalone X writes that accompany producer specialisation.
    pub eager_x_writes: usize,
}

impl Counts {
    pub const NONE: Counts = Counts {
        lazy_producers: 0,
        eager_x_writes: 0,
    };
}

impl std::ops::Add for Counts {
    type Output = Counts;

    fn add(self, other: Counts) -> Counts {
        Counts {
            lazy_producers: self.lazy_producers + other.lazy_producers,
            eager_x_writes: self.eager_x_writes + other.eager_x_writes,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub stmts: Vec<CStmt>,
    /// Union of omitted writes at individual producer sites.
    pub elided: Ccr,
    pub counts: Counts,
}

impl Entry {
    fn plain(stmts: Vec<CStmt>) -> Entry {
        Entry {
            stmts,
            elided: Ccr::NONE,
            counts: Counts::NONE,
        }
    }
}

fn uint(value: i64) -> CExpr {
    CExpr::UInt(value)
}

fn cpu() -> CExpr {
    CExpr::name("cpu")
}

pub fn field(name: &str) -> CExpr {
    CExpr::field(cpu(), name)
}

pub fn call(name: &str, args: Vec<CExpr>) -> CExpr {
    let mut all = vec![cpu()];
    all.extend(args);
    CExpr::call(name, all)
}

pub fn cpu_call(name: &str, args: Vec<CExpr>) -> CStmt {
    CStmt::Expr(call(name, args))
}

pub fn assign(name: &str, value: CExpr) -> CStmt {
    CStmt::Assign(field(name), value)
}

fn flush() -> CStmt {
    cpu_call("f3_cc_flush", vec![])
}

fn tmp(slot: i64) -> String {
    format!("t{slot}")
}

fn decl(slot: i64, value: CExpr) -> CStmt {
    CStmt::Decl(Typ::U32, tmp(slot), value)
}

fn flag_bit(flag: Flag) -> CExpr {
    CExpr::name(match flag {
        Flag::X => "F3_CCR_X",
        Flag::N => "F3_CCR_N",
        Flag::Z => "F3_CCR_Z",
        Flag::V => "F3_CCR_V",
        Flag::C => "F3_CCR_C",
    })
}

fn register(reg: Register) -> CExpr {
    match reg {
        Register::D(n) => CExpr::element(field("d"), uint(i64::from(n))),
        Register::A(n) => CExpr::element(field("a"), uint(i64::from(n))),
        Register::Usp => field("usp"),
        Register::Sfc => field("sfc"),
        Register::Dfc => field("dfc"),
        Register::Cacr => field("cacr"),
        Register::Vbr => field("vbr"),
        Register::Caar => field("caar"),
        Register::Msp => field("msp"),
        Register::Isp => field("ssp"),
    }
}

pub fn condition_code(cond: Cond) -> i64 {
    match cond {
        Cond::T => 0,
        Cond::F => 1,
        Cond::Hi => 2,
        Cond::Ls => 3,
        Cond::Cc => 4,
        Cond::Cs => 5,
        Cond::Ne => 6,
        Cond::Eq => 7,
        Cond::Vc => 8,
        Cond::Vs => 9,
        Cond::Pl => 10,
        Cond::Mi => 11,
        Cond::Ge => 12,
        Cond::Lt => 13,
        Cond::Gt => 14,
        Cond::Le => 15,
    }
}

fn signed_types(width: Width) -> (Typ, Typ) {
    match width {
        Width::Byte => (Typ::U8, Typ::I8),
        Width::Word => (Typ::U16, Typ::I16),
        Width::Long => (Typ::U32, Typ::I32),
    }
}

fn expr_bin(op: BinOp, left: CExpr, right: CExpr) -> CExpr {
    let op = match op {
        BinOp::Add => CBin::Add,
        BinOp::Sub => CBin::Sub,
        BinOp::Mul => CBin::Mul,
        BinOp::And => CBin::And,
        BinOp::Or => CBin::Or,
        BinOp::Xor => CBin::Xor,
        BinOp::Shl => CBin::Shl,
        BinOp::Shr => CBin::Shr,
        BinOp::Sar => {
            return CExpr::cast(
                Typ::U32,
                CExpr::bin(CBin::Shr, CExpr::cast(Typ::I32, left), right),
            );
        }
        BinOp::Eq => CBin::Eq,
        BinOp::Ne => CBin::Ne,
        BinOp::Lt => CBin::Lt,
    };
    CExpr::bin(op, left, right)
}

pub fn expr(value: &Expr) -> CExpr {
    match value {
        Expr::Const(n) => uint(*n),
        Expr::Temp(slot) => CExpr::Name(tmp(*slot)),
        Expr::Reg(reg) => register(*reg),
        Expr::Sr => field("sr"),
        Expr::Ccr => CExpr::bin(CBin::And, field("sr"), uint(0x1f)),
        Expr::Supervisor => CExpr::bin(CBin::And, field("sr"), uint(0x2000)),
        Expr::Flag(flag) => CExpr::bin(
            CBin::Ne,
            CExpr::bin(CBin::And, field("sr"), flag_bit(*flag)),
            uint(0),
        ),
        Expr::Cond(Cond::T) => uint(1),
        Expr::Cond(Cond::F) => uint(0),
        Expr::Cond(cond) => CExpr::call(
            "f3_cond_ccr",
            vec![field("sr"), uint(condition_code(*cond))],
        ),
        Expr::Bin(op, left, right) => expr_bin(*op, expr(left), expr(right)),
        Expr::Sext(width, value) => {
            let (unsigned, signed) = signed_types(*width);
            CExpr::cast(
                Typ::U32,
                CExpr::cast(signed, CExpr::cast(unsigned, expr(value))),
            )
        }
    }
}

fn clear_pending() -> CStmt {
    assign("cc_op", CExpr::name("F3_CC_OP_NONE"))
}

fn set_sr_bits(mask: CExpr, value: CExpr) -> CStmt {
    let kept = CExpr::bin(CBin::And, field("sr"), CExpr::bit_not(mask));
    assign("sr", CExpr::bin(CBin::Or, kept, value))
}

fn bool_bit(flag: Flag, value: &Expr) -> CExpr {
    CExpr::select(expr(value), flag_bit(flag), uint(0))
}

fn install(producer: &Producer) -> Vec<CStmt> {
    let (op, arithmetic) = match producer {
        Producer::Logic { result, width } => {
            return vec![
                assign("cc_result", expr(result)),
                assign("cc_width", uint(sem::bytes(*width))),
                assign("cc_op", CExpr::name("F3_CC_OP_LOGIC")),
            ];
        }
        Producer::Add(arithmetic) => ("ADD", arithmetic),
        Producer::Sub(arithmetic) => ("SUB", arithmetic),
        Producer::Cmp(arithmetic) => ("CMP", arithmetic),
    };
    vec![
        assign("cc_src", expr(&arithmetic.src)),
        assign("cc_dst", expr(&arithmetic.dst)),
        assign("cc_result", expr(&arithmetic.result)),
        assign("cc_width", uint(sem::bytes(arithmetic.width))),
        assign("cc_op", CExpr::Name(format!("F3_CC_OP_{op}"))),
    ]
}

fn complete(pc: CExpr, exit: CStmt) -> Vec<CStmt> {
    vec![
        assign("pc", pc),
        assign("steps", CExpr::bin(CBin::Add, field("steps"), uint(1))),
        exit,
    ]
}

fn or_bits(bits: Vec<CExpr>) -> CExpr {
    let mut bits = bits.into_iter();
    match bits.next() {
        None => uint(0),
        Some(first) => bits.fold(first, |acc, bit| CExpr::bin(CBin::Or, acc, bit)),
    }
}

#[derive(Clone, Copy)]
struct Env {
    flags: FlagMode,
    memory: MemoryPath,
    exit_live: Ccr,
}

impl Env {
    fn store(self, width: Width, addr: CExpr, value: CExpr) -> CStmt {
        cpu_call(&self.memory.store(width), vec![addr, value])
    }

    fn statement(self, live: Ccr, canonical: bool, stmt: &Stmt) -> (Entry, bool) {
        let summary = Effects::of_stmt(stmt);
        let lowered = self.lower(live, stmt);
        let needs_canonical = match stmt {
            Stmt::If(test, _, _) => effects::expr(test) != Ccr::NONE,
            Stmt::Raise { .. } => true,
            Stmt::Repeat(_) => false,
            Stmt::SetFlags(_) => summary.writes != Ccr::ALL || summary.reads != Ccr::NONE,
            _ => summary.reads != Ccr::NONE,
        };
        let mut result = lowered;
        if needs_canonical && !canonical {
            result.stmts.insert(0, flush());
        }
        // Guest memory accesses preserve the pending CCR state. Calls with
        // other effects and control flow conservatively lose the known state.
        let canonical = match stmt {
            Stmt::SetFlags(_) | Stmt::SetCcr(_) => true,
            Stmt::Let(..)
            | Stmt::Load(..)
            | Stmt::Store(..)
            | Stmt::StoreLongLowFirst(..)
            | Stmt::SetReg(..) => canonical || needs_canonical,
            _ => false,
        };
        (result, canonical)
    }

    fn lower(self, live: Ccr, stmt: &Stmt) -> Entry {
        match stmt {
            Stmt::Let(slot, value) => Entry::plain(vec![decl(*slot, expr(value))]),
            Stmt::Load(slot, width, addr) => Entry::plain(vec![decl(
                *slot,
                call(&self.memory.load(*width), vec![expr(addr)]),
            )]),
            Stmt::Store(width, addr, value) => {
                Entry::plain(vec![self.store(*width, expr(addr), expr(value))])
            }
            Stmt::StoreLongLowFirst(addr, value) => {
                let addr = expr(addr);
                let value = expr(value);
                Entry::plain(vec![
                    self.store(
                        Width::Word,
                        CExpr::bin(CBin::Add, addr.clone(), uint(2)),
                        value.clone(),
                    ),
                    self.store(Width::Word, addr, CExpr::bin(CBin::Shr, value, uint(16))),
                ])
            }
            Stmt::SetReg(reg, width, value) => {
                let dest = register(*reg);
                let value = expr(value);
                let value = match width {
                    Width::Long => value,
                    Width::Byte | Width::Word => {
                        let mask = uint(sem::mask(*width));
                        CExpr::bin(
                            CBin::Or,
                            CExpr::bin(CBin::And, dest.clone(), CExpr::bit_not(mask.clone())),
                            CExpr::bin(CBin::And, value, mask),
                        )
                    }
                };
                Entry::plain(vec![CStmt::Assign(dest, value)])
            }
            Stmt::Flags(producer) => {
                let live = if self.flags == FlagMode::Eager {
                    Ccr::ALL
                } else {
                    live
                };
                let flags::Specialised { x, pending } = flags::specialise(producer, live);
                let write_x: Vec<CStmt> = x
                    .iter()
                    .map(|value| set_sr_bits(flag_bit(Flag::X), bool_bit(Flag::X, value)))
                    .collect();
                let (update, materialised) = match &pending {
                    Pending::Keep => (vec![], Ccr::NONE),
                    Pending::Clear => (vec![clear_pending()], Ccr::singleton(Flag::X)),
                    Pending::Install(producer) => {
                        let written = if x.is_some() { Ccr::ALL } else { Ccr::NZVC };
                        (install(producer), written)
                    }
                };
                let counts = Counts {
                    lazy_producers: usize::from(matches!(pending, Pending::Install(_))),
                    eager_x_writes: write_x.len(),
                };
                let mut stmts = update;
                stmts.extend(write_x);
                Entry {
                    stmts,
                    elided: flags::writes(producer).diff(materialised),
                    counts,
                }
            }
            Stmt::SetFlags(values) => {
                let written = or_bits(values.iter().map(|(flag, _)| flag_bit(*flag)).collect());
                let bits = or_bits(
                    values
                        .iter()
                        .map(|(flag, value)| bool_bit(*flag, value))
                        .collect(),
                );
                Entry::plain(vec![set_sr_bits(written, bits), clear_pending()])
            }
            Stmt::SetCcr(value) => Entry::plain(vec![
                set_sr_bits(uint(0x1f), CExpr::bin(CBin::And, expr(value), uint(0x1f))),
                clear_pending(),
            ]),
            Stmt::If(test, yes, no) => {
                let yes = self.sequence(live, yes);
                let no = self.sequence(live, no);
                Entry {
                    stmts: vec![CStmt::If(expr(test), yes.stmts, no.stmts)],
                    elided: yes.elided.union(no.elided),
                    counts: yes.counts + no.counts,
                }
            }
            Stmt::Helper(helper) => {
                let (name, args) = helper.abi();
                let value = call(name, args.into_iter().map(expr).collect());
                Entry::plain(vec![match helper.result() {
                    Some(slot) => decl(slot, value),
                    None => CStmt::Expr(value),
                }])
            }
            Stmt::Runtime(runtime) => {
                let (name, args) = runtime.abi();
                Entry::plain(vec![cpu_call(name, args.into_iter().map(expr).collect())])
            }
            Stmt::Raise { vector, return_pc } => Entry::plain(vec![
                cpu_call(
                    "f3_exception",
                    vec![uint(i64::from(*vector)), uint(i64::from(*return_pc))],
                ),
                CStmt::Return,
            ]),
            Stmt::Goto(addr) => Entry::plain(complete(expr(addr), CStmt::Transfer)),
            Stmt::Stop(next) => {
                let mut stmts = vec![assign("stopped", uint(1))];
                stmts.extend(complete(uint(i64::from(*next)), CStmt::Return));
                Entry::plain(stmts)
            }
            Stmt::Repeat(body) => {
                let body = self.sequence(Ccr::ALL, body);
                Entry {
                    stmts: vec![CStmt::Repeat(body.stmts)],
                    elided: body.elided,
                    counts: body.counts,
                }
            }
        }
    }

    fn sequence(self, live: Ccr, stmts: &[Stmt]) -> Entry {
        let exit = Effects::reading(self.exit_live);
        let mut lives = Vec::with_capacity(stmts.len());
        let mut next = Effects::reading(live);
        for stmt in stmts.iter().rev() {
            lives.push(next.reads);
            next = effects::before(exit, stmt, next);
        }
        lives.reverse();
        let mut result = Entry::plain(vec![]);
        let mut canonical = false;
        for (stmt, live) in stmts.iter().zip(lives) {
            let (head, now_canonical) = self.statement(live, canonical, stmt);
            canonical = now_canonical;
            result.stmts.extend(head.stmts);
            result.elided = result.elided.union(head.elided);
            result.counts = result.counts + head.counts;
        }
        result
    }
}

pub fn entry(
    flags: FlagMode,
    sem: &Sem,
    live_out: Ccr,
    memory: MemoryPath,
) -> Result<Entry, String> {
    match sem {
        Sem::Unsupported(reason) => Err(reason.clone()),
        Sem::Body(stmts) => {
            let env = Env {
                flags,
                memory,
                exit_live: live_out,
            };
            let lowered = env.sequence(live_out, stmts);
            Ok(Entry {
                stmts: c::drop_unused_decls(lowered.stmts),
                ..lowered
            })
        }
    }
}
