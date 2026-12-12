//! Calls into the runtime helpers for operations too wide to inline.

use crate::base::ccr::{Ccr, Flag};
use crate::m68k::insn::Shift;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Helper<E> {
    Btst {
        value: E,
        bit: E,
        bytes: E,
    },
    Shift {
        operation: Shift,
        value: E,
        count: E,
        bytes: E,
        nonzero_count: bool,
        result: i64,
    },
    Bitfield {
        operation: E,
        memory: E,
        location: E,
        offset: E,
        width: E,
        result_reg: E,
    },
    MulLong {
        signed: E,
        src: E,
        low: E,
        high: E,
    },
    DivWord {
        signed: E,
        src: E,
        dst: E,
    },
    DivLong {
        signed: E,
        src: E,
        high: E,
        quotient: E,
        remainder: E,
    },
}

impl<E> Helper<E> {
    /// The C function this call lowers to, and its arguments in order.
    pub fn abi(&self) -> (&'static str, Vec<&E>) {
        match self {
            Helper::Btst { value, bit, bytes } => ("f3_btst", vec![value, bit, bytes]),
            Helper::Shift {
                operation,
                value,
                count,
                bytes,
                ..
            } => {
                let name = match operation {
                    Shift::Asr => "f3_asr",
                    Shift::Asl => "f3_asl",
                    Shift::Lsr => "f3_lsr",
                    Shift::Lsl => "f3_lsl",
                    Shift::Roxr => "f3_roxr",
                    Shift::Roxl => "f3_roxl",
                    Shift::Ror => "f3_ror",
                    Shift::Rol => "f3_rol",
                };
                (name, vec![value, count, bytes])
            }
            Helper::Bitfield {
                operation,
                memory,
                location,
                offset,
                width,
                result_reg,
            } => (
                "f3_bitfield",
                vec![operation, memory, location, offset, width, result_reg],
            ),
            Helper::MulLong {
                signed,
                src,
                low,
                high,
            } => ("f3_multiply_long", vec![signed, src, low, high]),
            Helper::DivWord { signed, src, dst } => ("f3_divide_word", vec![signed, src, dst]),
            Helper::DivLong {
                signed,
                src,
                high,
                quotient,
                remainder,
            } => (
                "f3_divide_long",
                vec![signed, src, high, quotient, remainder],
            ),
        }
    }

    /// ROX consumes X. Divide preserves N and Z on overflow and computes them
    /// on success.
    pub fn reads(&self) -> Ccr {
        match self {
            Helper::Shift {
                operation: Shift::Roxr | Shift::Roxl,
                ..
            } => Ccr::singleton(Flag::X),
            Helper::DivWord { .. } | Helper::DivLong { .. } => {
                Ccr::singleton(Flag::N).union(Ccr::singleton(Flag::Z))
            }
            Helper::Btst { .. }
            | Helper::Shift { .. }
            | Helper::Bitfield { .. }
            | Helper::MulLong { .. } => Ccr::NONE,
        }
    }

    /// Plain rotates preserve X. AS/LS preserve it when the masked count is
    /// zero, whereas ROX consumes X and produces it even at count zero.
    pub fn writes(&self) -> Ccr {
        match self {
            Helper::Btst { .. } => Ccr::singleton(Flag::Z),
            Helper::Shift {
                operation: Shift::Roxr | Shift::Roxl,
                ..
            }
            | Helper::Shift {
                operation: Shift::Asr | Shift::Asl | Shift::Lsr | Shift::Lsl,
                nonzero_count: true,
                ..
            } => Ccr::ALL,
            Helper::Shift { .. } | Helper::Bitfield { .. } | Helper::MulLong { .. } => Ccr::NZVC,
            Helper::DivWord { .. } | Helper::DivLong { .. } => {
                Ccr::singleton(Flag::V).union(Ccr::singleton(Flag::C))
            }
        }
    }

    /// The temporary the helper's result is bound to, if it produces one.
    pub fn result(&self) -> Option<i64> {
        match self {
            Helper::Shift { result, .. } => Some(*result),
            _ => None,
        }
    }
}
