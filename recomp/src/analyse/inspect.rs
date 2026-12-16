//! Structured views of a decoded game for the JSON API: ROM bytes, listings, discovered routines,
//! cross-references and call flow. Every [`Value`] returned here has a fixed schema, documented in
//! recomp/JSON-API.md.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::sync::Arc;

use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::base::error::{Result, hex_alt};
use crate::base::image::Image;
use crate::base::pc::{Pc, PcMap, PcSet, physical};
use crate::config::RamTransform;
use crate::config::exclusion::Cpu;
use crate::config::game::Game;
use crate::config::profile::{Profile, RecordKind};
use crate::config::rom_manifest::Region;
use crate::discover::discovery;
use crate::discover::program::Program;
use crate::discover::ram_code;
use crate::fail;
use crate::m68k::decode::{self, Decoded, MameDefault, Reason};
use crate::m68k::flow::{Escape, Flow};
use crate::m68k::format::{self, Reference, Role};
use crate::m68k::insn::{Ea, Insn, Op, Size, op_name};

// ---- addresses ----

fn ocaml_trim(text: &str) -> &str {
    text.trim_matches(|c| matches!(c, ' ' | '\x0c' | '\n' | '\r' | '\t'))
}

/// Hex with an optional `0x` or `$` prefix.
pub fn parse_address(text: &str) -> Result<u32> {
    let text = ocaml_trim(text);
    let digits = text
        .strip_prefix("0x")
        .or_else(|| text.strip_prefix("0X"))
        .or_else(|| text.strip_prefix('$'))
        .unwrap_or(text);
    let digits: String = digits.chars().filter(|&c| c != '_').collect();
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_hexdigit()) || digits.len() > 8 {
        fail!("cannot read {text:?} as a hexadecimal address");
    }
    match u32::from_str_radix(&digits, 16) {
        Ok(value) => Ok(value),
        Err(_) => fail!("cannot read {text:?} as a hexadecimal address"),
    }
}

/// The main CPU's fixed address map as named half-open ranges.
pub const REGIONS: &[(&str, u32, u32)] = &[
    ("rom", 0x000000, 0x200000),
    ("ram", 0x400000, 0x440000),
    ("palette", 0x440000, 0x448000),
    ("io", 0x4a0000, 0x4a0020),
    ("timer", 0x4c0000, 0x4c0004),
    ("sprites", 0x600000, 0x610000),
    ("pf0", 0x610000, 0x612000),
    ("pf1", 0x612000, 0x614000),
    ("pf2", 0x614000, 0x616000),
    ("pf3", 0x616000, 0x618000),
    ("pf2-alt", 0x618000, 0x61a000),
    ("pf3-alt", 0x61a000, 0x61c000),
    ("text", 0x61c000, 0x61e000),
    ("charram", 0x61e000, 0x620000),
    ("lines", 0x620000, 0x630000),
    ("pivot", 0x630000, 0x640000),
    ("control", 0x660000, 0x660040),
    ("shared", 0xc00000, 0xc00800),
    ("sound-reset", 0xc80000, 0xc80104),
];

/// Work RAM is 128 KiB mirrored across 0x400000..0x43ffff.
fn canonical(address: i64) -> i64 {
    let address = address & 0xffff_ffff;
    if (0x400000..0x440000).contains(&address) {
        0x400000 + ((address - 0x400000) & 0x1ffff)
    } else {
        address
    }
}

// ---- raw reads ----

const REGION_NAMES: &[(&str, Region)] = &[
    ("rom", Region::Rom),
    ("sound", Region::Sound),
    ("sprites", Region::Sprites),
    ("sprites_hi", Region::SpritesHi),
    ("tiles", Region::Tiles),
    ("tiles_hi", Region::TilesHi),
    ("samples", Region::Samples),
    ("eeprom", Region::Eeprom),
];

pub fn region_of_name(name: &str) -> Result<Region> {
    match REGION_NAMES.iter().find(|(known, _)| *known == name) {
        Some((_, region)) => Ok(*region),
        None => {
            let names: Vec<&str> = REGION_NAMES.iter().map(|(known, _)| *known).collect();
            fail!("unknown region {name:?} (expected {})", names.join(", "))
        }
    }
}

pub fn region_name(region: Region) -> &'static str {
    REGION_NAMES
        .iter()
        .find(|(_, known)| *known == region)
        .map_or("rom", |(name, _)| name)
}

pub fn hex_of_bytes(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(2 * bytes.len());
    for byte in bytes {
        let _ = write!(text, "{byte:02x}");
    }
    text
}

pub fn bytes_of_hex(text: &str) -> Result<Vec<u8>> {
    let mut digits = Vec::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b' ' | b'\t' | b'\r' | b'\n' => {}
            b'0'..=b'9' | b'a'..=b'f' | b'A'..=b'F' => digits.push(byte),
            _ => fail!("invalid hex byte string"),
        }
    }
    if digits.len() % 2 != 0 {
        fail!("hex byte strings need whole bytes");
    }
    let nibble = |digit: u8| (digit as char).to_digit(16).unwrap_or(0) as u8;
    Ok(digits
        .chunks(2)
        .map(|pair| nibble(pair[0]) << 4 | nibble(pair[1]))
        .collect())
}

pub fn read_bytes(image: &Image, addr: i64, len: i64) -> Result<Vec<u8>> {
    let (base, size) = (i64::from(image.base), image.len() as i64);
    if len < 0 || addr < base || addr - base + len > size {
        fail!(
            "read of {len} bytes at {} is outside the region ({}..{})",
            hex_alt(addr),
            hex_alt(base),
            hex_alt(base + size)
        );
    }
    let start = (addr - base) as usize;
    Ok(image.bytes[start..start + len as usize].to_vec())
}

