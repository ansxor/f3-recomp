use super::code_space::{CodeSpace, Region};
use super::jump_table::JumpTable;
use super::selection::{ProfileSel, Selection};
use crate::base::error::Result;
use crate::base::pc::{Pc, PcMap, PcSet, physical};
use crate::config::game::Game;
use crate::m68k::decode::Decoded;
use crate::m68k::flow::Flow;
use crate::m68k::insn::Insn;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Seeds {
    pub vectors: PcSet,
    pub configured: PcSet,
    pub ram_entries: PcSet,
    pub ram_exits: PcSet,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Program {
    pub game: Game,
    pub space: CodeSpace,
    pub decoded: PcMap<Decoded>,
    pub functions: PcSet,
    pub tables: PcMap<JumpTable>,
    pub seeds: Seeds,
}

impl Program {
    pub fn insn(&self, pc: Pc) -> Option<&Insn> {
        match self.decoded.get(&pc) {
            Some(Decoded::Insn(insn)) => Some(insn),
            _ => None,
        }
    }

    pub fn flow(&self, pc: Pc) -> Option<Flow> {
        self.insn(pc).map(Flow::of_insn)
    }

    /// Static and indirect-table successors of `instruction` that are
    /// retained decoded ROM instructions below 0x200000, sorted and unique.
    pub fn chain_candidates(
        &self,
        instruction: &Insn,
        flow: &Flow,
        retained: &dyn Fn(Pc) -> bool,
    ) -> Vec<Pc> {
        let eligible = |pc: Pc| {
            pc < 0x200000
                && self.space.region(pc) == Region::Rom
                && retained(pc)
                && self.insn(pc).is_some()
        };
        let mut candidates: Vec<Pc> = Vec::new();
        if flow.falls_through {
            candidates.push(physical(instruction.next_address()));
        }
        candidates.extend(&flow.targets);
        candidates.retain(|&pc| eligible(pc));
        if let Some(table) = self.tables.get(&instruction.pc) {
            candidates.extend(
                table
                    .candidates
                    .iter()
                    .copied()
                    .filter(|&pc| eligible(pc))
                    .take(256),
            );
        }
        candidates.sort_unstable();
        candidates.dedup();
        candidates
    }

    pub fn select(&self, profile: Option<ProfileSel<'_>>) -> Result<Selection<'_>> {
        Selection::of_program(profile, self)
    }
}
