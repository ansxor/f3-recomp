use super::sem::{BinOp, Expr, Producer, truncate};
use crate::base::ccr::{Ccr, Flag};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pending {
    Keep,
    Clear,
    Install(Producer),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Specialised {
    pub x: Option<Expr>,
    pub pending: Pending,
}

pub fn writes(producer: &Producer) -> Ccr {
    match producer {
        Producer::Logic { .. } | Producer::Cmp(_) => Ccr::NZVC,
        Producer::Add(_) | Producer::Sub(_) => Ccr::ALL,
    }
}

/// Specialise a lazy producer for its live-out set. When X is live, a pending
/// ADD or SUB must materialise the X already stored in SR.
pub fn specialise(producer: &Producer, live: Ccr) -> Specialised {
    let x = if live.inter(Ccr::singleton(Flag::X)) == Ccr::NONE {
        None
    } else {
        match producer {
            Producer::Add(arithmetic) => Some(Expr::bin(
                BinOp::Lt,
                truncate(arithmetic.width, arithmetic.result.clone()),
                truncate(arithmetic.width, arithmetic.src.clone()),
            )),
            Producer::Sub(arithmetic) => Some(Expr::bin(
                BinOp::Lt,
                truncate(arithmetic.width, arithmetic.dst.clone()),
                truncate(arithmetic.width, arithmetic.src.clone()),
            )),
            Producer::Logic { .. } | Producer::Cmp(_) => None,
        }
    };
    let pending = if live.inter(Ccr::NZVC) != Ccr::NONE {
        Pending::Install(producer.clone())
    } else if x.is_some() {
        Pending::Clear
    } else {
        Pending::Keep
    };
    Specialised { x, pending }
}
