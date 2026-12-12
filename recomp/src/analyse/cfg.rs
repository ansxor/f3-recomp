use super::effects::Effects;
use super::pins::{self, Pins};
use super::sem::Sem;
use super::semantics;
use super::sprite::groups::Groups;
use crate::base::ccr::Ccr;
use crate::base::error::{Error, Result, hex_alt};
use crate::base::pc::{Pc, PcMap, physical};
use crate::discover::code_space::Region;
use crate::discover::program::Program;
use crate::discover::selection::{Disposition, Selection};
use crate::m68k::flow::{Escape, Flow};
use crate::m68k::insn::{Insn, privileged};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Boundary {
    Return,
    Computed,
    LeavesNative(Pc),
    Pinned(pins::Reason),
    Raises,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node {
    pub pc: Pc,
    pub effects: Effects,
    pub succ: Vec<Pc>,
    pub boundaries: Vec<Boundary>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cfg {
    pub nodes: PcMap<Node>,
    pub interrupt_observes: Ccr,
}

impl Cfg {
    /// A node exists at `pc` and nothing pins it to the fallback.
    pub fn native(&self, pc: Pc) -> bool {
        self.nodes.get(&pc).is_some_and(|node| {
            !node
                .boundaries
                .iter()
                .any(|boundary| matches!(boundary, Boundary::Pinned(_)))
        })
    }
}

/// The semantic body of every retained instruction that has one.
pub fn semantics(selection: &Selection<'_>) -> PcMap<Sem> {
    selection
        .entries
        .iter()
        .filter_map(|(&pc, (entry, _))| match entry {
            Disposition::Native(insn) | Disposition::Ram(insn) => {
                Some((pc, semantics::of_insn(insn)))
            }
            Disposition::ExceptionEntry(_) | Disposition::RamException(_) => None,
        })
        .collect()
}

pub fn targets(insn: &Insn, flow: &Flow) -> Vec<Pc> {
    let mut targets = flow.targets.clone();
    if flow.falls_through {
        targets.push(physical(insn.next_address()));
    }
    targets.sort_unstable();
    targets.dedup();
    targets
}

pub fn node(native: &dyn Fn(Pc) -> bool, pins: &[pins::Reason], insn: &Insn, sem: &Sem) -> Node {
    let flow = Flow::of_insn(insn);
    let effects = Effects::of_sem(sem);
    let (succ, missing): (Vec<Pc>, Vec<Pc>) =
        targets(insn, &flow).into_iter().partition(|&pc| native(pc));
    let escape = match &flow.escape {
        Some(Escape::Return | Escape::ExceptionReturn) => vec![Boundary::Return],
        Some(Escape::Computed(_) | Escape::ModuleCall(_)) => vec![Boundary::Computed],
        Some(Escape::Raises | Escape::Halt) => vec![Boundary::Raises],
        None if privileged(&insn.op) => vec![Boundary::Raises],
        None => Vec::new(),
    };
    let boundaries = escape
        .into_iter()
        .chain(missing.into_iter().map(Boundary::LeavesNative))
        .chain(pins.iter().map(|&reason| Boundary::Pinned(reason)))
        .collect();
    Node {
        pc: insn.pc,
        effects,
        succ,
        boundaries,
    }
}

pub fn build(selection: &Selection<'_>, semantics: &PcMap<Sem>, pins: &Pins) -> Result<Cfg> {
    let native = |pc: Pc| {
        !pins.contains_key(&pc)
            && matches!(
                selection.entries.get(&pc),
                Some((Disposition::Native(_) | Disposition::Ram(_), _))
            )
    };
    let mut nodes = PcMap::new();
    for (&pc, (entry, _)) in &selection.entries {
        let (Disposition::Native(insn) | Disposition::Ram(insn)) = entry else {
            continue;
        };
        let sem = semantics.get(&pc).ok_or_else(|| {
            Error::at(
                "CFG",
                format!("missing semantics for {}", hex_alt(i64::from(pc))),
            )
        })?;
        let pins = pins.get(&pc).map_or(&[][..], Vec::as_slice);
        nodes.insert(pc, node(&native, pins, insn, sem));
    }
    Ok(Cfg {
        nodes,
        interrupt_observes: selection.config().cpu.interrupt_observes,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Violation {
    InterruptObservers,
    InvalidNode(Pc),
    MissingRamNode(Pc),
    MissingHook(Pc),
}

/// The retained ROM node set comes from selection and can be pruned in slim
/// mode. Verify the induced graph and entries required in every mode.
pub fn check(program: &Program, cfg: &Cfg) -> std::result::Result<(), Vec<Violation>> {
    let config = &program.game.config;
    let (starts, ends) = crate::config::EmitUnits::of_config(config).hooks();
    let hook = |pc: Pc| starts.contains_key(&pc) || ends.contains_key(&pc);
    let native = |pc: Pc| cfg.native(pc);
    let mut violations = Vec::new();
    for (&pc, actual) in &cfg.nodes {
        let Some(insn) = program.insn(pc) else {
            violations.push(Violation::InvalidNode(pc));
            continue;
        };
        let sem = semantics::of_insn(insn);
        let mut pins = Vec::new();
        if matches!(sem, Sem::Unsupported(_)) {
            pins.push(pins::Reason::Fallback);
        }
        if hook(pc) {
            pins.push(pins::Reason::UnitHook);
        }
        if actual
            .boundaries
            .contains(&Boundary::Pinned(pins::Reason::SpriteReset))
        {
            pins.push(pins::Reason::SpriteReset);
        }
        if matches!(program.space.region(pc), Region::Ram(_)) {
            pins.push(pins::Reason::RamCode);
        }
        if *actual != node(&native, &pins, insn, &sem) {
            violations.push(Violation::InvalidNode(pc));
        }
    }
    for (&pc, decoded) in &program.decoded {
        let ram_insn = matches!(program.space.region(pc), Region::Ram(_))
            && matches!(decoded, crate::m68k::decode::Decoded::Insn(_));
        if ram_insn && !cfg.nodes.contains_key(&pc) {
            violations.push(Violation::MissingRamNode(pc));
        } else if hook(pc) && !cfg.nodes.contains_key(&pc) {
            violations.push(Violation::MissingHook(pc));
        }
    }
    if cfg.interrupt_observes != config.cpu.interrupt_observes {
        violations.push(Violation::InterruptObservers);
    }
    if violations.is_empty() {
        Ok(())
    } else {
        Err(violations)
    }
}

pub fn of_selection(selection: &Selection<'_>) -> Result<Cfg> {
    let semantics = semantics(selection);
    let pins = pins::collect(selection, &semantics, &Groups::empty());
    build(selection, &semantics, &pins)
}