/// `{region, addr, length, size, bytes}` with `bytes` as lowercase hex.
pub fn rom_read(region: &str, image: &Image, addr: i64, len: i64) -> Result<Value> {
    Ok(json!({
        "region": region,
        "addr": addr,
        "length": len,
        "size": image.len(),
        "bytes": hex_of_bytes(&read_bytes(image, addr, len)?),
    }))
}

// ---- listings ----

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    pub pc: Pc,
    pub length: u32,
    pub bytes: Vec<u8>,
    pub decoded: Decoded,
}

fn decoded_length(decoded: &Decoded) -> u32 {
    match decoded {
        Decoded::Insn(insn) => insn.length,
        Decoded::Illegal(illegal) => illegal.length,
    }
}

/// Decode consecutive instructions from `pc`. Stops after `count` lines or when `pc` reaches
/// `stop`, and at the end of the image.
pub fn disassemble(
    image: &Image,
    pc: Pc,
    count: Option<i64>,
    stop: Option<i64>,
) -> Result<Vec<Line>> {
    let limit = count.unwrap_or(i64::MAX);
    let base = i64::from(image.base);
    let end_of_image = base + image.len() as i64;
    if i64::from(pc) < base || i64::from(pc) >= end_of_image {
        fail!(
            "pc {} is outside the image ({}..{})",
            hex_alt(i64::from(pc)),
            hex_alt(base),
            hex_alt(end_of_image)
        );
    }
    let mut lines = Vec::new();
    let mut pc = i64::from(pc);
    let mut taken = 0;
    while !(taken >= limit || pc >= end_of_image || stop.is_some_and(|stop| pc >= stop)) {
        let at = pc as Pc;
        let decoded = decode::at(image, at);
        let length = i64::from(decoded_length(&decoded))
            .max(2)
            .min(end_of_image - pc);
        let start = (pc - base) as usize;
        let bytes = image.bytes[start..start + length as usize].to_vec();
        lines.push(Line {
            pc: at,
            length: length as u32,
            bytes,
            decoded,
        });
        pc += length;
        taken += 1;
    }
    Ok(lines)
}

fn reason_name(reason: &Reason) -> String {
    match reason {
        Reason::Unassigned => "unassigned".to_string(),
        Reason::IllegalOpcode => "illegal-opcode".to_string(),
        Reason::ALine => "a-line".to_string(),
        Reason::Truncated => "truncated".to_string(),
        Reason::MameDefault(MameDefault::Breakpoint) => "breakpoint".to_string(),
        Reason::MameDefault(MameDefault::FLine) => "f-line".to_string(),
        Reason::MameDefault(MameDefault::MovecControl(code)) => {
            format!("movec-control-{}", hex_alt(i64::from(*code)))
        }
    }
}

fn word_directive(bytes: &[u8]) -> String {
    let words: Vec<String> = bytes
        .chunks_exact(2)
        .map(|pair| format!("${:04x}", u16::from_be_bytes([pair[0], pair[1]])))
        .collect();
    if words.is_empty() {
        let items: Vec<String> = bytes.iter().map(|byte| format!("${byte:02x}")).collect();
        format!("dc.b {}", items.join(","))
    } else {
        format!("dc.w {}", words.join(","))
    }
}

fn spaced_hex(bytes: &[u8]) -> String {
    let words: Vec<String> = bytes
        .chunks_exact(2)
        .map(|pair| format!("{:04x}", u16::from_be_bytes([pair[0], pair[1]])))
        .collect();
    words.join(" ")
}

fn escape_name(escape: &Escape) -> &'static str {
    match escape {
        Escape::Return => "return",
        Escape::ExceptionReturn => "exception-return",
        Escape::Computed(_) => "computed",
        Escape::ModuleCall(_) => "module-call",
        Escape::Raises => "raises",
        Escape::Halt => "halt",
    }
}

fn ints<T: Into<Value>, I: IntoIterator<Item = T>>(values: I) -> Value {
    Value::Array(values.into_iter().map(Into::into).collect())
}

fn reference_json(reference: &Reference) -> Value {
    let mut fields = Map::new();
    fields.insert("role".into(), format::role_name(reference.role).into());
    if let Some(target) = reference.target {
        fields.insert("target".into(), i64::from(target).into());
    }
    if let Some(disp) = reference.a5_disp {
        fields.insert("a5_disp".into(), disp.into());
    }
    fields.insert("size".into(), i64::from(reference.size).into());
    fields.insert("indexed".into(), reference.indexed.into());
    Value::Object(fields)
}

impl Line {
    fn text(&self) -> String {
        match &self.decoded {
            Decoded::Insn(insn) => format::to_string(insn),
            Decoded::Illegal(_) => word_directive(&self.bytes),
        }
    }

    pub fn to_text(&self) -> String {
        let note = match &self.decoded {
            Decoded::Illegal(illegal) => {
                format!(
                    "  ; {} (vector {})",
                    reason_name(&illegal.reason),
                    illegal.vector
                )
            }
            Decoded::Insn(_) => String::new(),
        };
        format!(
            "{:06x}:  {:<24} {}{}",
            self.pc,
            spaced_hex(&self.bytes),
            self.text(),
            note
        )
    }

