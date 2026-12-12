//! Which decoded ROM instructions the semantics cannot describe yet, counted
//! by instruction constructor. Excluded ranges are skipped.

use std::collections::BTreeMap;
use std::io::{self, Write};

use crate::analyse::sem::Sem;
use crate::analyse::semantics;
use crate::base::image::Image;
use crate::base::pc::Pc;
use crate::config::exclusion::{self, Exclusion};
use crate::m68k::decode::{self, Decoded};
use crate::m68k::insn;

pub fn unsupported(rom: &Image, exclusions: &[Exclusion]) -> Vec<(String, u64)> {
    let mut counts: BTreeMap<&'static str, u64> = BTreeMap::new();
    let stop = u64::from(rom.base) + rom.len() as u64;
    let mut pc = u64::from(rom.base);
    while pc < stop {
        // `pc < stop` bounds the address by the 32-bit base plus image length.
        if let Ok(address) = Pc::try_from(pc)
            && let Decoded::Insn(decoded) = decode::at(rom, address)
            && exclusion::find(exclusions, address).is_none()
            && matches!(semantics::of_insn(&decoded), Sem::Unsupported(_))
        {
            *counts.entry(insn::op_name(&decoded.op)).or_insert(0) += 1;
        }
        pc += 2;
    }
    counts
        .into_iter()
        .map(|(name, count)| (name.to_string(), count))
        .collect()
}

pub fn write(output: &mut impl Write, counts: &[(String, u64)]) -> io::Result<()> {
    for (name, count) in counts {
        writeln!(output, "{name}\t{count}")?;
    }
    writeln!(
        output,
        "total\t{}",
        counts.iter().map(|(_, count)| count).sum::<u64>()
    )
}
