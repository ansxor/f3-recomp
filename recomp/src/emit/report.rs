//! Shared bodies of the analysis subcommands. The command line prints the text forms and JSON
//! forms from the same data; the JSON server returns the JSON forms.

use std::path::Path;

use serde_json::{Map, Value, json};

use crate::analyse::cfg;
use crate::analyse::inspect::Line;
use crate::analyse::irq_contract::{self, Verdict};
use crate::analyse::semantics;
use crate::analyse::sprite::trace::{self, Seed};
use crate::base::ccr::{Ccr, Flag};
use crate::base::error::{Error, Result, hex_alt};
use crate::base::image::Image;
use crate::base::output;
use crate::base::pc::Pc;
use crate::config::game::Game;
use crate::discover::program::Program;
use crate::discover::selection::ProfileSel;
use crate::emit::c;
use crate::emit::coverage;
use crate::emit::decisions;
use crate::emit::lower;
use crate::emit::memory_path::MemoryPath;
use crate::fail;
use crate::m68k::decode::{self, Decoded};

fn letters(mask: Ccr) -> String {
    if mask == Ccr::NONE {
        String::new()
    } else {
        mask.to_string()
    }
}

// ---- coverage ----

pub fn coverage_counts(game: &Game) -> Vec<(String, u64)> {
    coverage::unsupported(&game.rom, &game.exclusions)
}

fn coverage_total(counts: &[(String, u64)]) -> u64 {
    counts.iter().map(|(_, count)| count).sum()
}

pub fn coverage_text(counts: &[(String, u64)]) -> String {
    let mut text = String::new();
    for (name, count) in counts {
        text.push_str(&format!("{name}\t{count}\n"));
    }
    text.push_str(&format!("total\t{}\n", coverage_total(counts)));
    text
}

/// `{game, unsupported: {op_name: count}, total}`
pub fn coverage_json(game: &str, counts: &[(String, u64)]) -> Value {
    let unsupported: Map<String, Value> = counts
        .iter()
        .map(|(name, count)| (name.clone(), Value::from(*count)))
        .collect();
    json!({
        "game": game,
        "unsupported": Value::Object(unsupported),
        "total": coverage_total(counts),
    })
}

// ---- check-irq ----

#[derive(Clone, Debug)]
pub struct Irq {
    pub game: String,
    pub interrupt_observes: Ccr,
    pub handlers: Vec<(Pc, Verdict)>,
}

impl Irq {
    /// Whether a proven handler observes flags the configuration does not declare.
    pub fn undeclared(&self, handler: Pc) -> bool {
        match self.handlers.iter().find(|(known, _)| *known == handler) {
            Some((_, Verdict::Proven(flags))) => !flags.subset(self.interrupt_observes),
            _ => false,
        }
    }
}

pub fn check_irq(program: &Program) -> Result<Irq> {
    let selection = program.select(None)?;
    let cfg = cfg::of_selection(&selection)?;
    let verdicts = irq_contract::observed(program, &cfg);
    let handlers = irq_contract::handlers(&program.game.rom)
        .into_iter()
        .zip(verdicts)
        .collect();
    Ok(Irq {
        game: program.game.config.game.id.clone(),
        interrupt_observes: cfg.interrupt_observes,
        handlers,
    })
}

pub fn check_irq_text(irq: &Irq) -> String {
    let describe = |(handler, verdict): &(Pc, Verdict)| match verdict {
        Verdict::Proven(flags) => format!(
            "{} Proven {}{}",
            hex_alt(i64::from(*handler)),
            decisions::flags(*flags),
            if irq.undeclared(*handler) {
                " (undeclared)"
            } else {
                ""
            }
        ),
        Verdict::Unknown { handler, at, why } => {
            format!(
                "{} Unknown at {} ({why})",
                hex_alt(i64::from(*handler)),
                hex_alt(i64::from(*at))
            )
        }
    };
    let handlers: Vec<String> = irq.handlers.iter().map(describe).collect();
    format!(
        "{} [interrupt_observes={}] {}\n",
        irq.game,
        decisions::flags(irq.interrupt_observes),
        handlers.join(", ")
    )
}

