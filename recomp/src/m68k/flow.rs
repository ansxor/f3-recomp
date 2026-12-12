use super::insn::{Bounds, Cond, Ea, Insn, Op, static_address};
use crate::base::pc::{Pc, physical};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Escape {
    Return,
    ExceptionReturn,
    Computed(Ea),
    ModuleCall(Ea),
    Raises,
    Halt,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Flow {
    pub targets: Vec<Pc>,
    pub falls_through: bool,
    pub escape: Option<Escape>,
}

fn next() -> Flow {
    Flow {
        targets: Vec::new(),
        falls_through: true,
        escape: None,
    }
}

fn escape(falls_through: bool, escape: Escape) -> Flow {
    Flow {
        targets: Vec::new(),
        falls_through,
        escape: Some(escape),
    }
}

fn branch(falls_through: bool, target: u32) -> Flow {
    Flow {
        targets: vec![physical(target)],
        falls_through,
        escape: None,
    }
}

fn transfer(ea: &Ea) -> Flow {
    match static_address(ea) {
        Some(target) => branch(false, target),
        None => escape(false, Escape::Computed(ea.clone())),
    }
}

impl Flow {
    /// The successors are immediate transfers. A call's return site belongs to
    /// the caller's analysis, and privilege and bus faults are outside this graph.
    pub fn of_insn(insn: &Insn) -> Flow {
        match &insn.op {
            Op::Bra(target) | Op::Bsr(target) => branch(false, *target),
            Op::Dbcc(Cond::T, _, _) => next(),
            Op::Bcc(_, target) | Op::Dbcc(_, _, target) => branch(true, *target),
            Op::Jmp(ea) | Op::Jsr(ea) => transfer(ea),
            Op::Callm(_, descriptor) => escape(false, Escape::ModuleCall(descriptor.clone())),
            Op::Rts | Op::Rtd(_) | Op::Rtr | Op::Rtm(_) => escape(false, Escape::Return),
            Op::Rte => escape(false, Escape::ExceptionReturn),
            Op::Trap(_) | Op::Trapcc(Cond::T, _) => escape(false, Escape::Raises),
            Op::Trapcc(Cond::F, _) => next(),
            Op::Trapv
            | Op::Trapcc(..)
            | Op::Chk(..)
            | Op::Bounds(Bounds::Check, ..)
            | Op::DivWord(..)
            | Op::DivLong { .. } => escape(true, Escape::Raises),
            Op::Stop(_) => escape(false, Escape::Halt),
            _ => next(),
        }
    }

    pub fn to_tsv(&self) -> String {
        let mut targets = self.targets.clone();
        targets.sort_unstable();
        targets.dedup();
        let mut parts: Vec<String> = targets
            .iter()
            .map(|target| format!("0x{target:06x}"))
            .collect();
        if self.falls_through {
            parts.push("next".to_string());
        }
        if self.escape.is_some() {
            parts.push("escape".to_string());
        }
        match (targets.is_empty(), parts.len()) {
            (true, 0) => "-".to_string(),
            (true, 1) => parts.remove(0),
            _ => format!("branch:{}", parts.join(",")),
        }
    }
}
