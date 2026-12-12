//! The CCR effects of a semantic body: which flags it reads before writing
//! them, which it always writes, and whether control leaves it.

use super::flags;
use super::sem::{Expr, Producer, Sem, Stmt};
use crate::base::ccr::{Ccr, Flag};
use crate::m68k::insn::Cond;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct Effects {
    pub reads: Ccr,
    pub writes: Ccr,
    pub boundary: bool,
}

impl Effects {
    pub fn new(reads: Ccr, writes: Ccr, boundary: bool) -> Effects {
        Effects {
            reads,
            writes,
            boundary,
        }
    }

    pub fn reading(reads: Ccr) -> Effects {
        Effects {
            reads,
            ..Effects::default()
        }
    }

    pub fn live_in(&self, live_out: Ccr) -> Ccr {
        self.reads.union(live_out.diff(self.writes))
    }

    /// Effects of `self` followed by `next`.
    pub fn then(self, next: Effects) -> Effects {
        Effects {
            reads: Ccr::union(self.reads, next.reads.diff(self.writes)),
            writes: self.writes.union(next.writes),
            boundary: self.boundary || next.boundary,
        }
    }

    pub fn of_stmt(stmt: &Stmt) -> Effects {
        before(Effects::default(), stmt, Effects::default())
    }

    pub fn of_sem(sem: &Sem) -> Effects {
        match sem {
            Sem::Body(stmts) => sequence(Effects::default(), stmts, Effects::default()),
            Sem::Unsupported(_) => Effects::new(Ccr::ALL, Ccr::NONE, true),
        }
    }
}

pub fn condition(cond: Cond) -> Ccr {
    let flag = Ccr::singleton;
    match cond {
        Cond::T | Cond::F => Ccr::NONE,
        Cond::Hi | Cond::Ls => flag(Flag::C).union(flag(Flag::Z)),
        Cond::Cc | Cond::Cs => flag(Flag::C),
        Cond::Ne | Cond::Eq => flag(Flag::Z),
        Cond::Vc | Cond::Vs => flag(Flag::V),
        Cond::Pl | Cond::Mi => flag(Flag::N),
        Cond::Ge | Cond::Lt => flag(Flag::N).union(flag(Flag::V)),
        Cond::Gt | Cond::Le => Ccr::NZVC.diff(flag(Flag::C)),
    }
}

pub fn expr(value: &Expr) -> Ccr {
    match value {
        Expr::Sr | Expr::Ccr => Ccr::ALL,
        Expr::Cond(cond) => condition(*cond),
        Expr::Flag(flag) => Ccr::singleton(*flag),
        Expr::Bin(_, left, right) => expr(left).union(expr(right)),
        Expr::Sext(_, value) => expr(value),
        Expr::Const(_) | Expr::Temp(_) | Expr::Reg(_) | Expr::Supervisor => Ccr::NONE,
    }
}

pub fn expressions<'a>(values: impl IntoIterator<Item = &'a Expr>) -> Ccr {
    values
        .into_iter()
        .fold(Ccr::NONE, |reads, value| reads.union(expr(value)))
}

pub fn producer(value: &Producer) -> Ccr {
    match value {
        Producer::Logic { result, .. } => expr(result),
        Producer::Add(arithmetic) | Producer::Sub(arithmetic) | Producer::Cmp(arithmetic) => {
            expressions([&arithmetic.src, &arithmetic.dst, &arithmetic.result])
        }
    }
}

/// Effects of `stmt` followed by `next`; `exit` stands for whatever follows a
/// constant jump out of the body.
pub fn before(exit: Effects, stmt: &Stmt, next: Effects) -> Effects {
    match stmt {
        Stmt::Let(_, value) | Stmt::Load(_, _, value) | Stmt::SetReg(_, _, value) => {
            Effects::reading(expr(value)).then(next)
        }
        Stmt::Store(_, addr, value) | Stmt::StoreLongLowFirst(addr, value) => {
            Effects::reading(expressions([addr, value])).then(next)
        }
        Stmt::Flags(value) => Effects::new(producer(value), flags::writes(value), false).then(next),
        Stmt::SetFlags(values) => {
            let writes = values.iter().fold(Ccr::NONE, |flags, (flag, _)| {
                flags.union(Ccr::singleton(*flag))
            });
            Effects::new(
                expressions(values.iter().map(|(_, value)| value)),
                writes,
                false,
            )
            .then(next)
        }
        Stmt::SetCcr(value) => Effects::new(expr(value), Ccr::ALL, false).then(next),
        Stmt::If(Expr::Cond(Cond::T), yes, _) => sequence(exit, yes, next),
        Stmt::If(Expr::Cond(Cond::F), _, no) => sequence(exit, no, next),
        Stmt::If(test, yes, no) => {
            let yes = sequence(exit, yes, next);
            let no = sequence(exit, no, next);
            Effects {
                reads: expr(test).union(yes.reads.union(no.reads)),
                writes: yes.writes.inter(no.writes),
                boundary: yes.boundary || no.boundary,
            }
        }
        Stmt::Helper(call) => {
            let (_, args) = call.abi();
            let reads = call.reads().union(expressions(args));
            Effects::new(reads, call.writes(), false).then(next)
        }
        Stmt::Runtime(call) => {
            let (_, args) = call.abi();
            let reads = if call.needs_canonical_sr() {
                Ccr::ALL
            } else {
                expressions(args)
            };
            Effects::new(reads, call.writes(), false).then(next)
        }
        Stmt::Raise { .. } => Effects::new(Ccr::ALL, Ccr::NONE, true),
        Stmt::Goto(Expr::Const(_)) => exit,
        Stmt::Goto(value) => Effects::new(expr(value), Ccr::NONE, true).then(exit),
        Stmt::Stop(_) => Effects {
            boundary: true,
            ..exit
        },
        Stmt::Repeat(_) => Effects::new(Ccr::ALL, Ccr::NONE, true),
    }
}

pub fn sequence(exit: Effects, stmts: &[Stmt], next: Effects) -> Effects {
    stmts
        .iter()
        .rev()
        .fold(next, |next, stmt| before(exit, stmt, next))
}