    pub fn to_json(&self, a5: Option<i64>) -> Value {
        let mut fields = Map::new();
        fields.insert("pc".into(), self.pc.into());
        fields.insert("length".into(), self.length.into());
        fields.insert("bytes".into(), hex_of_bytes(&self.bytes).into());
        match &self.decoded {
            Decoded::Illegal(illegal) => {
                fields.insert("ok".into(), false.into());
                fields.insert("reason".into(), reason_name(&illegal.reason).into());
                fields.insert("vector".into(), i64::from(illegal.vector).into());
                fields.insert("text".into(), self.text().into());
            }
            Decoded::Insn(insn) => {
                let flow = Flow::of_insn(insn);
                let targets: BTreeSet<Pc> = flow.targets.iter().copied().collect();
                fields.insert("ok".into(), true.into());
                fields.insert("op_name".into(), op_name(&insn.op).into());
                fields.insert("mnemonic".into(), format::mnemonic(&insn.op).into());
                fields.insert("operands".into(), format::operands(&insn.op).into());
                fields.insert("text".into(), format::to_string(insn).into());
                fields.insert("targets".into(), ints(targets));
                fields.insert("falls_through".into(), flow.falls_through.into());
                fields.insert(
                    "escape".into(),
                    flow.escape
                        .as_ref()
                        .map_or(Value::Null, |escape| escape_name(escape).into()),
                );
                fields.insert(
                    "refs".into(),
                    Value::Array(
                        format::references(a5, insn)
                            .iter()
                            .map(reference_json)
                            .collect(),
                    ),
                );
            }
        }
        Value::Object(fields)
    }
}

pub fn disasm_json(a5: Option<i64>, lines: &[Line]) -> Value {
    Value::Array(lines.iter().map(|line| line.to_json(a5)).collect())
}

// ---- vectors ----

fn vector_name(slot: u32) -> String {
    match slot {
        1 => "reset".into(),
        2 => "bus-error".into(),
        3 => "address-error".into(),
        4 => "illegal".into(),
        5 => "zero-divide".into(),
        6 => "chk".into(),
        7 => "trapv".into(),
        8 => "privilege".into(),
        9 => "trace".into(),
        10 => "line-a".into(),
        11 => "line-f".into(),
        24 => "spurious".into(),
        25..=31 => format!("irq{}", slot - 24),
        32..=47 => format!("trap{}", slot - 32),
        n => format!("v{n}"),
    }
}

fn vector_slot(name: &str) -> Option<u32> {
    let name = ocaml_trim(name).to_ascii_lowercase();
    let name = name.strip_prefix("vector:").unwrap_or(&name);
    (1..=255).find(|&slot| vector_name(slot) == name)
}

fn vector_target(rom: &Image, slot: u32) -> Pc {
    physical(rom.u32(4 * slot))
}

// ---- routines ----

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Vector,
    Ram,
    Config,
    Call,
    Indirect,
}

const KINDS: [Kind; 5] = [
    Kind::Vector,
    Kind::Ram,
    Kind::Config,
    Kind::Call,
    Kind::Indirect,
];

fn kind_name(kind: Kind) -> &'static str {
    match kind {
        Kind::Vector => "vector",
        Kind::Ram => "ram",
        Kind::Config => "config",
        Kind::Call => "call",
        Kind::Indirect => "indirect",
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum EdgeKind {
    Call,
    Tail,
    TableCall,
    TableJump,
    Fall,
}

fn edge_kind_name(kind: EdgeKind) -> &'static str {
    match kind {
        EdgeKind::Call => "call",
        EdgeKind::Tail => "tail",
        EdgeKind::TableCall => "table-call",
        EdgeKind::TableJump => "table-jump",
        EdgeKind::Fall => "fall",
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Edge {
    src: Pc,
    dst: Pc,
    site: Pc,
    kind: EdgeKind,
}

#[derive(Clone, Debug)]
struct Routine {
    entry: Pc,
    kinds: Vec<Kind>,
    vector_names: Vec<String>,
    pcs: Vec<Pc>,
}

impl Routine {
    fn kind(&self) -> Kind {
        self.kinds[0]
    }
}

/// Discovered routines, call graph, cross-references and flow of one decoded game.
#[derive(Clone)]
pub struct Analysis {
    program: Arc<Program>,
    profile: Option<Arc<Profile>>,
    crc: u32,
    a5: Option<i64>,
    a5_source: Option<&'static str>,
    a5_candidates: Vec<(i64, i64)>,
    live: PcSet,
    routines: PcMap<Routine>,
    owners: PcMap<Vec<Pc>>,
    callers: PcMap<Vec<Edge>>,
    callees: PcMap<Vec<Edge>>,
    unresolved: Vec<Pc>,
}

/// Calls, traps and module calls return to the following instruction.
fn continues(insn: &Insn, flow: &Flow) -> bool {
    flow.falls_through
        || matches!(
            insn.op,
            Op::Bsr(_) | Op::Jsr(_) | Op::Callm(..) | Op::Trap(_) | Op::Trapcc(..)
        )
}

fn is_call(op: &Op) -> bool {
    matches!(op, Op::Bsr(_) | Op::Jsr(_))
}

fn table_candidates(program: &Program, pc: Pc) -> &[Pc] {
    program
        .tables
        .get(&pc)
        .map(|table| table.candidates.as_slice())
        .unwrap_or_default()
}

fn successors(program: &Program, insn: &Insn) -> Vec<Pc> {
    let flow = Flow::of_insn(insn);
    let mut all: Vec<Pc> = flow.targets.clone();
    all.extend_from_slice(table_candidates(program, insn.pc));
    if continues(insn, &flow) {
        all.push(physical(insn.pc.wrapping_add(insn.length)));
    }
    all.retain(|pc| program.insn(*pc).is_some());
    all
}

fn reachable(program: &Program, seeds: &PcSet) -> PcSet {
    let mut live = PcSet::new();
    let mut stack: Vec<Pc> = seeds.iter().rev().copied().collect();
    while let Some(pc) = stack.pop() {
        if live.contains(&pc) {
            continue;
        }
        if let Some(insn) = program.insn(pc) {
            live.insert(pc);
            stack.extend(successors(program, insn));
        }
    }
    live
}

fn detect_a5(program: &Program, live: &PcSet) -> Vec<(i64, i64)> {
    let mut counts: BTreeMap<i64, i64> = BTreeMap::new();
    for pc in live {
        let value = match program.insn(*pc).map(|insn| &insn.op) {
            Some(Op::Lea(Ea::Absolute(value), 5))
            | Some(Op::Movea(Size::Long, Ea::Absolute(value), 5)) => i64::from(*value),
            Some(Op::Lea(Ea::Immediate(value), 5))
            | Some(Op::Movea(Size::Long, Ea::Immediate(value), 5)) => *value,
            _ => continue,
        };
        *counts.entry(value & 0xffff_ffff).or_insert(0) += 1;
    }
    let mut candidates: Vec<(i64, i64)> = counts.into_iter().collect();
    candidates.sort_by(|(a, count_a), (b, count_b)| count_b.cmp(count_a).then(a.cmp(b)));
    candidates
}

fn vector_entries(program: &Program) -> Vec<(Pc, u32)> {
    (1..=255)
        .filter_map(|slot| {
            let pc = vector_target(&program.game.rom, slot);
            (program.seeds.vectors.contains(&pc) && program.insn(pc).is_some())
                .then_some((pc, slot))
        })
        .collect()
}

struct Built {
    live: PcSet,
    routines: PcMap<Routine>,
    owners: PcMap<Vec<Pc>>,
    callers: PcMap<Vec<Edge>>,
    callees: PcMap<Vec<Edge>>,
    unresolved: Vec<Pc>,
}

/// The instructions a routine owns: reachable from `entry` without crossing another entry.
fn claim<'a>(program: &'a Program, entries: &PcSet, entry: Pc) -> BTreeMap<Pc, &'a Insn> {
    let mut seen: BTreeMap<Pc, &Insn> = BTreeMap::new();
    let mut stack = vec![entry];
    while let Some(pc) = stack.pop() {
        if seen.contains_key(&pc) {
            continue;
        }
        let Some(insn) = program.insn(pc) else {
            continue;
        };
        seen.insert(pc, insn);
        let flow = Flow::of_insn(insn);
        let mut local: Vec<Pc> = if is_call(&insn.op) {
            Vec::new()
        } else {
            flow.targets.clone()
        };
        if matches!(insn.op, Op::Jmp(_)) {
            local.extend_from_slice(table_candidates(program, pc));
        }
        if continues(insn, &flow) {
            local.push(physical(pc.wrapping_add(insn.length)));
        }
        stack.extend(local.into_iter().filter(|target| {
            (*target == entry || !entries.contains(target)) && program.insn(*target).is_some()
        }));
    }
    seen
}

