//! How selected entries are packed into generated C functions and shards,
//! and which control transfers can be chained between them.

use std::collections::BTreeMap;

use crate::analyse::cfg;
use crate::analyse::idle_loop::IdleLoop;
use crate::base::error::hex_alt;
use crate::base::pc::{Pc, PcMap};
use crate::discover::code_space::Region;
use crate::discover::selection::{Disposition, Mode, Selection, Tier};
use crate::emit::lowered::Lowered;
use crate::m68k::flow::{Escape, Flow};
use crate::m68k::insn::Op;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Func {
    pub name: String,
    pub tier: Tier,
    pub pcs: Vec<Pc>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Transfer {
    pub direct: Vec<Pc>,
    pub indirect: Vec<Pc>,
    pub dispatch: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shard {
    pub filename: String,
    pub tier: Tier,
    pub functions: Vec<Func>,
}

pub struct Layout<'a> {
    pub selection: &'a Selection<'a>,
    pub lowered: Lowered,
    pub idle: &'a PcMap<IdleLoop>,
    pub shards: Vec<Shard>,
    pub owner: PcMap<String>,
    pub transfers: PcMap<Transfer>,
}

pub const ROM_DISPATCH_LIMIT: Pc = 0x200000;

const FUNCTIONS_PER_SHARD: usize = 128;
const MAX_INDIRECT_CASES: usize = 256;

pub fn native_name(pc: Pc) -> String {
    format!("f3_native_{pc:06x}")
}

pub fn label(pc: Pc) -> String {
    format!("L_{pc:06x}")
}

fn pack(selection: &Selection, max_block: u32, tier: Tier) -> Vec<Func> {
    let mut pages: BTreeMap<u32, Vec<Pc>> = BTreeMap::new();
    let mut ram: Vec<Vec<Pc>> = Vec::new();
    for (&pc, (entry, entry_tier)) in &selection.entries {
        if *entry_tier != tier {
            continue;
        }
        match entry {
            Disposition::Native(_) => pages.entry((pc / 2) / max_block).or_default().push(pc),
            Disposition::Ram(_) | Disposition::RamException(_) => ram.push(vec![pc]),
            Disposition::ExceptionEntry(_) => {}
        }
    }
    pages
        .into_values()
        .chain(ram)
        .map(|pcs| Func {
            name: native_name(pcs[0]),
            tier,
            pcs,
        })
        .collect()
}

fn shard(mode: Mode, tier: Tier, functions: Vec<Func>) -> Vec<Shard> {
    let prefix = match (mode, tier) {
        (Mode::Baseline, _) => "blocks",
        (_, Tier::Hot) => "blocks_hot",
        (_, Tier::Cold) => "blocks_cold",
    };
    let mut functions = functions.into_iter();
    let mut shards = Vec::new();
    loop {
        let chunk: Vec<Func> = functions.by_ref().take(FUNCTIONS_PER_SHARD).collect();
        if chunk.is_empty() {
            return shards;
        }
        let filename = format!("{prefix}_{:04}.c", shards.len());
        shards.push(Shard {
            filename,
            tier,
            functions: chunk,
        });
    }
}

fn transfers(selection: &Selection, owner: &PcMap<String>) -> PcMap<Transfer> {
    let space = &selection.program.space;
    let eligible = |pc: Pc| {
        pc < ROM_DISPATCH_LIMIT
            && owner.contains_key(&pc)
            && matches!(space.region(pc), Region::Rom)
    };
    selection
        .entries
        .iter()
        .filter_map(|(&pc, (entry, _))| match entry {
            Disposition::Native(insn) => {
                let flow = Flow::of_insn(insn);
                let direct: Vec<Pc> = cfg::targets(insn, &flow)
                    .into_iter()
                    .filter(|&t| eligible(t))
                    .collect();
                let computed = matches!(flow.escape, Some(Escape::Computed(_)));
                let indirect = match selection.program.tables.get(&pc) {
                    Some(table) if computed => {
                        let mut cases: Vec<Pc> = table
                            .candidates
                            .iter()
                            .copied()
                            .filter(|&t| eligible(t))
                            .collect();
                        cases.sort_unstable();
                        cases.dedup();
                        cases.truncate(MAX_INDIRECT_CASES);
                        cases
                    }
                    _ => Vec::new(),
                };
                let dispatch = computed || matches!(insn.op, Op::Rts | Op::Rtd(_));
                Some((
                    pc,
                    Transfer {
                        direct,
                        indirect,
                        dispatch,
                    },
                ))
            }
            Disposition::Ram(_) | Disposition::RamException(_) => Some((pc, Transfer::default())),
            Disposition::ExceptionEntry(_) => None,
        })
        .collect()
}

/// The layout invariants that keep RAM code out of chained and dispatched ROM code.
pub fn check(
    is_ram: impl Fn(Pc) -> bool,
    functions: &[Func],
    transfers: &PcMap<Transfer>,
) -> Result<(), String> {
    check_functions(is_ram, functions.iter(), transfers)
}

fn check_functions<'f>(
    is_ram: impl Fn(Pc) -> bool,
    mut functions: impl Iterator<Item = &'f Func> + Clone,
    transfers: &PcMap<Transfer>,
) -> Result<(), String> {
    let ram_function = functions
        .clone()
        .find(|func| func.pcs.len() != 1 && func.pcs.iter().any(|&pc| is_ram(pc)));
    let dispatch_ram = functions.any(|func| {
        func.pcs
            .iter()
            .any(|&pc| is_ram(pc) && pc < ROM_DISPATCH_LIMIT)
    });
    // The last offending transfer in PC order is the one reported.
    let ram_target = transfers
        .iter()
        .filter(|(_, transfer)| {
            transfer.direct.iter().any(|&pc| is_ram(pc))
                || transfer.indirect.iter().any(|&pc| is_ram(pc))
        })
        .map(|(&pc, _)| pc)
        .next_back();
    match (ram_function, ram_target, dispatch_ram) {
        (Some(func), _, _) => Err(format!(
            "{} contains multiple instructions including RAM",
            func.name
        )),
        (None, Some(pc), _) => Err(format!(
            "transfer at {} targets RAM",
            hex_alt(i64::from(pc))
        )),
        (None, None, true) => Err("RAM entry is within the ROM dispatch table".to_string()),
        (None, None, false) => Ok(()),
    }
}

