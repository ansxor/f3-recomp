use super::code_space::{CodeSpace, Region};
use super::jump_table::{self, JumpTable};
use super::program::{Program, Seeds};
use super::ram_code;
use crate::base::error::{Error, Result, hex_alt};
use crate::base::image::Image;
use crate::base::pc::{Pc, PcMap, PcSet, physical};
use crate::config::{Game, JumpTableSpec};
use crate::m68k::decode::{self, Decoded};
use crate::m68k::flow::Flow;
use crate::m68k::insn::Op;

fn vector_seeds(space: &CodeSpace, rom: &Image) -> Result<PcSet> {
    let mut seeds = PcSet::new();
    for slot in 1..=255u32 {
        let pc = physical(rom.u32(4 * slot));
        if pc >= 0x400 && pc & 1 == 0 {
            match space.region(pc) {
                Region::Rom => {
                    seeds.insert(pc);
                }
                Region::Excluded(_) => {
                    return Err(Error::at(
                        "discovery",
                        format!(
                            "vector {slot} points to excluded PC {}",
                            hex_alt(i64::from(pc))
                        ),
                    ));
                }
                _ => {}
            }
        }
    }
    Ok(seeds)
}

fn decode_rom(space: &CodeSpace, rom: &Image) -> PcMap<Decoded> {
    let mut entries = PcMap::new();
    let mut pc = rom.base;
    while rom.contains(pc) {
        if space.region(pc) == Region::Rom {
            entries.insert(pc, decode::at(rom, pc));
        }
        pc += 2;
    }
    entries
}

/// Decode every aligned PC of the ROM and RAM routines, then collect
/// function seeds and indirect-jump tables.
pub fn all_aligned(
    game: Game,
    entry_points: &[Pc],
    jump_tables: &[JumpTableSpec],
    space: CodeSpace,
) -> Result<Program> {
    let rom = game.rom.clone();
    if rom.len() < 1024 || rom.len() & 1 != 0 {
        return Err(Error::at(
            "discovery",
            "need an even ROM size and a complete vector table",
        ));
    }
    let seeds = Seeds {
        vectors: vector_seeds(&space, &rom)?,
        configured: entry_points.iter().copied().collect(),
        ram_entries: space.ram().iter().map(|routine| routine.entry).collect(),
        ram_exits: ram_code::exits(space.ram()),
    };
    let mut configured = PcMap::new();
    for spec in jump_tables {
        if let Some(table) = jump_table::configured(&space, &rom, spec)? {
            jump_table::check(&table, &space)?;
            configured.insert(spec.address, table);
        }
    }
    let mut decoded = decode_rom(&space, &rom);
    for routine in space.ram() {
        for (&pc, entry) in &routine.decoded {
            if decoded.insert(pc, entry.clone()).is_some() {
                return Err(Error::at(
                    "discovery",
                    format!("overlapping code at {}", hex_alt(i64::from(pc))),
                ));
            }
        }
    }
    let mut functions: PcSet = seeds.vectors.union(&seeds.configured).copied().collect();
    let mut tables: PcMap<JumpTable> = configured;
    for (&pc, entry) in &decoded {
        let Decoded::Insn(insn) = entry else { continue };
        if matches!(insn.op, Op::Bsr(_) | Op::Jsr(_)) {
            functions.extend(
                Flow::of_insn(insn)
                    .targets
                    .into_iter()
                    .filter(|target| decoded.contains_key(target)),
            );
        }
        if tables.contains_key(&pc) || space.region(pc) != Region::Rom {
            continue;
        }
        if let Some(table) = jump_table::scan(&space, insn) {
            jump_table::check(&table, &space)?;
            tables.insert(pc, table);
        }
    }
    Ok(Program {
        game,
        space,
        decoded,
        functions,
        tables,
        seeds,
    })
}

/// The whole discovery pipeline for one game (OCaml `Game.discover`).
pub fn discover(game: Game) -> Result<Program> {
    let ram = ram_code::decode(&game.config.ram_code, &game.rom)?;
    let space = CodeSpace::of_game(&game, ram);
    let entry_points = game.config.discovery.entry_points.clone();
    let jump_tables = game.config.discovery.jump_tables.clone();
    all_aligned(game, &entry_points, &jump_tables, space)
}