fn build_routines(program: &Program, hits: &PcSet) -> Built {
    let seeds = &program.seeds;
    let vectors = vector_entries(program);
    let base_seeds: PcSet = seeds
        .vectors
        .iter()
        .chain(&seeds.configured)
        .chain(&seeds.ram_entries)
        .copied()
        .collect();
    let base_live = reachable(program, &base_seeds);
    let hit_seeds: PcSet = hits
        .iter()
        .copied()
        .filter(|pc| program.insn(*pc).is_some())
        .collect();
    let live = reachable(program, &base_seeds.union(&hit_seeds).copied().collect());
    let mut kinds: PcMap<Vec<Kind>> = PcMap::new();
    let mut names: PcMap<Vec<String>> = PcMap::new();
    let add = |kinds: &mut PcMap<Vec<Kind>>, pc: Pc, kind: Kind| {
        if program.insn(pc).is_some() {
            let known = kinds.entry(pc).or_default();
            if !known.contains(&kind) {
                known.push(kind);
            }
        }
    };
    for (pc, slot) in &vectors {
        add(&mut kinds, *pc, Kind::Vector);
        names.entry(*pc).or_default().push(vector_name(*slot));
    }
    for pc in &seeds.configured {
        add(&mut kinds, *pc, Kind::Config);
    }
    for pc in &seeds.ram_entries {
        add(&mut kinds, *pc, Kind::Ram);
    }
    for pc in &live {
        if let Some(insn) = program.insn(*pc)
            && matches!(insn.op, Op::Bsr(_) | Op::Jsr(_))
        {
            for target in Flow::of_insn(insn).targets {
                add(&mut kinds, target, Kind::Call);
            }
            for target in table_candidates(program, *pc) {
                add(&mut kinds, *target, Kind::Indirect);
            }
        }
    }
    let mut called = PcSet::new();
    for pc in &live {
        if let Some(insn) = program.insn(*pc) {
            called.extend(successors(program, insn));
        }
    }
    for pc in &hit_seeds {
        if !base_live.contains(pc) && !called.contains(pc) {
            add(&mut kinds, *pc, Kind::Indirect);
        }
    }
    let entries: PcSet = kinds.keys().copied().collect();
    let mut routines: PcMap<Routine> = PcMap::new();
    let mut owners: PcMap<Vec<Pc>> = PcMap::new();
    let mut edges: BTreeSet<Edge> = BTreeSet::new();
    for entry in &entries {
        let entry = *entry;
        let body = claim(program, &entries, entry);
        let pcs: Vec<Pc> = body.keys().copied().collect();
        let mut kind_list = kinds.get(&entry).cloned().unwrap_or_default();
        kind_list.sort();
        routines.insert(
            entry,
            Routine {
                entry,
                kinds: kind_list,
                vector_names: names.get(&entry).cloned().unwrap_or_default(),
                pcs: pcs.clone(),
            },
        );
        for pc in &pcs {
            owners.entry(*pc).or_default().push(entry);
        }
        for (pc, insn) in &body {
            let pc = *pc;
            let flow = Flow::of_insn(insn);
            let mut to_entries = |kind: EdgeKind, targets: &[Pc]| {
                for target in targets {
                    if entries.contains(target)
                        && (kind == EdgeKind::Call
                            || kind == EdgeKind::TableCall
                            || *target != entry)
                    {
                        edges.insert(Edge {
                            src: entry,
                            dst: *target,
                            site: pc,
                            kind,
                        });
                    }
                }
            };
            let table = table_candidates(program, pc);
            match insn.op {
                Op::Bsr(_) | Op::Jsr(_) => {
                    to_entries(EdgeKind::Call, &flow.targets);
                    to_entries(EdgeKind::TableCall, table);
                }
                Op::Jmp(_) => {
                    to_entries(EdgeKind::Tail, &flow.targets);
                    to_entries(EdgeKind::TableJump, table);
                }
                _ => to_entries(EdgeKind::Tail, &flow.targets),
            }
            if continues(insn, &flow) && !is_call(&insn.op) {
                to_entries(EdgeKind::Fall, &[physical(pc.wrapping_add(insn.length))]);
            }
        }
    }
    let mut callers: PcMap<Vec<Edge>> = PcMap::new();
    let mut callees: PcMap<Vec<Edge>> = PcMap::new();
    for edge in &edges {
        callers.entry(edge.dst).or_default().push(*edge);
        callees.entry(edge.src).or_default().push(*edge);
    }
    let unresolved: Vec<Pc> = live
        .iter()
        .copied()
        .filter(|pc| {
            program.insn(*pc).is_some_and(|insn| {
                matches!(Flow::of_insn(insn).escape, Some(Escape::Computed(_)))
                    && !program.tables.contains_key(pc)
            })
        })
        .collect();
    Built {
        live,
        routines,
        owners,
        callers,
        callees,
        unresolved,
    }
}