pub fn exception_name(tier: Tier, vector: u32) -> String {
    let suffix = match tier {
        Tier::Hot => "",
        Tier::Cold => "_cold",
    };
    format!("f3_rom_exception_{vector}{suffix}")
}

impl<'a> Layout<'a> {
    pub fn make(
        max_block: u32,
        selection: &'a Selection<'a>,
        idle: &'a PcMap<IdleLoop>,
        lowered: Lowered,
    ) -> Layout<'a> {
        let shards: Vec<Shard> = [Tier::Hot, Tier::Cold]
            .into_iter()
            .flat_map(|tier| shard(selection.mode, tier, pack(selection, max_block, tier)))
            .collect();
        let owner: PcMap<String> = shards
            .iter()
            .flat_map(|shard| &shard.functions)
            .flat_map(|func| func.pcs.iter().map(|&pc| (pc, func.name.clone())))
            .collect();
        let transfers = transfers(selection, &owner);
        Layout {
            selection,
            lowered,
            idle,
            shards,
            owner,
            transfers,
        }
    }

    pub fn functions(&self) -> Vec<&Func> {
        self.shards
            .iter()
            .flat_map(|shard| &shard.functions)
            .collect()
    }

    pub fn is_ram(&self, pc: Pc) -> bool {
        matches!(self.selection.program.space.region(pc), Region::Ram(_))
    }

    pub fn check_layout(&self) -> Result<(), String> {
        let functions = self.shards.iter().flat_map(|shard| shard.functions.iter());
        check_functions(|pc| self.is_ram(pc), functions, &self.transfers)
    }

    pub fn exception_entries(&self) -> Vec<(Tier, u32)> {
        let mut entries: Vec<(Tier, u32)> = self
            .selection
            .entries
            .values()
            .filter_map(|(entry, tier)| match entry {
                Disposition::ExceptionEntry(vector) => Some((*tier, *vector)),
                _ => None,
            })
            .collect();
        entries.sort_unstable_by_key(|&(tier, vector)| (tier == Tier::Cold, vector));
        entries.dedup();
        entries
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn func(pcs: &[Pc]) -> Func {
        Func {
            name: "test".to_string(),
            tier: Tier::Hot,
            pcs: pcs.to_vec(),
        }
    }

    fn is_ram(pc: Pc) -> bool {
        pc >= 0x400000
    }

    #[test]
    fn rejects_ram() {
        let functions = [func(&[0x1000]), func(&[0x400000])];
        let one = |transfer: Transfer| PcMap::from([(0x1000, transfer)]);
        assert!(
            check(
                is_ram,
                &functions,
                &one(Transfer {
                    direct: vec![0x400000],
                    ..Transfer::default()
                })
            )
            .is_err()
        );
        assert!(
            check(
                is_ram,
                &functions,
                &one(Transfer {
                    indirect: vec![0x400000],
                    ..Transfer::default()
                })
            )
            .is_err()
        );
        assert!(check(is_ram, &[func(&[0x400000, 0x400002])], &PcMap::new()).is_err());
        assert!(check(is_ram, &[func(&[0x400000])], &PcMap::new()).is_ok());
    }
}
