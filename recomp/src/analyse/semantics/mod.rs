//! Semantic lowering of decoded instructions into [`Sem`].

pub mod alu;
pub mod arith;
pub mod bits;
pub mod flow;
pub mod move_op;
pub mod ops;

use super::sem::{Sem, Stmt};
use crate::base::pc::Pc;
use crate::m68k::decode::{Decoded, Illegal, MameDefault, Reason};
use crate::m68k::insn::{Insn, Op};
use ops::{Ctx, Res};

type Family = fn(Ctx, &Op) -> Res<Option<Sem>>;

/// Each family module describes the instructions it owns and returns `None`
/// for the rest.
const FAMILIES: [Family; 5] = [
    move_op::of_op,
    alu::of_op,
    bits::of_op,
    arith::of_op,
    flow::of_op,
];

fn describe(ctx: Ctx, op: &Op) -> Res<Option<Sem>> {
    for family in FAMILIES {
        if let Some(sem) = family(ctx, op)? {
            return Ok(Some(sem));
        }
    }
    Ok(None)
}

pub fn of_insn(insn: &Insn) -> Sem {
    let ctx = Ctx {
        pc: insn.pc,
        next: insn.next_address(),
    };
    match describe(ctx, &insn.op) {
        Ok(Some(sem)) => sem,
        Ok(None) => Sem::Unsupported("instruction family is outside the semantic core".to_string()),
        Err(ops::UnsupportedOperand) => {
            Sem::Unsupported("effective address is outside the semantic core".to_string())
        }
    }
}

pub fn of_decoded(pc: Pc, decoded: &Decoded) -> Sem {
    match decoded {
        Decoded::Insn(insn) => of_insn(insn),
        Decoded::Illegal(Illegal {
            reason: Reason::Truncated,
            ..
        }) => Sem::Unsupported("truncated instruction".to_string()),
        Decoded::Illegal(Illegal {
            reason: Reason::MameDefault(MameDefault::MovecControl(_)),
            ..
        }) => flow::invalid_movec(pc),
        Decoded::Illegal(Illegal { vector, .. }) => Sem::Body(vec![Stmt::Raise {
            vector: *vector,
            return_pc: pc,
        }]),
    }
}