impl Analysis {
    /// Run discovery, find routines and, when given, attach profile hit counts. `a5` overrides
    /// the inferred small-data base register.
    pub fn make(profile: Option<Arc<Profile>>, a5: Option<i64>, game: Game) -> Result<Analysis> {
        let program = discovery::discover(game)?;
        Analysis::of_program(profile, a5, Arc::new(program))
    }

    pub fn of_program(
        profile: Option<Arc<Profile>>,
        a5: Option<i64>,
        program: Arc<Program>,
    ) -> Result<Analysis> {
        let rom = &program.game.rom;
        if !rom.contains_range(0, 4 * 256) {
            fail!("the main ROM is too small to hold the vector table");
        }
        let crc = rom.crc32();
        let hits = match &profile {
            None => PcSet::new(),
            Some(profile) => profile.hot(Cpu::Main, rom, &program.game.exclusions)?,
        };
        let built = build_routines(&program, &hits);
        let candidates = detect_a5(&program, &built.live);
        let (a5, a5_source) = match (a5, candidates.first()) {
            (Some(value), _) => (Some(value), Some("explicit")),
            (None, Some((value, _))) => (Some(*value), Some("detected")),
            (None, None) => (None, None),
        };
        Ok(Analysis {
            program,
            profile,
            crc,
            a5,
            a5_source,
            a5_candidates: candidates,
            live: built.live,
            routines: built.routines,
            owners: built.owners,
            callers: built.callers,
            callees: built.callees,
            unresolved: built.unresolved,
        })
    }

    // ---- lookup ----

    fn hits(&self, pc: Pc) -> Option<u64> {
        self.profile
            .as_ref()
            .and_then(|profile| profile.count(RecordKind::Hit, Cpu::Main, self.crc, pc))
    }

    /// The routine claiming a PC, else the nearest entry below it.
    fn owner(&self, pc: Pc) -> Option<Pc> {
        match self.owners.get(&pc) {
            Some(entries) => {
                let best = entries.iter().copied().filter(|entry| *entry <= pc).max();
                best.or_else(|| entries.last().copied())
            }
            None => self
                .routines
                .range(..=pc)
                .next_back()
                .map(|(entry, _)| *entry),
        }
    }

    fn ranges(&self, routine: &Routine) -> Vec<(Pc, Pc)> {
        let mut merged: Vec<(Pc, Pc)> = Vec::new();
        for pc in &routine.pcs {
            let length = self.program.insn(*pc).map_or(2, |insn| insn.length);
            match merged.last_mut() {
                Some((_, stop)) if *stop == *pc => *stop = pc + length,
                _ => merged.push((*pc, pc + length)),
            }
        }
        merged
    }

