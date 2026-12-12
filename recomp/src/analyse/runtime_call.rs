//! Calls into the machine runtime that change CPU state beyond the register file.

use crate::base::ccr::Ccr;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum RuntimeCall<E> {
    SetSr(E),
    ResetDevices,
}

impl<E> RuntimeCall<E> {
    pub fn abi(&self) -> (&'static str, Vec<&E>) {
        match self {
            RuntimeCall::SetSr(sr) => ("f3_set_sr", vec![sr]),
            RuntimeCall::ResetDevices => ("f3_reset_devices", vec![]),
        }
    }

    pub fn needs_canonical_sr(&self) -> bool {
        true
    }

    pub fn writes(&self) -> Ccr {
        match self {
            RuntimeCall::SetSr(_) => Ccr::ALL,
            RuntimeCall::ResetDevices => Ccr::NONE,
        }
    }
}
