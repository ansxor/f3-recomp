use std::collections::BTreeMap;
use std::fmt::Write;
use std::fs;
use std::path::Path;

use super::exclusion::{self, Exclusion};
use crate::base::error::{Error, Result, hex_alt};
use crate::base::image::Image;
use crate::base::output;
use crate::base::pc::{Pc, PcMap, PcSet};
use crate::fail;

pub type Region = exclusion::Cpu;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordKind {
    Hit,
    Miss,
}

type Identity = (Region, u32);
type Counts = PcMap<u64>;

/// Block-execution counts per ROM identity (region and CRC32), as written by the runtime.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Profile {
    roms: BTreeMap<Identity, (u32, u32)>,
    hits: BTreeMap<Identity, Counts>,
    misses: BTreeMap<Identity, Counts>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stats {
    pub identities: usize,
    pub executed: usize,
    pub cold_misses: usize,
}

fn region_name(region: Region) -> &'static str {
    match region {
        Region::Main => "main",
        Region::Sound => "sound",
    }
}

fn kind_name(kind: RecordKind) -> &'static str {
    match kind {
        RecordKind::Hit => "hit",
        RecordKind::Miss => "miss",
    }
}

fn merge_counts(
    mut left: BTreeMap<Identity, Counts>,
    right: &BTreeMap<Identity, Counts>,
) -> BTreeMap<Identity, Counts> {
    for (identity, counts) in right {
        let target = left.entry(*identity).or_default();
        for (pc, count) in counts {
            let slot = target.entry(*pc).or_insert(0);
            *slot = slot.saturating_add(*count);
        }
    }
    left
}

fn hex_word(where_: &str, text: &str) -> Result<u32> {
    if text.len() != 8 || !text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        fail!(where = where_, "expected eight hex digits");
    }
    u32::from_str_radix(text, 16).map_err(|_| Error::at(where_, "expected eight hex digits"))
}

fn read_count(where_: &str, text: &str) -> Result<u64> {
    if !text.bytes().all(|byte| byte.is_ascii_digit()) {
        fail!(where = where_, "expected decimal count");
    }
    match text.parse::<u64>() {
        Ok(count) if count != 0 => Ok(count),
        _ => fail!(where = where_, "count outside uint64"),
    }
}

struct Execution {
    where_: String,
    kind: RecordKind,
    identity: Identity,
    pc: u32,
    count: u64,
}

fn is_space(byte: char) -> bool {
    matches!(byte, ' ' | '\t' | '\r' | '\u{c}' | '\u{b}')
}

impl Profile {
    pub fn merge(&self, other: &Profile) -> Result<Profile> {
        let mut roms = self.roms.clone();
        for (identity, bounds) in &other.roms {
            match roms.get(identity) {
                Some(existing) if existing != bounds => fail!("profile ROM bounds disagree"),
                _ => {
                    roms.insert(*identity, *bounds);
                }
            }
        }
        Ok(Profile {
            roms,
            hits: merge_counts(self.hits.clone(), &other.hits),
            misses: merge_counts(self.misses.clone(), &other.misses),
        })
    }

    fn rows(&self, kind: RecordKind) -> &BTreeMap<Identity, Counts> {
        match kind {
            RecordKind::Hit => &self.hits,
            RecordKind::Miss => &self.misses,
        }
    }

    pub fn count(&self, kind: RecordKind, region: Region, crc: u32, pc: Pc) -> Option<u64> {
        self.rows(kind).get(&(region, crc))?.get(&pc).copied()
    }

    fn read_record(
        &mut self,
        where_: &str,
        text: &str,
        pending: &mut Vec<Execution>,
    ) -> Result<()> {
        let fields: Vec<&str> = text
            .split(is_space)
            .filter(|field| !field.is_empty())
            .collect();
        let [kind, region, crc, address, value] = fields[..] else {
            if fields.is_empty() {
                return Ok(());
            }
            fail!(where = where_, "expected five fields");
        };
        let region = match region {
            "main" => Region::Main,
            "sound" => Region::Sound,
            _ => fail!(where = where_, "unknown ROM region"),
        };
        let identity = (region, hex_word(where_, crc)?);
        let address = hex_word(where_, address)?;
        match kind {
            "rom" => {
                let size = hex_word(where_, value)?;
                if address & 1 != 0
                    || size == 0
                    || size & 1 != 0
                    || u64::from(address) + u64::from(size) > 0x1_0000_0000
                {
                    fail!(where = where_, "invalid ROM bounds");
                }
                if self.roms.contains_key(&identity) {
                    fail!(where = where_, "duplicate ROM identity");
                }
                self.roms.insert(identity, (address, size));
            }
            "hit" | "miss" => {
                let kind = if kind == "hit" {
                    RecordKind::Hit
                } else {
                    RecordKind::Miss
                };
                let count = read_count(where_, value)?;
                pending.push(Execution {
                    where_: where_.to_string(),
                    kind,
                    identity,
                    pc: address,
                    count,
                });
            }
            _ => fail!(where = where_, "unknown record kind"),
        }
        Ok(())
    }