    fn routine_json(&self, routine: &Routine) -> Value {
        let ranges = self.ranges(routine);
        let bytes: u32 = ranges.iter().map(|(start, stop)| stop - start).sum();
        let edges = |map: &PcMap<Vec<Edge>>| map.get(&routine.entry).cloned().unwrap_or_default();
        let unique = |edges: Vec<Edge>, f: fn(&Edge) -> Pc| -> BTreeSet<Pc> {
            edges.iter().map(f).collect()
        };
        let total_hits = routine
            .pcs
            .iter()
            .filter_map(|pc| self.hits(*pc))
            .fold(0u64, u64::saturating_add);
        let mut fields = Map::new();
        fields.insert("entry".into(), routine.entry.into());
        fields.insert("name".into(), routine_name(routine.entry).into());
        fields.insert("kind".into(), kind_name(routine.kind()).into());
        fields.insert(
            "kinds".into(),
            routine
                .kinds
                .iter()
                .map(|kind| kind_name(*kind))
                .collect::<Vec<_>>()
                .into(),
        );
        fields.insert("vectors".into(), routine.vector_names.clone().into());
        fields.insert(
            "region".into(),
            (if routine.entry >= 0x400000 {
                "ram"
            } else {
                "rom"
            })
            .into(),
        );
        fields.insert("instructions".into(), routine.pcs.len().into());
        fields.insert("bytes".into(), bytes.into());
        fields.insert(
            "ranges".into(),
            Value::Array(
                ranges
                    .iter()
                    .map(|(start, stop)| json!([start, stop]))
                    .collect(),
            ),
        );
        fields.insert(
            "callers".into(),
            ints(unique(edges(&self.callers), |edge| edge.src)),
        );
        fields.insert(
            "callees".into(),
            ints(unique(edges(&self.callees), |edge| edge.dst)),
        );
        if self.profile.is_some() {
            fields.insert("entry_hits".into(), option_hits(self.hits(routine.entry)));
            fields.insert("hits".into(), option_hits(Some(total_hits)));
        }
        Value::Object(fields)
    }

    // ---- inspect ----

    fn callers_of(&self, entry: Pc) -> BTreeSet<Pc> {
        self.callers
            .get(&entry)
            .map(|edges| edges.iter().map(|edge| edge.src).collect())
            .unwrap_or_default()
    }

    fn ram_code_json(&self) -> Value {
        let program = &self.program;
        let specs = &program.game.config.ram_code;
        Value::Array(
            program
                .space
                .ram()
                .iter()
                .map(|ram| {
                    let spec = specs
                        .iter()
                        .find(|spec| spec.destination == ram.destination);
                    let instructions = ram
                        .decoded
                        .values()
                        .filter(|decoded| matches!(decoded, Decoded::Insn(_)))
                        .count();
                    let mut fields = Map::new();
                    fields.insert("destination".into(), ram.destination.into());
                    fields.insert("entry".into(), ram.entry.into());
                    fields.insert("length".into(), ram.payload.len().into());
                    fields.insert("instructions".into(), instructions.into());
                    fields.insert(
                        "illegal_words".into(),
                        (ram.decoded.len() - instructions).into(),
                    );
                    fields.insert(
                        "exits".into(),
                        ints(ram_code::exits(std::slice::from_ref(ram))),
                    );
                    fields.insert("callers".into(), ints(self.callers_of(ram.entry)));
                    if let Some(spec) = spec {
                        fields.insert("source".into(), spec.source.into());
                        fields.insert(
                            "transform".into(),
                            match spec.transform {
                                RamTransform::NegateBe32 => "negate_be32",
                            }
                            .into(),
                        );
                    }
                    Value::Object(fields)
                })
                .collect(),
        )
    }

    fn site_json(&self, pc: Pc) -> Value {
        let text = self
            .program
            .insn(pc)
            .map_or_else(|| "?".to_string(), format::to_string);
        let mut fields = Map::new();
        fields.insert("pc".into(), pc.into());
        fields.insert("routine".into(), option_int(self.owner(pc)));
        fields.insert("text".into(), text.into());
        if let Some(hits) = self.hits(pc) {
            fields.insert("hits".into(), hits_json(hits));
        }
        Value::Object(fields)
    }

    fn vectors_json(&self) -> Value {
        let program = &self.program;
        let rom = &program.game.rom;
        Value::Array(
            (1..=63)
                .map(|slot| {
                    let raw = rom.u32(4 * slot);
                    let pc = physical(raw);
                    json!({
                        "number": slot,
                        "name": vector_name(slot),
                        "raw": raw,
                        "target": pc,
                        "valid": pc >= 0x400 && pc & 1 == 0 && program.insn(pc).is_some(),
                    })
                })
                .collect(),
        )
    }

    fn a5_json(&self) -> Value {
        json!({
            "value": option_int(self.a5),
            "source": self.a5_source,
            "candidates": self.a5_candidates.iter()
                .map(|(value, count)| json!({"value": value, "count": count}))
                .collect::<Vec<_>>(),
        })
    }

    /// Game identity, vectors, routines, RAM code and unresolved computed sites. With
    /// `routines: false` the routine list is replaced by the counts.
    pub fn inspect_json(&self, routines: bool) -> Value {
        let program = &self.program;
        let game = &program.game;
        let all: Vec<&Routine> = self.routines.values().collect();
        let mut by_kind = Map::new();
        for kind in KINDS {
            by_kind.insert(
                kind_name(kind).into(),
                all.iter()
                    .filter(|routine| routine.kind() == kind)
                    .count()
                    .into(),
            );
        }
        let decoded = program
            .decoded
            .values()
            .filter(|decoded| matches!(decoded, Decoded::Insn(_)))
            .count();
        let summary = json!({
            "by_kind": Value::Object(by_kind),
            "live_instructions": self.live.len(),
            "decoded_instructions": decoded,
            "jump_tables": program.tables.len(),
        });
        let sha256 = Sha256::digest(&game.rom.bytes);
        let mut fields = Map::new();
        fields.insert("game".into(), game.config.game.id.clone().into());
        fields.insert("rom_size".into(), game.rom.len().into());
        fields.insert("rom_crc32".into(), format!("{:08x}", self.crc).into());
        fields.insert("rom_sha256".into(), hex_of_bytes(&sha256).into());
        fields.insert("a5".into(), option_int(self.a5));
        fields.insert("a5_info".into(), self.a5_json());
        fields.insert("vectors".into(), self.vectors_json());
        fields.insert("routine_count".into(), self.routines.len().into());
        fields.insert("summary".into(), summary);
        if routines {
            fields.insert(
                "routines".into(),
                Value::Array(
                    all.iter()
                        .map(|routine| self.routine_json(routine))
                        .collect(),
                ),
            );
        }
        fields.insert("ram_code".into(), self.ram_code_json());
        fields.insert(
            "unresolved_indirect_sites".into(),
            Value::Array(
                self.unresolved
                    .iter()
                    .map(|pc| self.site_json(*pc))
                    .collect(),
            ),
        );
        fields.insert(
            "profile".into(),
            match &self.profile {
                None => Value::Null,
                Some(profile) => {
                    let stats = profile.stats();
                    json!({
                        "identities": stats.identities,
                        "executed": stats.executed,
                        "cold_misses": stats.cold_misses,
                    })
                }
            },
        );
        Value::Object(fields)
    }

