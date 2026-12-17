use crate::base::error::{Result, hex_alt};
use crate::base::image::Image;
use crate::base::pc::{Pc, physical};
use crate::fail;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Cpu {
    Main,
    Sound,
}

/// A half-open `[start, stop)` interval of one CPU's program image that discovery must not touch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Exclusion {
    pub start: u32,
    pub stop: u32,
    pub reason: String,
    pub evidence: String,
    pub fill: Option<u8>,
}

/// An exclusion as written in a config, before its numbers are known to fit.
#[derive(Debug, Clone)]
pub(super) struct Raw {
    pub start: i64,
    pub stop: i64,
    pub reason: String,
    pub evidence: String,
    pub fill: Option<i64>,
}

impl From<&Exclusion> for Raw {
    fn from(exclusion: &Exclusion) -> Raw {
        Raw {
            start: i64::from(exclusion.start),
            stop: i64::from(exclusion.stop),
            reason: exclusion.reason.clone(),
            evidence: exclusion.evidence.clone(),
            fill: exclusion.fill.map(i64::from),
        }
    }
}

pub(super) fn validate_raw(
    where_: &str,
    base: i64,
    size: i64,
    mut exclusions: Vec<Raw>,
) -> Result<Vec<Exclusion>> {
    for Raw {
        start,
        stop,
        reason,
        evidence,
        fill,
    } in &exclusions
    {
        let (start, stop) = (*start, *stop);
        if start < base
            || stop <= start
            || stop > i64::from(u32::MAX)
            || stop - base < 0
            || stop - base > size
            || start % 2 != 0
            || stop % 2 != 0
        {
            fail!(where = where_, "invalid exclusion interval [{}, {})", hex_alt(start), hex_alt(stop));
        }
        if reason.trim().is_empty() {
            fail!(where = where_, "exclusion requires nonempty reason");
        }
        if evidence.trim().is_empty() {
            fail!(where = where_, "exclusion requires nonempty evidence");
        }
        if fill.is_some_and(|byte| !(0..=255).contains(&byte)) {
            fail!(where = where_, "fill must be a byte value");
        }
    }
    exclusions.sort_by_key(|exclusion| exclusion.start);
    for pair in exclusions.windows(2) {
        if pair[0].stop > pair[1].start {
            fail!(where = where_, "overlapping exclusions at {}", hex_alt(pair[1].start));
        }
    }
    Ok(exclusions
        .into_iter()
        .map(|raw| Exclusion {
            start: raw.start as u32,
            stop: raw.stop as u32,
            reason: raw.reason,
            evidence: raw.evidence,
            fill: raw.fill.map(|fill| fill as u8),
        })
        .collect())
}

/// Validate and sort half-open intervals for one CPU's program image.
pub fn validate(
    where_: &str,
    base: u32,
    size: usize,
    exclusions: Vec<Exclusion>,
) -> Result<Vec<Exclusion>> {
    let raw = exclusions.iter().map(Raw::from).collect();
    validate_raw(where_, i64::from(base), size as i64, raw)
}

pub fn find(exclusions: &[Exclusion], pc: Pc) -> Option<&Exclusion> {
    let address = physical(pc);
    exclusions
        .iter()
        .find(|exclusion| exclusion.start <= address && address < exclusion.stop)
}

pub fn check(image: Option<&Image>, exclusion: &Exclusion) -> Result<()> {
    let Some(value) = exclusion.fill else {
        return Ok(());
    };
    let Some(image) = image else {
        fail!(where = "exclusion", "declares fill but no program image was given");
    };
    for pc in exclusion.start..exclusion.stop {
        let actual = image.u8(pc);
        if actual != u32::from(value) {
            fail!(
                where = "exclusion",
                "fill 0x{value:02x} contradicted by byte 0x{actual:02x} at {}",
                hex_alt(i64::from(pc))
            );
        }
    }
    Ok(())
}

pub fn of_config(image: &Image, exclusions: Vec<Exclusion>) -> Result<Vec<Exclusion>> {
    let exclusions = validate("exclusion", image.base, image.len(), exclusions)?;
    for exclusion in &exclusions {
        check(Some(image), exclusion)?;
    }
    Ok(exclusions)
}
