use crate::base::error::{Error, Result, hex_alt};
use crate::base::image::Image;
use crate::base::pc::{Pc, PcMap, PcSet};
use crate::config::{RamCodeSpec, RamTransform};
use crate::m68k::decode::{self, Decoded};
use crate::m68k::flow::Flow;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Routine {
    pub destination: Pc,
    pub payload: Image,
    pub entry: Pc,
    pub decoded: PcMap<Decoded>,
}

fn fail(what: String) -> Error {
    Error::at("RAM code", what)
}

fn validated_specs(specs: &[RamCodeSpec], rom: &Image) -> Result<Vec<RamCodeSpec>> {
    for spec in specs {
        let destination = i64::from(spec.destination);
        let entry = i64::from(spec.entry);
        let length = spec.length as i64;
        let fits_window =
            |base: i64, stop: i64| destination >= base && destination <= stop - length;
        let source_in_rom =
            u32::try_from(spec.length).is_ok_and(|len| rom.contains_range(spec.source, len));
        if length <= 0
            || length % 4 != 0
            || spec.source % 2 != 0
            || !source_in_rom
            || i64::from(spec.source) + length - 4 > i64::from(Pc::MAX)
            || destination % 2 != 0
            || entry % 2 != 0
            || !(fits_window(0x400000, 0x440000) || fits_window(0x600000, 0x610000))
            || entry < destination
            || entry >= destination + length
        {
            return Err(fail(format!(
                "invalid RAM code range at {} or ROM source at {}",
                hex_alt(destination),
                hex_alt(i64::from(spec.source))
            )));
        }
    }
    let mut specs = specs.to_vec();
    specs.sort_by_key(|spec| spec.destination);
    for pair in specs.windows(2) {
        if i64::from(pair[0].destination) + pair[0].length as i64 > i64::from(pair[1].destination) {
            return Err(fail(format!(
                "overlapping RAM code at {}",
                hex_alt(i64::from(pair[1].destination))
            )));
        }
    }
    Ok(specs)
}

fn payload_of_spec(rom: &Image, spec: &RamCodeSpec) -> Image {
    let RamTransform::NegateBe32 = spec.transform;
    let mut bytes = Vec::with_capacity(spec.length);
    for word in 0..spec.length / 4 {
        let value = rom.s32(spec.source + (word * 4) as u32);
        bytes.extend_from_slice(&value.wrapping_neg().to_be_bytes());
    }
    Image::new(spec.destination, bytes)
}

fn decode_payload(payload: &Image) -> PcMap<Decoded> {
    let mut decoded = PcMap::new();
    let mut pc = payload.base;
    while payload.contains(pc) {
        decoded.insert(pc, decode::at(payload, pc));
        pc += 2;
    }
    decoded
}

/// Validate the specs against the ROM image and decode every even PC in each
/// transformed payload, including illegal and truncated instructions.
/// Routines are sorted by destination.
pub fn decode(specs: &[RamCodeSpec], rom: &Image) -> Result<Vec<Routine>> {
    Ok(validated_specs(specs, rom)?
        .iter()
        .map(|spec| {
            let payload = payload_of_spec(rom, spec);
            let decoded = decode_payload(&payload);
            Routine {
                destination: spec.destination,
                payload,
                entry: spec.entry,
                decoded,
            }
        })
        .collect())
}

/// Direct targets outside the payload of the instruction that names them.
pub fn exits(routines: &[Routine]) -> PcSet {
    let mut exits = PcSet::new();
    for routine in routines {
        for decoded in routine.decoded.values() {
            if let Decoded::Insn(insn) = decoded {
                exits.extend(
                    Flow::of_insn(insn)
                        .targets
                        .into_iter()
                        .filter(|&target| !routine.payload.contains(target)),
                );
            }
        }
    }
    exits
}

/// Check the ranges, transformed payload bytes, and aligned PC coverage.
pub fn check(specs: &[RamCodeSpec], rom: &Image, routines: &[Routine]) -> Result<()> {
    let specs = validated_specs(specs, rom)?;
    if specs.len() != routines.len() {
        return Err(fail(
            "routine count does not match configuration".to_string(),
        ));
    }
    for (spec, routine) in specs.iter().zip(routines) {
        if routine.destination != spec.destination
            || routine.entry != spec.entry
            || routine.payload != payload_of_spec(rom, spec)
        {
            return Err(fail(format!(
                "routine does not match configuration at {}",
                hex_alt(i64::from(spec.destination))
            )));
        }
        if routine.decoded.len() != spec.length / 2
            || !routine
                .decoded
                .keys()
                .all(|&pc| pc % 2 == 0 && routine.payload.contains(pc))
        {
            return Err(fail(format!(
                "incorrect aligned PC coverage at {}",
                hex_alt(i64::from(spec.destination))
            )));
        }
    }
    Ok(())
}