    // ---- xref ----

    fn parse_target(&self, text: &str) -> Result<Matcher> {
        let lowered = ocaml_trim(text).to_ascii_lowercase();
        let compact: String = lowered.chars().filter(|&c| c != ' ').collect();
        let range = |name: String, lo: i64, hi: i64| Matcher {
            describe: json!({"kind": name, "start": lo, "end": hi}),
            matches: Box::new(move |reference| overlaps(lo, hi, reference)),
        };
        if let Some((name, start, stop)) = REGIONS.iter().find(|(name, _, _)| *name == lowered) {
            return Ok(range(
                format!("region:{name}"),
                i64::from(*start),
                i64::from(*stop) - 1,
            ));
        }
        let bytes = compact.as_bytes();
        if bytes.len() > 2 && compact.starts_with("a5") && (bytes[2] == b'+' || bytes[2] == b'-') {
            let offset = signed_offset(&compact[2..])?;
            let direct = move |reference: &Reference| {
                reference.a5_disp.is_some_and(|disp| {
                    disp <= offset && offset < disp + i64::from(reference.size).max(1)
                })
            };
            return Ok(match self.a5 {
                Some(a5) => {
                    let address = (a5 + offset) & 0xffff_ffff;
                    Matcher {
                        describe: json!({"kind": "a5", "offset": offset, "address": address}),
                        matches: Box::new(move |reference| {
                            direct(reference) || overlaps(address, address, reference)
                        }),
                    }
                }
                None => Matcher {
                    describe: json!({"kind": "a5", "offset": offset, "address": Value::Null}),
                    matches: Box::new(direct),
                },
            });
        }
        if let Some(split) = compact.find('-')
            && split > 0
            && !compact.starts_with("a5")
        {
            let lo = i64::from(parse_address(&compact[..split])?);
            let hi = i64::from(parse_address(&compact[split + 1..])?);
            if hi < lo {
                fail!(
                    "range end {} is below its start {}",
                    hex_alt(hi),
                    hex_alt(lo)
                );
            }
            return Ok(range("range".to_string(), lo, hi));
        }
        let address = i64::from(parse_address(&compact)?);
        Ok(range("address".to_string(), address, address))
    }

    /// Fails for unknown targets. `role` is one of `all|read|write|rmw|call|branch|lea`; `write`
    /// also matches `rmw`.
    pub fn xref_json(&self, role: Option<&str>, limit: Option<i64>, target: &str) -> Result<Value> {
        let limit = limit.unwrap_or(500);
        let matcher = self.parse_target(target)?;
        let wanted = role_filter(role)?;
        let mut rows: Vec<(&Insn, Reference)> = Vec::new();
        for pc in &self.live {
            if let Some(insn) = self.program.insn(*pc) {
                for reference in format::references(self.a5, insn) {
                    if wanted(reference.role) && (matcher.matches)(&reference) {
                        rows.push((insn, reference));
                    }
                }
            }
        }
        let total = rows.len() as i64;
        let shown = limit.clamp(0, total) as usize;
        let refs: Vec<Value> = rows
            .iter()
            .take(shown)
            .map(|(insn, reference)| {
                let mut fields = Map::new();
                fields.insert("pc".into(), insn.pc.into());
                fields.insert("routine".into(), option_int(self.owner(insn.pc)));
                fields.insert("op_name".into(), op_name(&insn.op).into());
                fields.insert("text".into(), format::to_string(insn).into());
                fields.insert("role".into(), format::role_name(reference.role).into());
                fields.insert("target".into(), option_int(reference.target.map(i64::from)));
                fields.insert("a5_disp".into(), option_int(reference.a5_disp));
                fields.insert("size".into(), i64::from(reference.size).into());
                fields.insert("indexed".into(), reference.indexed.into());
                if let Some(hits) = self.hits(insn.pc) {
                    fields.insert("hits".into(), hits_json(hits));
                }
                Value::Object(fields)
            })
            .collect();
        Ok(json!({
            "target": target,
            "match": matcher.describe,
            "a5": option_int(self.a5),
            "total": total,
            "truncated": total > limit,
            "refs": refs,
        }))
    }

    // ---- flow ----

    fn edge_json(&self, towards: bool, edge: &Edge) -> Map<String, Value> {
        let mut fields = Map::new();
        fields.insert(
            "routine".into(),
            (if towards { edge.src } else { edge.dst }).into(),
        );
        fields.insert("site".into(), edge.site.into());
        fields.insert("kind".into(), edge_kind_name(edge.kind).into());
        if let Some(hits) = self.hits(edge.site) {
            fields.insert("hits".into(), hits_json(hits));
        }
        fields
    }

