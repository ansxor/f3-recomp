use super::sem::Sem;
use super::sprite::groups::Groups;
use crate::base::pc::PcMap;
use crate::discover::selection::{Disposition, Selection};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Reason {
    Fallback,
    UnitHook,
    SpriteReset,
    RamCode,
}

pub type Pins = PcMap<Vec<Reason>>;

pub fn collect(selection: &Selection<'_>, semantics: &PcMap<Sem>, groups: &Groups) -> Pins {
    let (starts, ends) = selection.units.hooks();
    let mut pins = Pins::new();
    for (&pc, (entry, _)) in &selection.entries {
        let mut reasons = Vec::new();
        if matches!(semantics.get(&pc), Some(Sem::Unsupported(_))) {
            reasons.push(Reason::Fallback);
        }
        if starts.contains_key(&pc) || ends.contains_key(&pc) {
            reasons.push(Reason::UnitHook);
        }
        if groups.is_reset(pc) {
            reasons.push(Reason::SpriteReset);
        }
        if matches!(entry, Disposition::Ram(_) | Disposition::RamException(_)) {
            reasons.push(Reason::RamCode);
        }
        if !reasons.is_empty() {
            pins.insert(pc, reasons);
        }
    }
    pins
}
