//! How a guest memory access reaches the bus.

use crate::analyse::sem::{self, Width};
use crate::analyse::sprite::groups::Groups;
use crate::base::pc::Pc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MemoryPath {
    Inline,
    BusWrites,
}

pub fn at(groups: &Groups, pc: Pc) -> MemoryPath {
    if groups.is_reset(pc) {
        MemoryPath::BusWrites
    } else {
        MemoryPath::Inline
    }
}

fn sized(prefix: &str, width: Width) -> String {
    format!("{prefix}{}", 8 * sem::bytes(width))
}

impl MemoryPath {
    pub fn load(self, width: Width) -> String {
        sized("f3_ld", width)
    }

    pub fn store(self, width: Width) -> String {
        match self {
            MemoryPath::Inline => sized("f3_st", width),
            MemoryPath::BusWrites => sized("f3_write", width),
        }
    }
}