    fn tree(
        &self,
        remaining: i64,
        entry: Pc,
        seen: &mut BTreeSet<Pc>,
        shown: &mut Vec<Pc>,
    ) -> Vec<Value> {
        seen.insert(entry);
        let mut out = Vec::new();
        for edge in self
            .callees
            .get(&entry)
            .map(Vec::as_slice)
            .unwrap_or_default()
        {
            let repeated = seen.contains(&edge.dst);
            if !repeated {
                shown.push(edge.dst);
            }
            let children = if repeated || remaining <= 1 {
                Vec::new()
            } else {
                self.tree(remaining - 1, edge.dst, seen, shown)
            };
            let mut fields = self.edge_json(false, edge);
            fields.insert("repeated".into(), repeated.into());
            fields.insert("children".into(), Value::Array(children));
            out.push(Value::Object(fields));
        }
        out
    }

    pub fn flow_json(&self, depth: Option<i64>, target: &str) -> Result<Value> {
        let depth = depth.unwrap_or(2);
        if depth < 0 {
            fail!("--depth must not be negative");
        }
        if ocaml_trim(target).eq_ignore_ascii_case("?dispatch") {
            let indirect: Vec<Pc> = self
                .routines
                .iter()
                .filter(|(_, routine)| routine.kind() == Kind::Indirect)
                .map(|(entry, _)| *entry)
                .collect();
            return Ok(json!({
                "target": target,
                "dispatch": true,
                "callers": self.unresolved.iter().map(|pc| json!({
                    "routine": option_int(self.owner(*pc)),
                    "site": pc,
                    "kind": "dispatch",
                })).collect::<Vec<_>>(),
                "callees": indirect.iter().map(|entry| json!({
                    "routine": entry,
                    "site": Value::Null,
                    "kind": "dispatch",
                    "children": [],
                })).collect::<Vec<_>>(),
                "unresolved": self.unresolved.iter().map(|pc| self.site_json(*pc)).collect::<Vec<_>>(),
            }));
        }
        let pc = match vector_slot(target) {
            Some(slot) => vector_target(&self.program.game.rom, slot),
            None => parse_address(target)?,
        };
        let entry = if self.routines.contains_key(&pc) {
            pc
        } else {
            match self.owner(pc) {
                Some(entry) if self.owners.contains_key(&pc) => entry,
                _ => fail!(
                    "{} is not inside any discovered routine",
                    hex_alt(i64::from(pc))
                ),
            }
        };
        let Some(routine) = self.routines.get(&entry) else {
            fail!(
                "{} is not inside any discovered routine",
                hex_alt(i64::from(pc))
            )
        };
        let mut seen = BTreeSet::new();
        let mut shown = vec![entry];
        let callees = if depth == 0 {
            Vec::new()
        } else {
            self.tree(depth, entry, &mut seen, &mut shown)
        };
        let unresolved: BTreeSet<Pc> = shown
            .iter()
            .filter_map(|entry| self.routines.get(entry))
            .flat_map(|routine| routine.pcs.iter().copied())
            .filter(|pc| self.unresolved.contains(pc))
            .collect();
        let callers: Vec<Value> = self
            .callers
            .get(&entry)
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .map(|edge| Value::Object(self.edge_json(true, edge)))
            .collect();
        Ok(json!({
            "target": target,
            "pc": pc,
            "entry": entry,
            "name": routine_name(entry),
            "exact": pc == entry,
            "kind": kind_name(routine.kind()),
            "vectors": routine.vector_names.clone(),
            "callers": callers,
            "callees": callees,
            "unresolved": unresolved.iter().map(|pc| self.site_json(*pc)).collect::<Vec<_>>(),
        }))
    }
}

fn routine_name(entry: Pc) -> String {
    format!("sub_{entry:06x}")
}

fn option_int<T: Into<Value>>(value: Option<T>) -> Value {
    value.map_or(Value::Null, Into::into)
}

fn hits_json(count: u64) -> Value {
    let signed = count as i64;
    Value::from(if signed < 0 { i64::MAX } else { signed })
}

fn option_hits(count: Option<u64>) -> Value {
    count.map_or(Value::Null, hits_json)
}

struct Matcher {
    describe: Value,
    matches: Box<dyn Fn(&Reference) -> bool>,
}

fn fold_range(lo: i64, hi: i64) -> (i64, i64) {
    if lo >= 0x400000 && hi < 0x440000 {
        (canonical(lo), canonical(hi))
    } else {
        (lo, hi)
    }
}

fn signed_offset(text: &str) -> Result<i64> {
    let text = ocaml_trim(text);
    let (negative, rest) = match text.as_bytes().first() {
        Some(b'-') => (true, &text[1..]),
        Some(b'+') => (false, &text[1..]),
        _ => (false, text),
    };
    let value = i64::from(parse_address(rest)?);
    Ok(if negative { -value } else { value })
}

fn overlaps(lo: i64, hi: i64, reference: &Reference) -> bool {
    match reference.target {
        None => false,
        Some(target) => {
            let size = i64::from(reference.size).max(1);
            let first = canonical(i64::from(target));
            let last = first + size - 1;
            let (lo, hi) = fold_range(lo, hi);
            last >= lo && first <= hi
        }
    }
}

fn role_filter(role: Option<&str>) -> Result<fn(Role) -> bool> {
    Ok(match role {
        None | Some("all") => |_| true,
        Some("read") => |role| role == Role::Read,
        Some("write") => |role| role == Role::Write || role == Role::Rmw,
        Some("rmw") => |role| role == Role::Rmw,
        Some("call") => |role| role == Role::Call,
        Some("branch") => |role| role == Role::Branch,
        Some("lea") => |role| role == Role::Lea,
        Some(other) => {
            fail!("unknown --role {other:?} (expected all, read, write, rmw, call, branch, lea)")
        }
    })
}