pub fn check_irq_json(irq: &Irq) -> Value {
    let handler = |(pc, verdict): &(Pc, Verdict)| {
        let mut fields = Map::new();
        fields.insert("handler".into(), (*pc).into());
        match verdict {
            Verdict::Proven(flags) => {
                fields.insert("verdict".into(), "proven".into());
                fields.insert("flags".into(), letters(*flags).into());
                fields.insert("undeclared".into(), irq.undeclared(*pc).into());
            }
            Verdict::Unknown { at, why, .. } => {
                fields.insert("verdict".into(), "unknown".into());
                fields.insert("at".into(), (*at).into());
                fields.insert("why".into(), why.clone().into());
            }
        }
        Value::Object(fields)
    };
    json!({
        "game": irq.game,
        "interrupt_observes": letters(irq.interrupt_observes),
        "handlers": irq.handlers.iter().map(handler).collect::<Vec<_>>(),
    })
}

// ---- decisions ----

/// The TSV dump, or only the sprite rows when `sprite_only`. `sprite_rust_output` and
/// `sprite_stats` name files to write as a side effect.
pub fn decisions_tsv(
    sprite_rust_output: Option<&str>,
    sprite_stats: Option<&str>,
    writers: &[Seed],
    profile: Option<ProfileSel<'_>>,
    sprite_only: bool,
    program: &Program,
) -> Result<String> {
    let groups = trace::run(program, &program.game.config, writers)?;
    if let Some(path) = sprite_rust_output {
        output::write_file(Path::new(path), groups.render_rs())?;
    }
    if let Some(path) = sprite_stats {
        let text: String = groups
            .stats
            .iter()
            .map(|(key, count)| format!("{key}\t{count}\n"))
            .collect();
        output::write_file(Path::new(path), &text)?;
    }
    let rows = groups.decision_rows();
    if sprite_only {
        let body: String = rows.iter().map(|(_, row)| row.as_str()).collect();
        Ok(format!("{}\n{body}", decisions::HEADER))
    } else {
        let selection = program.select(profile)?;
        decisions::render(&selection, &rows, &groups)
    }
}

/// OCaml `int_of_string` for the spellings the TSV uses.
fn ocaml_int(text: &str) -> Option<i64> {
    let (negative, rest) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    let lower = rest.to_ascii_lowercase();
    let value = if let Some(digits) = lower.strip_prefix("0x") {
        i64::from_str_radix(digits, 16).ok()?
    } else if let Some(digits) = lower.strip_prefix("0o") {
        i64::from_str_radix(digits, 8).ok()?
    } else if let Some(digits) = lower.strip_prefix("0b") {
        i64::from_str_radix(digits, 2).ok()?
    } else {
        lower.parse::<i64>().ok()?
    };
    Some(if negative { -value } else { value })
}

fn int_field(text: &str) -> Result<i64> {
    match ocaml_int(text) {
        Some(value) => Ok(value),
        None => fail!("int_of_string"),
    }
}

/// `{game, sprite_only, columns, rows: [{pc, disposition, length, flow, ...}]}`
pub fn decisions_json(game: &str, sprite_only: bool, tsv: &str) -> Result<Value> {
    let nullable = |text: &str| {
        if text == "-" {
            Value::Null
        } else {
            Value::from(text)
        }
    };
    let columns: Vec<&str> = decisions::HEADER.split('\t').collect();
    let mut rows = Vec::new();
    for line in tsv.split('\n').skip(1) {
        let &[
            pc,
            disposition,
            length,
            flow,
            reads,
            writes,
            live_out,
            idle,
            chain,
        ] = line.split('\t').collect::<Vec<_>>().as_slice()
        else {
            continue;
        };
        let chain_candidates = if chain == "-" {
            Vec::new()
        } else {
            chain
                .split(',')
                .map(|pc| int_field(pc).map(Value::from))
                .collect::<Result<Vec<_>>>()?
        };
        rows.push(json!({
            "pc": int_field(pc)?,
            "disposition": disposition,
            "length": ocaml_int(length).map_or(Value::Null, Value::from),
            "flow": nullable(flow),
            "reads": nullable(reads),
            "writes": nullable(writes),
            "live_out": nullable(live_out),
            "idle": nullable(idle),
            "chain_candidates": chain_candidates,
        }));
    }
    Ok(json!({
        "game": game,
        "sprite_only": sprite_only,
        "columns": columns,
        "rows": rows,
    }))
}

