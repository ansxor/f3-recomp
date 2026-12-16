//! Per-game `config.toml`: a validated, typed view of one game's ROM layout and recompiler settings.

pub mod emit_units;
pub mod exclusion;
pub mod game;
pub mod profile;
pub mod rom_manifest;
mod table;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;

use toml::Value;

use crate::base::ccr::{Ccr, Flag};
use crate::base::error::{Error, Result, hex_alt};
use crate::base::pc::Pc;
use crate::fail;

pub use emit_units::EmitUnits;
pub use exclusion::Exclusion;
pub use game::Game;
pub use profile::Profile;
use table::{Table, address, array, boolean, int, list, string};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameInfo {
    pub id: String,
    pub pref_dir: String,
    pub platform: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chip {
    pub size: usize,
    pub crc: u32,
    pub sha1: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lane {
    pub file: String,
    pub chip: Chip,
    pub short_dump: Option<Chip>,
    pub offset: usize,
    pub stride: usize,
    pub group: usize,
    pub source_offset: usize,
    pub length: usize,
    pub word_swap: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Region {
    pub size: usize,
    pub fill: u8,
    pub mirror_size: usize,
    pub lanes: Vec<Lane>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Regions {
    pub rom: Region,
    pub sprites: Region,
    pub sprites_hi: Region,
    pub tiles: Region,
    pub tiles_hi: Region,
    pub sound: Region,
    pub samples: Region,
    pub eeprom: Region,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PointerTable {
    pub address: u32,
    pub count: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JumpTableSpec {
    pub address: Pc,
    pub targets: Vec<Pc>,
    pub pointers: Option<PointerTable>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Discovery {
    pub entry_points: Vec<Pc>,
    pub jump_tables: Vec<JumpTableSpec>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Exclusions {
    pub main: Vec<Exclusion>,
    pub sound: Vec<Exclusion>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RamTransform {
    NegateBe32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RamCodeSpec {
    pub destination: u32,
    pub source: u32,
    pub length: usize,
    pub transform: RamTransform,
    pub entry: Pc,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Register {
    Data(u8),
    Address(u8),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmitUnit {
    pub id: i64,
    pub name: String,
    pub starts: Vec<Pc>,
    pub ends: Vec<Pc>,
    pub reg: Register,
    pub size: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Video {
    pub rotation: u32,
    pub sprite_lag: u32,
    pub visible_y: u32,
    pub visible_height: u32,
    pub extend: bool,
    pub extended_alt_maps: bool,
    pub full_resolution_alt_maps: bool,
    pub emit_units: Vec<EmitUnit>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Input {
    pub dial: bool,
    pub six_button: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioDriverLayout {
    Standard,
    Early,
    EarlyArabian,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sound {
    pub bankswitch: bool,
    pub driver_layout: AudioDriverLayout,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Follow {
    Self_,
    Anchor,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlickerHold {
    pub name: String,
    pub group_writer: Pc,
    pub anchor_writer: Pc,
    pub period: i64,
    pub follow: Follow,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Enhancements {
    pub game_frame_counter: i64,
    pub flicker_holds: Vec<FlickerHold>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cpu {
    pub interrupt_observes: Ccr,
    pub interrupt_observes_explicit: bool,
    pub interrupt_handlers_trusted: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub path: String,
    pub game: GameInfo,
    pub regions: Regions,
    pub discovery: Discovery,
    pub exclusions: Exclusions,
    pub ram_code: Vec<RamCodeSpec>,
    pub video: Video,
    pub input: Input,
    pub sound: Sound,
    pub enhancements: Enhancements,
    pub cpu: Cpu,
}

fn is_hex_digits(value: &str, digits: usize) -> bool {
    value.len() == digits && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn hash(digits: usize) -> impl Fn(&str, &Value) -> Result<String> {
    move |where_, value| {
        let value = string(where_, value)?;
        if !is_hex_digits(&value, digits) {
            fail!(where = where_, "expected {digits} hexadecimal digits");
        }
        Ok(value.to_ascii_lowercase())
    }
}

fn crc(where_: &str, value: &Value) -> Result<u32> {
    let digits = hash(8)(where_, value)?;
    digits
        .chars()
        .try_fold(0u32, |acc, c| c.to_digit(16).map(|digit| acc << 4 | digit))
        .ok_or_else(|| Error::at(where_, "expected 8 hexadecimal digits"))
}

fn chip(table: &Table, prefix: &str, size: i64) -> Result<Chip> {
    let crc = table.required(&format!("{prefix}crc"), crc)?;
    let sha1 = table.required(&format!("{prefix}sha1"), hash(40))?;
    Ok(Chip {
        size: size as usize,
        crc,
        sha1,
    })
}

fn read_lane(main: bool, size: i64, interleave: i64, where_: &str, value: &Value) -> Result<Lane> {
    let table = Table::create(where_, value)?;
    if main {
        table.reject_unknown(&["file", "size", "offset", "crc", "sha1"])?;
    }
    let file = table.required("file", string)?;
    if file.is_empty() {
        fail!(where = where_, "missing 'file' name");
    }
    let physical_size = table.required("size", int)?;
    let source_offset = table.default("source_offset", int, 0)?;
    if physical_size <= 0 || source_offset < 0 || source_offset >= physical_size {
        fail!(where = where_, "invalid lane geometry");
    }
    let available = physical_size - source_offset;
    let length = table.default("length", int, available)?;
    let offset = table.default("offset", int, 0)?;
    let stride = table.default("stride", int, interleave)?;
    let group = table.default("group", int, 1)?;
    let word_swap = table.default("word_swap", boolean, false)?;
    if length <= 0
        || length > available
        || group <= 0
        || stride < group
        || offset < 0
        || length % group != 0
    {
        fail!(where = where_, "invalid lane geometry");
    }
    if main && offset >= interleave {
        fail!(where = where_, "invalid byte offset {offset}");
    }
    if offset > size
        || group > size - offset
        || length / group - 1 > (size - offset - group) / stride
    {
        fail!(where = where_, "lane exceeds region");
    }
    if main && length != size / interleave {
        fail!(where = where_, "lane does not fill the configured image");
    }
    if word_swap && (group != 1 || stride != 1 || length % 2 != 0) {
        fail!(where = where_, "word_swap requires group=1, stride=1 and even length");
    }
    let chip_spec = chip(&table, "", physical_size)?;
    let short_dump = match table.optional("short_size", int)? {
        Some(short_size) => {
            if short_size <= 0 || short_size >= physical_size {
                fail!(where = where_, "invalid short dump size");
            }
            Some(chip(&table, "short_", short_size)?)
        }
        None => None,
    };
    Ok(Lane {
        file,
        chip: chip_spec,
        short_dump,
        offset: offset as usize,
        stride: stride as usize,
        group: group as usize,
        source_offset: source_offset as usize,
        length: length as usize,
        word_swap,
    })
}

fn read_region(root: &Table, name: &str) -> Result<Region> {
    let main = name == "rom";
    let read = |where_: &str, value: &Value| -> Result<Region> {
        let table = Table::create(where_, value)?;
        if main {
            table.reject_unknown(&["size", "interleave", "lanes"])?;
        }
        let size = table.required("size", int)?;
        let fill = table.default("fill", int, 0)?;
        if size < 0 || (fill != 0 && fill != 255) {
            fail!(where = where_, "invalid region size/fill");
        }
        let interleave = table.default("interleave", int, if main { 4 } else { 1 })?;
        if main && (size == 0 || interleave <= 0 || size % interleave != 0) {
            fail!(where = where_, "ROM size must be a positive multiple of its interleave");
        }
        let mirror_size = table.default("mirror_size", int, size)?;
        if name == "eeprom" && ((size != 0 && size != 128) || mirror_size != size) {
            fail!(where = where_, "EEPROM region must be absent or exactly 128 bytes");
        }
        if mirror_size < size
            || (if size == 0 {
                mirror_size != 0
            } else {
                mirror_size % size != 0
            })
        {
            fail!(where = where_, "invalid mirrored size");
        }
        let lanes = table.default(
            "lanes",
            list(|w, v| read_lane(main, size, interleave, w, v)),
            Vec::new(),
        )?;
        if size > 0 && lanes.is_empty() {
            fail!(where = where_, "missing ROM lanes");
        }
        let mut identities: HashMap<&str, (&Chip, &Option<Chip>)> = HashMap::new();
        let mut offsets = HashSet::new();
        for lane in &lanes {
            let identity = (&lane.chip, &lane.short_dump);
            match identities.get(lane.file.as_str()) {
                Some(previous) if *previous != identity => {
                    fail!(where = where_, "inconsistent physical chip identity: {}", lane.file)
                }
                _ => {
                    identities.insert(&lane.file, identity);
                }
            }
            if main && !offsets.insert(lane.offset) {
                fail!(where = where_, "duplicate lane offset {}", lane.offset);
            }
        }
        if main && offsets.len() as i64 != interleave {
            fail!(where = where_, "ROM lanes must cover every byte of the image");
        }
        Ok(Region {
            size: size as usize,
            fill: fill as u8,
            mirror_size: mirror_size as usize,
            lanes,
        })
    };
    if name == "eeprom" {
        root.default(name, read, Region::default())
    } else {
        root.required(name, read)
    }
}

fn read_regions(root: &Table) -> Result<Regions> {
    let rom = read_region(root, "rom")?;
    Ok(Regions {
        rom,
        sprites: read_region(root, "sprites")?,
        sprites_hi: read_region(root, "sprites_hi")?,
        tiles: read_region(root, "tiles")?,
        tiles_hi: read_region(root, "tiles_hi")?,
        sound: read_region(root, "sound")?,
        samples: read_region(root, "samples")?,
        eeprom: read_region(root, "eeprom")?,
    })
}

fn read_exclusions(root: &Table, rom_size: i64) -> Result<Exclusions> {
    let decode = |where_: &str, value: &Value| -> Result<(exclusion::Cpu, exclusion::Raw)> {
        let table = Table::create(where_, value)?;
        let cpu = match table.default("cpu", string, "main".to_string())?.as_str() {
            "main" => exclusion::Cpu::Main,
            "sound" => exclusion::Cpu::Sound,
            _ => fail!(where = where_, "invalid exclusion CPU"),
        };
        let fill = table.optional("fill", |where_, value| match value {
            Value::Integer(_) | Value::String(_) => address(where_, value),
            _ => fail!(where = where_, "fill must be a byte value"),
        })?;
        let raw = exclusion::Raw {
            start: table.required("start", address)?,
            stop: table.required("end", address)?,
            reason: table.required("reason", string)?,
            evidence: table.required("evidence", string)?,
            fill,
        };
        Ok((cpu, raw))
    };
    let records = root.default("exclude", list(decode), Vec::new())?;
    let for_cpu = |cpu: exclusion::Cpu, suffix: &str, base: i64, size: i64| {
        let raws = records
            .iter()
            .filter(|(target, _)| *target == cpu)
            .map(|(_, raw)| raw.clone())
            .collect();
        exclusion::validate_raw(&format!("{}{suffix}", root.where_), base, size, raws)
    };
    Ok(Exclusions {
        main: for_cpu(exclusion::Cpu::Main, ".exclude (main)", 0, rom_size)?,
        sound: for_cpu(
            exclusion::Cpu::Sound,
            ".exclude (sound)",
            0xc0_0000,
            0x8_0000,
        )?,
    })
}

fn aligned(where_: &str, pc: i64) -> Result<i64> {
    if pc % 2 != 0 {
        fail!(where = where_, "address {} must be even", hex_alt(pc));
    }
    Ok(pc)
}

fn aligned_address(where_: &str, value: &Value) -> Result<i64> {
    aligned(where_, address(where_, value)?)
}

fn to_pc(where_: &str, value: i64) -> Result<Pc> {
    Pc::try_from(value).map_err(|_| {
        Error::at(
            where_,
            format!(
                "address {} outside the 32-bit address space",
                hex_alt(value)
            ),
        )
    })
}

fn longword_base(where_: &str, address: i64, count: i64) -> Result<Pc> {
    let base = to_pc(where_, address)?;
    if count > 1 + i64::from(Pc::MAX - base) / 4 {
        fail!(where = where_, "last longword outside the 32-bit address space");
    }
    Ok(base)
}

fn read_discovery(root: &Table, rom_size: i64, exclusions: &[Exclusion]) -> Result<Discovery> {
    let table = root.section("discovery")?;
    let where_ = table.where_.as_str();
    match table
        .default("coverage", string, "all_aligned".to_string())?
        .as_str()
    {
        "all_aligned" => {}
        "recursive" => fail!(where = where_, "recursive discovery is unsupported"),
        coverage => fail!(where = where_, "unknown discovery coverage mode {coverage:?}"),
    }
    let included = |where_: &str, pc: i64| -> Result<Pc> {
        let pc = to_pc(where_, pc)?;
        match exclusion::find(exclusions, pc) {
            None => Ok(pc),
            Some(Exclusion {
                start,
                stop,
                reason,
                evidence,
                ..
            }) => fail!(
                where = where_,
                "excluded PC {} in [{}, {}): {reason}; {evidence}",
                hex_alt(i64::from(pc)),
                hex_alt(i64::from(*start)),
                hex_alt(i64::from(*stop))
            ),
        }
    };
    let addresses = |where_: &str, value: &Value| -> Result<Vec<Pc>> {
        let mut pcs = Vec::new();
        for (index, value) in array(where_, value)?.iter().enumerate() {
            let path = format!("{where_}[{index}]");
            let pc = aligned_address(&path, value)?;
            if (0..rom_size).contains(&pc) {
                pcs.push(included(&path, pc)?);
            }
        }
        Ok(pcs)
    };
    let entry_points = table.default("entry_points", &addresses, Vec::new())?;
    let read_jump_table = |where_: &str, value: &Value| -> Result<JumpTableSpec> {
        let table = Table::create(where_, value)?;
        let address_value = table.required("address", aligned_address)?;
        let targets = table.default("targets", &addresses, Vec::new())?;
        let pointers = match table.optional("table", address)? {
            Some(address) => {
                let count = table.required("count", self::address)?;
                if address < 0
                    || address > rom_size
                    || count < 0
                    || count > (rom_size - address) / 4
                {
                    fail!(where = where_, "jump table outside ROM");
                }
                Some(PointerTable {
                    address: longword_base(where_, address, count)?,
                    count,
                })
            }
            None => None,
        };
        Ok(JumpTableSpec {
            address: included(where_, address_value)?,
            targets,
            pointers,
        })
    };
    let jump_tables = table.default("jump_tables", list(read_jump_table), Vec::new())?;
    Ok(Discovery {
        entry_points,
        jump_tables,
    })
}

fn read_ram_code(root: &Table, rom_size: i64) -> Result<Vec<RamCodeSpec>> {
    let read = |where_: &str, value: &Value| -> Result<RamCodeSpec> {
        let table = Table::create(where_, value)?;
        table.reject_unknown(&["destination", "source", "length", "transform", "entry"])?;
        let destination = table.required("destination", int)?;
        let source = table.required("source", int)?;
        let length = table.required("length", int)?;
        let entry = table.required("entry", int)?;
        let fits_window =
            |base: i64, stop: i64| destination >= base && destination <= stop - length;
        if length <= 0
            || length % 4 != 0
            || source < 0
            || source % 2 != 0
            || source > rom_size - length
            || destination % 2 != 0
            || entry % 2 != 0
            || !(fits_window(0x40_0000, 0x44_0000) || fits_window(0x60_0000, 0x61_0000))
            || entry < destination
            || entry >= destination + length
        {
            fail!(
                where = where_,
                "invalid RAM code range at {} or ROM source at {}",
                hex_alt(destination),
                hex_alt(source)
            );
        }
        let transform = match table.required("transform", string)?.as_str() {
            "negate_be32" => RamTransform::NegateBe32,
            transform => fail!(where = where_, "unknown RAM code transform {transform:?}"),
        };
        Ok(RamCodeSpec {
            destination: destination as u32,
            source: longword_base(where_, source, length / 4)?,
            length: length as usize,
            transform,
            entry: entry as Pc,
        })
    };
    let mut specs = root.default("ram_code", list(read), Vec::new())?;
    specs.sort_by_key(|spec| spec.destination);
    for pair in specs.windows(2) {
        if u64::from(pair[0].destination) + pair[0].length as u64 > u64::from(pair[1].destination) {
            fail!(where = &root.where_, "overlapping RAM code at {}", hex_alt(i64::from(pair[1].destination)));
        }
    }
    Ok(specs)
}

const RESERVED_UNIT_NAMES: &[&str] = &[
    "all",
    "digest",
    "detail",
    "alignas",
    "alignof",
    "asm",
    "auto",
    "bool",
    "break",
    "case",
    "catch",
    "char",
    "class",
    "concept",
    "const",
    "constexpr",
    "continue",
    "default",
    "delete",
    "do",
    "double",
    "else",
    "enum",
    "explicit",
    "export",
    "extern",
    "false",
    "float",
    "for",
    "friend",
    "goto",
    "if",
    "inline",
    "int",
    "long",
    "namespace",
    "new",
    "noexcept",
    "nullptr",
    "operator",
    "private",
    "protected",
    "public",
    "register",
    "requires",
    "return",
    "short",
    "signed",
    "sizeof",
    "static",
    "struct",
    "template",
    "this",
    "throw",
    "true",
    "try",
    "typedef",
    "typename",
    "union",
    "unsigned",
    "using",
    "virtual",
    "void",
    "volatile",
    "while",
];

fn is_identifier(name: &str) -> bool {
    let initial = |c: char| c.is_ascii_alphabetic() || c == '_';
    name.chars().next().is_some_and(initial)
        && name.chars().all(|c| c.is_ascii_digit() || initial(c))
}

fn unit_pcs(where_: &str, value: &Value) -> Result<Vec<Pc>> {
    let pc = |where_: &str, value: &Value| -> Result<Pc> {
        let address = aligned(where_, int(where_, value)?)?;
        if !(0..0x100_0000).contains(&address) {
            fail!(where = where_, "PC {} outside the 24-bit address space", hex_alt(address));
        }
        Ok(address as Pc)
    };
    match value {
        Value::Array(values) if values.is_empty() => {
            fail!(where = where_, "PC list must not be empty")
        }
        Value::Array(_) => list(pc)(where_, value),
        value => Ok(vec![pc(where_, value)?]),
    }
}

fn unit_register(where_: &str, value: &Value) -> Result<Register> {
    let reg = string(where_, value)?;
    let digit = reg.as_bytes().get(1).map(|byte| byte.wrapping_sub(b'0'));
    match (reg.len(), reg.as_bytes().first(), digit) {
        (2, Some(b'd'), Some(index @ 0..=7)) => Ok(Register::Data(index)),
        (2, Some(b'a'), Some(index @ 0..=6)) => Ok(Register::Address(index)),
        _ => fail!(where = where_, "unit register {reg:?} must be one of d0-d7/a0-a6"),
    }
}

fn read_emit_units(video: &Table) -> Result<Vec<EmitUnit>> {
    let decode = |where_: &str, value: &Value| -> Result<Vec<EmitUnit>> {
        let mut names = HashSet::new();
        let mut units = Vec::new();
        for (id, value) in array(where_, value)?.iter().enumerate() {
            let where_ = format!("{where_}[{id}]");
            let table = Table::create(&where_, value)?;
            table.reject_unknown(&["name", "start", "end", "unit", "size"])?;
            let name = table.required("name", string)?;
            if !is_identifier(&name) || RESERVED_UNIT_NAMES.contains(&name.as_str()) {
                fail!(where = &where_, "invalid unit name {name:?}");
            }
            if !names.insert(name.clone()) {
                fail!(where = &where_, "duplicate emit unit name {name:?}");
            }
            let starts = table.required("start", unit_pcs)?;
            let ends = table.required("end", unit_pcs)?;
            if starts.len() != ends.len() {
                fail!(where = &where_, "start has {} entries, end has {}", starts.len(), ends.len());
            }
            if starts.iter().collect::<BTreeSet<_>>().len() != starts.len()
                || ends.iter().collect::<BTreeSet<_>>().len() != ends.len()
            {
                fail!(where = &where_, "duplicate start or end PC");
            }
            for (start, stop) in starts.iter().zip(&ends) {
                if start >= stop {
                    fail!(
                        where = &where_,
                        "start {} must be below end {}",
                        hex_alt(i64::from(*start)),
                        hex_alt(i64::from(*stop))
                    );
                }
            }
            let reg = table.required("unit", unit_register)?;
            let size = table.default("size", int, 0)?;
            if u32::try_from(size).is_err() {
                fail!(where = &where_, "size must be a non-negative integer that fits in 32 bits");
            }
            units.push(EmitUnit {
                id: id as i64,
                name,
                starts,
                ends,
                reg,
                size,
            });
        }
        Ok(units)
    };
    video.default("emit_units", decode, Vec::new())
}

fn read_video(root: &Table) -> Result<Video> {
    let table = root.section("video")?;
    let where_ = table.where_.as_str();
    let rotation = table.default("rotation", int, 0)?;
    let sprite_lag = table.default("sprite_lag", int, 1)?;
    let visible_y = table.default("visible_y", int, 24)?;
    let visible_height = table.default("visible_height", int, 232)?;
    let extend = table.default("extend", boolean, true)?;
    let extended_alt_maps = table.default("extended_alt_maps", boolean, false)?;
    let full_resolution_alt_maps = table.default("full_resolution_alt_maps", boolean, false)?;
    if ![0, 90, 180, 270].contains(&rotation)
        || !(0..=2).contains(&sprite_lag)
        || !(0..256).contains(&visible_y)
        || visible_height <= 0
        || visible_height > 256 - visible_y
    {
        fail!(where = where_, "unsupported video configuration");
    }
    if full_resolution_alt_maps && !extended_alt_maps {
        fail!(where = where_, "full_resolution_alt_maps requires extended_alt_maps");
    }
    Ok(Video {
        rotation: rotation as u32,
        sprite_lag: sprite_lag as u32,
        visible_y: visible_y as u32,
        visible_height: visible_height as u32,
        extend,
        extended_alt_maps,
        full_resolution_alt_maps,
        emit_units: read_emit_units(&table)?,
    })
}

fn read_enhancements(root: &Table) -> Result<Enhancements> {
    let table = root.section("enhancements")?;
    let decode = |where_: &str, value: &Value| -> Result<Vec<FlickerHold>> {
        let mut names = HashSet::new();
        let mut holds = Vec::new();
        for (index, value) in array(where_, value)?.iter().enumerate() {
            let where_ = format!("{where_}[{index}]");
            let table = Table::create(&where_, value)?;
            let name = table.required("name", string)?;
            if name.is_empty() || name.contains('=') || !names.insert(name.clone()) {
                fail!(where = &where_, "invalid or repeated flicker hold name {name:?}");
            }
            let group_writer = table.required("group_writer", int)?;
            let anchor_writer = table.required("anchor_writer", int)?;
            let period = table.required("period", int)?;
            if !(2..=255).contains(&period) {
                fail!(where = &where_, "period must be in 2..255");
            }
            let follow = match table.required("follow", string)?.as_str() {
                "self" => Follow::Self_,
                "anchor" => Follow::Anchor,
                _ => fail!(where = &where_, "follow must be self or anchor"),
            };
            holds.push(FlickerHold {
                name,
                group_writer: to_pc(&where_, group_writer)?,
                anchor_writer: to_pc(&where_, anchor_writer)?,
                period,
                follow,
            });
        }
        Ok(holds)
    };
    let flicker_holds = table.default("flicker_hold", decode, Vec::new())?;
    let game_frame_counter = if flicker_holds.is_empty() {
        0
    } else {
        table.default(
            "game_frame_counter",
            |where_, value| match value {
                Value::Integer(address) => Ok(*address),
                _ => fail!(where = where_, "flicker_hold requires an aligned game_frame_counter RAM address"),
            },
            0,
        )?
    };
    if !flicker_holds.is_empty()
        && (!(0x40_0000..0x42_0000).contains(&game_frame_counter) || game_frame_counter % 2 != 0)
    {
        fail!(where = &table.where_, "flicker_hold requires an aligned game_frame_counter RAM address");
    }
    Ok(Enhancements {
        game_frame_counter,
        flicker_holds,
    })
}

fn read_cpu(root: &Table) -> Result<Cpu> {
    let table = root.section("cpu")?;
    table.reject_unknown(&["interrupt_observes", "interrupt_handlers_trusted"])?;
    let flag = |where_: &str, value: &Value| -> Result<Ccr> {
        let name = string(where_, value)?;
        let flag = match name.to_ascii_uppercase().as_str() {
            "X" => Flag::X,
            "N" => Flag::N,
            "Z" => Flag::Z,
            "V" => Flag::V,
            "C" => Flag::C,
            _ => fail!(where = where_, "unknown CCR flag {name:?}"),
        };
        Ok(Ccr::singleton(flag))
    };
    let interrupt_observes = table.optional("interrupt_observes", list(flag))?;
    let interrupt_handlers_trusted =
        table.optional("interrupt_handlers_trusted", |where_, value| {
            let evidence = string(where_, value)?.trim().to_string();
            if evidence.is_empty() {
                fail!(where = where_, "expected non-empty evidence");
            }
            Ok(evidence)
        })?;
    Ok(Cpu {
        interrupt_observes: interrupt_observes
            .iter()
            .flatten()
            .fold(Ccr::NONE, |flags, flag| flags.union(*flag)),
        interrupt_observes_explicit: interrupt_observes.is_some(),
        interrupt_handlers_trusted,
    })
}

fn read_id(table: &Table) -> Result<String> {
    table.required("id", string)
}

fn audio_driver_layout(where_: &str, value: &Value) -> Result<AudioDriverLayout> {
    match string(where_, value)?.as_str() {
        "standard" => Ok(AudioDriverLayout::Standard),
        "early" => Ok(AudioDriverLayout::Early),
        "early_arabian" => Ok(AudioDriverLayout::EarlyArabian),
        layout => fail!(where = where_, "unknown sound driver_layout {layout:?}"),
    }
}

fn decode(path: &str, value: &Value) -> Result<Config> {
    let root = Table::create(path, value)?;
    let game = {
        let table = root.section("game")?;
        let id = read_id(&table)?;
        let pref_dir = table.default("pref_dir", string, id.clone())?;
        let platform = table.optional("platform", string)?;
        GameInfo {
            id,
            pref_dir,
            platform,
        }
    };
    let regions = read_regions(&root)?;
    let rom_size = regions.rom.size as i64;
    let exclusions = read_exclusions(&root, rom_size)?;
    let discovery = read_discovery(&root, rom_size, &exclusions.main)?;
    let ram_code = read_ram_code(&root, rom_size)?;
    let video = read_video(&root)?;
    let input = {
        let table = root.section("input")?;
        Input {
            dial: table.default("dial", boolean, false)?,
            six_button: table.default("six_button", boolean, false)?,
        }
    };
    let sound = {
        let table = root.section("sound")?;
        Sound {
            bankswitch: table.default("bankswitch", boolean, false)?,
            driver_layout: table.default(
                "driver_layout",
                audio_driver_layout,
                AudioDriverLayout::Standard,
            )?,
        }
    };
    let enhancements = read_enhancements(&root)?;
    let cpu = read_cpu(&root)?;
    Ok(Config {
        path: path.to_string(),
        game,
        regions,
        discovery,
        exclusions,
        ram_code,
        video,
        input,
        sound,
        enhancements,
        cpu,
    })
}

fn parse_toml(path: &str, source: &str) -> Result<Value> {
    source
        .parse::<toml::Table>()
        .map(Value::Table)
        .map_err(|error| Error::at(path, error.to_string()))
}

fn read_file(path: &str) -> Result<String> {
    fs::read_to_string(path).map_err(|error| Error::at(path, error.to_string()))
}

fn require_matching_id(path: &str, expected: &str, actual: &str) -> Result<()> {
    if expected != actual {
        fail!("Configured game id does not match directory: {path}");
    }
    Ok(())
}

impl Config {
    pub fn of_string(path: &str, source: &str) -> Result<Config> {
        decode(path, &parse_toml(path, source)?)
    }

    pub fn load(path: &str) -> Result<Config> {
        Config::of_string(path, &read_file(path)?)
    }

    pub fn load_all<P: AsRef<str>>(paths: &[P]) -> Result<Vec<Config>> {
        paths
            .iter()
            .map(|path| Config::load(path.as_ref()))
            .collect()
    }

    pub fn require_id(&self, id: &str) -> Result<()> {
        require_matching_id(&self.path, id, &self.game.id)
    }

    pub fn check_id(path: &str, id: &str) -> Result<()> {
        let value = parse_toml(path, &read_file(path)?)?;
        let root = Table::create(path, &value)?;
        require_matching_id(path, id, &read_id(&root.section("game")?)?)
    }
}
