use super::code_space::{CodeSpace, Region};
use crate::base::error::{Error, Result, hex_alt};
use crate::base::image::Image;
use crate::base::pc::{Pc, physical};
use crate::config::JumpTableSpec;
use crate::m68k::decode::{self, Decoded};
use crate::m68k::flow::{Escape, Flow};
use crate::m68k::insn::{Alu, Base, Cond, Ea, Index, Indirect, Insn, Op, Reg, Size, address};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Scan {
    RelativeWords,
    AbsolutePointers,
    RegisterPointers,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Evidence {
    Configured,
    Bounded { compare_pc: Pc, limit: i64 },
    Heuristic(Scan),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct JumpTable {
    pub site: Pc,
    pub candidates: Vec<Pc>,
    pub evidence: Evidence,
}

/// Fold an i64 address to the 24-bit physical bus address.
fn phys(value: i64) -> Pc {
    physical((value & 0xffff_ffff) as Pc)
}

fn read_insn(space: &CodeSpace, pc: i64) -> Option<Insn> {
    let pc = Pc::try_from(pc).ok()?;
    let image = space.image_at(pc)?;
    match decode::at(image, pc) {
        Decoded::Insn(insn) => Some(insn),
        Decoded::Illegal(_) => None,
    }
}

fn target(space: &CodeSpace, pc: Pc) -> bool {
    pc & 1 == 0 && space.region(pc) == Region::Rom && read_insn(space, i64::from(pc)).is_some()
}

fn indexed_base(base: Base) -> Option<i64> {
    match base {
        Base::PcAt(pc) => Some(i64::from(pc)),
        Base::Suppressed => Some(0),
        Base::Areg(_) => None,
    }
}

fn relative_words(image: &Image, table: Pc) -> Vec<Pc> {
    if !image.contains_range(table, 2) {
        return Vec::new();
    }
    let first = i64::from(image.s16(table));
    if first <= 0 || first > 0x7000 {
        return Vec::new();
    }
    let available = (i64::from(image.base) + image.len() as i64 - i64::from(table)) / 2;
    let count = 128.min((first / 2).min(available));
    let offsets: Vec<i64> = (0..count)
        .map(|i| i64::from(image.s16(table + (i as u32) * 2)))
        .collect();
    let minimum = offsets
        .iter()
        .fold(first, |m, &off| if off > 0 { m.min(off) } else { m });
    offsets
        .into_iter()
        .take((minimum / 2) as usize)
        .filter_map(|off| {
            let pc = phys(i64::from(table) + off);
            (off != -1 && pc >= 0x400).then_some(pc)
        })
        .collect()
}

fn absolute_pointers(
    space: &CodeSpace,
    image: &Image,
    table: Pc,
    outer: i64,
    count: i64,
) -> Vec<Pc> {
    // The ROM vector header is not evidence of an indexed pointer table.
    if table < 0x400 {
        return Vec::new();
    }
    let mut pcs = Vec::new();
    let mut slot = i64::from(table);
    let mut stop = i64::from(image.base) + image.len() as i64;
    let mut remaining = count;
    loop {
        if remaining == 0 || slot + 4 > stop || !image.contains_range(slot as Pc, 4) {
            return pcs;
        }
        let pc = address(i64::from(image.u32(slot as Pc)) + outer);
        // A heuristic must not turn arbitrary data into plausible pointers.
        if pc != physical(pc) || pc < 0x400 || !target(space, pc) {
            return pcs;
        }
        if pc >= table {
            stop = stop.min(i64::from(pc));
        }
        slot += 4;
        remaining -= 1;
        pcs.push(pc);
    }
}

fn register_table(space: &CodeSpace, insn: &Insn, ea: &Ea) -> Option<Pc> {
    let mut load_end = i64::from(insn.pc);
    let mut remaining = 2;
    while remaining > 0 {
        match read_insn(space, load_end - 2) {
            Some(Insn { op: Op::Nop, .. }) => {
                load_end -= 2;
                remaining -= 1;
            }
            _ => break,
        }
    }
    let loaded = read_insn(space, load_end - 4)?;
    if loaded.length != 4 {
        return None;
    }
    let (reg, source, dst) = match (ea, &loaded.op) {
        (Ea::Ind(reg), Op::Movea(Size::Long, source, dst)) => (*reg, source, *dst),
        (
            Ea::Indexed {
                base: Base::Areg(reg),
                disp: 0,
                index: None,
                indirect: Indirect::Pre(0),
            },
            Op::Lea(source, dst),
        ) => (*reg, source, *dst),
        _ => return None,
    };
    match source {
        Ea::Indexed {
            base: Base::PcAt(base),
            disp,
            indirect: Indirect::Direct,
            ..
        } if reg == dst => Some(phys(i64::from(*base) + disp)),
        _ => None,
    }
}

/// CMP.L #max,Dn; BHI away; JMP ([table,Dn.L*4],outer). The evidence
/// describes the fallthrough from the guard. Computed entries can bypass
/// that guard, so every emitted case still tests the runtime PC.
fn bound(space: &CodeSpace, insn: &Insn, ea: &Ea) -> Option<(Pc, i64)> {
    let Ea::Indexed {
        index:
            Some(Index {
                reg: Reg::D(reg),
                long: true,
                scale: 4,
            }),
        indirect: Indirect::Pre(_),
        ..
    } = ea
    else {
        return None;
    };
    [2i64, 4, 6].into_iter().find_map(|branch_size| {
        let branch_pc = i64::from(insn.pc) - branch_size;
        let compare_pc = branch_pc - 6;
        let compare = read_insn(space, compare_pc)?;
        let branch = read_insn(space, branch_pc)?;
        match (&compare.op, &branch.op) {
            (
                Op::Alu(Alu::Cmp, Size::Long, Ea::Immediate(max_index), Ea::Register(Reg::D(dst))),
                Op::Bcc(Cond::Hi, away),
            ) if compare.length == 6
                && reg == dst
                && i64::from(branch.length) == branch_size
                && physical(*away) != insn.pc
                && (0..64).contains(max_index) =>
            {
                Some((compare_pc as Pc, max_index + 1))
            }
            _ => None,
        }
    })
}

fn computed(insn: &Insn) -> Option<Ea> {
    match Flow::of_insn(insn).escape {
        Some(Escape::Computed(ea)) => Some(ea),
        _ => None,
    }
}

fn sorted_targets(space: &CodeSpace, pcs: impl IntoIterator<Item = Pc>) -> Vec<Pc> {
    let mut pcs: Vec<Pc> = pcs.into_iter().filter(|&pc| target(space, pc)).collect();
    pcs.sort_unstable();
    pcs.dedup();
    pcs
}

pub fn scan(space: &CodeSpace, insn: &Insn) -> Option<JumpTable> {
    let make = |evidence: Evidence, pcs: Vec<Pc>| {
        let candidates = sorted_targets(space, pcs);
        (!candidates.is_empty()).then_some(JumpTable {
            site: insn.pc,
            candidates,
            evidence,
        })
    };
    let ea = computed(insn)?;
    let image = space.image_at(insn.pc)?;
    if let Some(table) = register_table(space, insn, &ea) {
        return make(
            Evidence::Heuristic(Scan::RegisterPointers),
            absolute_pointers(space, image, table, 0, 64),
        );
    }
    match &ea {
        Ea::Indexed {
            base: Base::PcAt(base),
            disp,
            indirect: Indirect::Direct,
            ..
        } => make(
            Evidence::Heuristic(Scan::RelativeWords),
            relative_words(image, phys(i64::from(*base) + disp)),
        ),
        Ea::Indexed {
            base,
            disp,
            indirect: Indirect::Pre(outer),
            index: Some(_),
        } => {
            let base = indexed_base(*base)?;
            let table = phys(base + disp);
            let (evidence, count) = match bound(space, insn, &ea) {
                Some((compare_pc, limit)) => (Evidence::Bounded { compare_pc, limit }, limit),
                None => (Evidence::Heuristic(Scan::AbsolutePointers), 64),
            };
            make(
                evidence,
                absolute_pointers(space, image, table, *outer, count),
            )
        }
        _ => None,
    }
}

fn read_u32(image: &Image, pc: i64) -> Result<u32> {
    match Pc::try_from(pc) {
        Ok(pc) if image.contains_range(pc, 4) => Ok(image.u32(pc)),
        _ => Err(Error::at(
            "image",
            format!("read of 4 bytes at {} outside image", hex_alt(pc)),
        )),
    }
}

pub fn configured(
    space: &CodeSpace,
    rom: &Image,
    spec: &JumpTableSpec,
) -> Result<Option<JumpTable>> {
    let mut pointers = Vec::new();
    if let Some(table) = &spec.pointers {
        for slot in 0..table.count {
            pointers.push(phys(i64::from(read_u32(
                rom,
                i64::from(table.address) + 4 * slot,
            )?)));
        }
    }
    let targets: Vec<Pc> = spec
        .targets
        .iter()
        .copied()
        .chain(pointers)
        .filter(|&pc| pc & 1 == 0 && rom.contains(pc))
        .collect();
    for &pc in &targets {
        if matches!(space.region(pc), Region::Excluded(_)) {
            return Err(Error::at(
                "jump table",
                format!(
                    "configured table at {} targets excluded PC {}",
                    hex_alt(i64::from(spec.address)),
                    hex_alt(i64::from(pc))
                ),
            ));
        }
    }
    // Config records apply at computed JMP or JSR sites and override a scan
    // when they provide an in-ROM target.
    if targets.is_empty()
        || read_insn(space, i64::from(spec.address))
            .and_then(|insn| computed(&insn))
            .is_none()
    {
        return Ok(None);
    }
    Ok(Some(JumpTable {
        site: spec.address,
        evidence: Evidence::Configured,
        candidates: sorted_targets(space, targets),
    }))
}

/// Validate the site, sorted executable ROM candidates, and any recorded guard.
pub fn check(table: &JumpTable, space: &CodeSpace) -> Result<()> {
    let valid_site = table.site & 1 == 0
        && match read_insn(space, i64::from(table.site)) {
            Some(insn) => match (computed(&insn), table.evidence) {
                (None, _) => false,
                (Some(ea), Evidence::Bounded { compare_pc, limit }) => {
                    bound(space, &insn, &ea) == Some((compare_pc, limit))
                        && table.candidates.len() as i64 <= limit
                }
                (Some(_), _) => true,
            },
            None => false,
        };
    let sorted = table.candidates.windows(2).all(|pair| pair[0] < pair[1]);
    if !valid_site || !sorted || !table.candidates.iter().all(|&pc| target(space, pc)) {
        return Err(Error::at(
            "jump table",
            format!(
                "invalid candidates or evidence at {}",
                hex_alt(i64::from(table.site))
            ),
        ));
    }
    Ok(())
}