// ---- lower ----

pub fn parse_live_out(value: &str) -> Result<Ccr> {
    let value = value.to_ascii_uppercase();
    if value == "NONE" {
        return Ok(Ccr::NONE);
    }
    let mut set = Ccr::NONE;
    for char in value.chars() {
        let flag = match char {
            'X' => Flag::X,
            'N' => Flag::N,
            'Z' => Flag::Z,
            'V' => Flag::V,
            'C' => Flag::C,
            _ => fail!("invalid --live-out {value:?}"),
        };
        set = set.union(Ccr::singleton(flag));
    }
    Ok(set)
}

pub fn parse_hex(hex: &str) -> Result<Vec<u8>> {
    let mut digits = Vec::with_capacity(hex.len());
    for byte in hex.bytes() {
        match byte {
            b' ' | b'\t' | b'\r' | b'\n' => {}
            b'0'..=b'9' | b'a'..=b'f' | b'A'..=b'F' => digits.push(byte),
            _ => fail!("invalid --hex byte string"),
        }
    }
    if digits.len() % 2 != 0 {
        fail!("--hex requires whole bytes");
    }
    let nibble = |digit: u8| (digit as char).to_digit(16).unwrap_or(0) as u8;
    Ok(digits
        .chunks(2)
        .map(|pair| nibble(pair[0]) << 4 | nibble(pair[1]))
        .collect())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lowered {
    pub line: Line,
    /// The C statements, or why they cannot be lowered.
    pub c: std::result::Result<Vec<c::Stmt>, String>,
}

pub fn lower(image: &Image, pc: Pc, count: i64, live_out: Ccr) -> Result<Vec<Lowered>> {
    let mut lowered = Vec::new();
    let mut pc = pc;
    for _ in 0..count.max(0) {
        let decoded = decode::at(image, pc);
        let length = match &decoded {
            Decoded::Insn(insn) => insn.length,
            Decoded::Illegal(illegal) => illegal.length,
        };
        let bytes = if image.contains_range(pc, length) {
            let start = (pc - image.base) as usize;
            image.bytes[start..start + length as usize].to_vec()
        } else {
            Vec::new()
        };
        let sem = semantics::of_decoded(pc, &decoded);
        let stmts = lower::entry(lower::FlagMode::Lazy, &sem, live_out, MemoryPath::Inline)
            .map(|entry| entry.stmts);
        lowered.push(Lowered {
            line: Line {
                pc,
                length,
                bytes,
                decoded,
            },
            c: stmts,
        });
        pc = pc.wrapping_add(length);
    }
    Ok(lowered)
}

/// The text printed by `f3recomp lower`. Fails for the first instruction that cannot be lowered.
pub fn lower_text(count: i64, lowered: &[Lowered]) -> Result<String> {
    let mut text = String::new();
    for item in lowered {
        match &item.c {
            Err(reason) => return Err(Error::at(format!("0x{:x}", item.line.pc), reason.clone())),
            Ok(stmts) => {
                if count == 1 {
                    text.push_str(&c::print_stmts(stmts));
                } else {
                    text.push_str(&format!(
                        "/* 0x{:x} */\n{}",
                        item.line.pc,
                        c::print_stmt(&c::Stmt::Block(stmts.clone()))
                    ));
                }
            }
        }
    }
    Ok(text)
}

/// `{pc, count, live_out, instructions: [{...disasm fields, c | error}]}`
pub fn lower_json(live_out: Ccr, lowered: &[Lowered]) -> Value {
    let instruction = |item: &Lowered| {
        let mut json = item.line.to_json(None);
        if let Value::Object(fields) = &mut json {
            match &item.c {
                Ok(stmts) => fields.insert("c".into(), c::print_stmts(stmts).into()),
                Err(reason) => fields.insert("error".into(), reason.clone().into()),
            };
        }
        json
    };
    json!({
        "pc": lowered.first().map_or(0, |item| item.line.pc),
        "count": lowered.len(),
        "live_out": letters(live_out),
        "instructions": lowered.iter().map(instruction).collect::<Vec<_>>(),
    })
}