    fn add_execution(&mut self, execution: Execution) -> Result<()> {
        let Execution {
            where_,
            kind,
            identity,
            pc,
            count,
        } = execution;
        let Some(&(base, size)) = self.roms.get(&identity) else {
            fail!(
                where = &where_,
                "profile record without ROM identity: {} {:08x}",
                region_name(identity.0),
                identity.1
            );
        };
        if pc & 1 != 0 || pc < base || u64::from(pc) >= u64::from(base) + u64::from(size) {
            fail!(where = &where_, "profile address outside aligned ROM: {pc:08x}");
        }
        let rows = match kind {
            RecordKind::Hit => &mut self.hits,
            RecordKind::Miss => &mut self.misses,
        };
        let slot = rows.entry(identity).or_default().entry(pc).or_insert(0);
        *slot = slot.saturating_add(count);
        Ok(())
    }

    pub fn load(path: impl AsRef<Path>) -> Result<Profile> {
        let path = path.as_ref();
        let text = fs::read(path)
            .map_err(|error| Error::at(path.display().to_string(), error.to_string()))?;
        let path = path.to_string_lossy();
        let text = String::from_utf8_lossy(&text);
        let mut lines = text.split('\n').collect::<Vec<_>>();
        if lines.last() == Some(&"") {
            lines.pop();
        }
        let mut lines = lines.into_iter();
        if !matches!(
            lines.next(),
            Some("F3-BLOCK-PROFILE 1" | "F3-BLOCK-PROFILE 1\r")
        ) {
            fail!(where = path.as_ref(), "unsupported block profile version");
        }
        let mut profile = Profile::default();
        let mut pending = Vec::new();
        for (index, line) in lines.enumerate() {
            profile.read_record(&format!("{path}:{}", index + 2), line, &mut pending)?;
        }
        for execution in pending {
            profile.add_execution(execution)?;
        }
        Ok(profile)
    }

    /// Number of ROM identities, distinct executed addresses and distinct miss addresses.
    pub fn stats(&self) -> Stats {
        let total = |rows: &BTreeMap<Identity, Counts>| rows.values().map(Counts::len).sum();
        Stats {
            identities: self.roms.len(),
            executed: total(&self.hits),
            cold_misses: total(&self.misses),
        }
    }

    /// The text format that [`Profile::load`] reads. ROM identities sort by region then unsigned
    /// CRC, then hits and misses by identity and address.
    pub fn render(&self) -> String {
        let mut out = String::from("F3-BLOCK-PROFILE 1\n");
        for ((region, crc), (base, size)) in &self.roms {
            writeln!(
                out,
                "rom {} {crc:08x} {base:08x} {size:08x}",
                region_name(*region)
            )
            .unwrap();
        }
        for kind in [RecordKind::Hit, RecordKind::Miss] {
            for ((region, crc), counts) in self.rows(kind) {
                for (pc, count) in counts {
                    writeln!(
                        out,
                        "{} {} {crc:08x} {pc:08x} {count}",
                        kind_name(kind),
                        region_name(*region)
                    )
                    .unwrap();
                }
            }
        }
        out
    }

    pub fn write(&self, path: impl AsRef<Path>) -> Result<()> {
        output::write_file(path, self.render())
    }

    /// The executed addresses of the ROM image identified by `image`'s CRC, base and size.
    pub fn hot(&self, region: Region, image: &Image, exclusions: &[Exclusion]) -> Result<PcSet> {
        let crc = image.crc32();
        let size = image.len();
        let key = (region, crc);
        if self
            .roms
            .get(&key)
            .is_none_or(|&(base, length)| base != image.base || length as usize != size)
        {
            fail!(
                "profile lacks matching {} ROM CRC {crc:08x}, base {:08x}, size {size:08x}",
                region_name(region),
                image.base
            );
        }
        let empty = Counts::new();
        let hits = self.hits.get(&key).unwrap_or(&empty);
        let misses = self.misses.get(&key).unwrap_or(&empty);
        for (kind, counts) in [(RecordKind::Hit, hits), (RecordKind::Miss, misses)] {
            for pc in counts.keys() {
                if let Some(range) = exclusions
                    .iter()
                    .find(|range| range.start <= *pc && *pc < range.stop)
                {
                    fail!(
                        "profile {} targets excluded {} PC {} in [{}, {}): {}",
                        kind_name(kind),
                        region_name(region),
                        hex_alt(i64::from(*pc)),
                        hex_alt(i64::from(range.start)),
                        hex_alt(i64::from(range.stop)),
                        range.reason
                    );
                }
            }
        }
        Ok(hits.keys().copied().collect())
    }
}
