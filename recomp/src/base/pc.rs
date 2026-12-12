use std::collections::{BTreeMap, BTreeSet};

pub type Pc = u32;
pub type PcMap<V> = BTreeMap<Pc, V>;
pub type PcSet = BTreeSet<Pc>;

pub fn physical(pc: Pc) -> Pc {
    pc & 0xff_ffff
}
