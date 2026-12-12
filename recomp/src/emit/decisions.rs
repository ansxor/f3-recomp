//! The decisions table: one TSV row per selected entry, readable back as a
//! parity input that fixes liveness and idle loops.

use std::fmt::Write as _;
use std::path::Path;

use crate::analyse::cfg::{self, Cfg};
use crate::analyse::idle_loop::{self, IdleLoop};
use crate::analyse::liveness::{self, FlagMode, Liveness};
use crate::analyse::pins;
use crate::analyse::sprite::groups::Groups;
use crate::base::ccr::{Ccr, Flag};
use crate::base::error::{Error, Result, hex_alt};
use crate::base::pc::{Pc, PcMap, PcSet, physical};
use crate::discover::selection::{self, Disposition, Selection};
use crate::m68k::flow::Flow;
use crate::m68k::insn::Insn;

pub const HEADER: &str =
    "pc\tdisposition\tlength\tflow\treads\twrites\tlive_out\tidle\tchain_candidates";

pub fn flags(mask: Ccr) -> String {
    if mask == Ccr::NONE {
        "-".to_string()
    } else {
        mask.to_string()
    }
}

pub fn check_selection(selection: &Selection) -> Result<()> {
    selection.check().map_err(|violations| {
        let text: Vec<String> = violations
            .iter()
            .map(selection::describe_violation)
            .collect();
        Error::at("selection", text.join("\n"))
    })
}

/// Pc-ordered sprite rows interleaved with the entry rows.
struct SpriteRows<'a> {
    remaining: &'a [(Pc, String)],
}

impl SpriteRows<'_> {
    fn emit(&mut self, output: &mut String, include: impl Fn(Pc) -> bool) {
        while let Some(((pc, row), rest)) = self.remaining.split_first() {
            if !include(*pc) {
                break;
            }
            output.push_str(row);
            self.remaining = rest;
        }
    }
}

pub fn render(
    selection: &Selection,
    sprite_rows: &[(Pc, String)],
    groups: &Groups,
) -> Result<String> {
    check_selection(selection)?;
    let semantics = cfg::semantics(selection);
    let pins = pins::collect(selection, &semantics, groups);
    let cfg: Cfg = cfg::build(selection, &semantics, &pins)?;
    let yields: PcSet = cfg.nodes.keys().copied().collect();
    let liveness: Liveness = liveness::solve(&yields, &cfg);
    let idle = idle_loop::find(selection.program, &|pc| cfg.native(pc));
    idle_loop::check_all(selection.program, &cfg, &idle).map_err(|violations| {
        let text: Vec<String> = violations
            .iter()
            .map(idle_loop::describe_violation)
            .collect();
        Error::at("idle loops", text.join("\n"))
    })?;
    let mut output = String::with_capacity(65536);
    output.push_str(HEADER);
    output.push('\n');
    let mut sprites = SpriteRows {
        remaining: sprite_rows,
    };
    for (&pc, (entry, _)) in &selection.entries {
        sprites.emit(&mut output, |sprite_pc| sprite_pc < pc);
        let instruction = |disposition: &str, insn: &Insn| {
            let flow = Flow::of_insn(insn);
            let candidates = match selection.chain_candidates(insn, &flow).as_slice() {
                [] => "-".to_string(),
                pcs => pcs
                    .iter()
                    .map(|pc| format!("0x{pc:06x}"))
                    .collect::<Vec<_>>()
                    .join(","),
            };
            (
                disposition.to_string(),
                insn.length.to_string(),
                flow.to_tsv(),
                candidates,
            )
        };
        let (disposition, length, flow, candidates) = match entry {
            Disposition::ExceptionEntry(vector) => (
                format!("exception:{vector}"),
                "-".to_string(),
                "escape".to_string(),
                "-".to_string(),
            ),
            Disposition::RamException(vector) => (
                format!("ram-exception:{vector}"),
                "-".to_string(),
                "escape".to_string(),
                "-".to_string(),
            ),
            Disposition::Native(insn) => instruction("native", insn),
            Disposition::Ram(insn) => instruction("ram", insn),
        };
        let (reads, writes, live_out) = match cfg.nodes.get(&pc) {
            None => ("-".to_string(), "-".to_string(), "-".to_string()),
            Some(node) => (
                flags(node.effects.reads),
                flags(node.effects.writes),
                flags(liveness.live_out(pc, FlagMode::Lazy)),
            ),
        };
        let idle = idle.get(&pc).map_or_else(
            || "-".to_string(),
            |lp: &IdleLoop| idle_loop::to_tsv(&lp.shape).to_string(),
        );
        let _ = writeln!(
            output,
            "0x{pc:06x}\t{disposition}\t{length}\t{flow}\t{reads}\t{writes}\t{live_out}\t{idle}\t{candidates}"
        );
        sprites.emit(&mut output, |sprite_pc| sprite_pc == pc);
    }
    sprites.emit(&mut output, |_| true);
    Ok(output)
}

/// OCaml `int_of_string_opt`: optional sign, `0x`/`0o`/`0b`/`0u` prefixes, `_` separators.
fn parse_int(text: &str) -> Option<i64> {
    let (negative, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    let lower = digits.to_ascii_lowercase();
    let (radix, body) = match lower.get(..2) {
        Some("0x") => (16, &lower[2..]),
        Some("0o") => (8, &lower[2..]),
        Some("0b") => (2, &lower[2..]),
        Some("0u") => (10, &lower[2..]),
        _ => (10, lower.as_str()),
    };
    if body.is_empty() || body.starts_with('_') {
        return None;
    }
    let clean: String = body.chars().filter(|&c| c != '_').collect();
    let value = i128::from_str_radix(&clean, radix).ok()?;
    let value = if negative { -value } else { value };
    i64::try_from(value).ok()
}

fn parse_flags(fail: &dyn Fn(String) -> Error, text: &str) -> Result<Ccr> {
    if text == "-" {
        return Ok(Ccr::NONE);
    }
    let mut mask = Ccr::NONE;
    for c in text.chars() {
        let flag = match c {
            'X' => Flag::X,
            'N' => Flag::N,
            'Z' => Flag::Z,
            'V' => Flag::V,
            'C' => Flag::C,
            _ => return Err(fail(format!("invalid live_out {text:?}"))),
        };
        mask = mask.union(Ccr::singleton(flag));
    }
    if text != flags(mask) {
        return Err(fail(format!("invalid live_out {text:?}")));
    }
    Ok(mask)
}

/// The live-out flags and idle-loop shape names of every instruction row in a decisions file.
pub fn read(path: &Path) -> Result<(PcMap<Ccr>, PcMap<String>)> {
    let name = path.display().to_string();
    let content = std::fs::read(path).map_err(|e| {
        let message = e.to_string();
        let message = message.split(" (os error").next().unwrap_or(&message);
        Error::msg(format!("{name}: {message}"))
    })?;
    let content = String::from_utf8_lossy(&content);
    let mut lines = content
        .split_inclusive('\n')
        .map(|line| line.strip_suffix('\n').unwrap_or(line));
    let fail =
        |line: usize, message: String| Error::at(name.as_str(), format!("line {line}: {message}"));
    if lines.next() != Some(HEADER) {
        return Err(fail(1, "invalid decisions header".to_string()));
    }
    let mut live_out = PcMap::new();
    let mut idle = PcMap::new();
    for (index, text) in lines.enumerate() {
        let line = index + 2;
        let columns: Vec<&str> = text.split('\t').collect();
        let [address, disposition, _, _, _, _, out, shape, _] = columns[..] else {
            return Err(fail(line, "expected nine TSV columns".to_string()));
        };
        let pc = match parse_int(address).and_then(|value| Pc::try_from(value).ok()) {
            Some(pc) if pc == physical(pc) && pc & 1 == 0 => pc,
            _ => return Err(fail(line, format!("invalid PC {address:?}"))),
        };
        match disposition {
            "sprite-writer" | "sprite-reset" => {}
            kind if kind.starts_with("exception:") || kind.starts_with("ram-exception:") => {
                if out != "-" || shape != "-" {
                    return Err(fail(
                        line,
                        format!(
                            "exception at {} has instruction decisions",
                            hex_alt(i64::from(pc))
                        ),
                    ));
                }
            }
            "native" | "fallback" | "ram" | "ram-fallback" => {
                if live_out.contains_key(&pc) {
                    return Err(fail(
                        line,
                        format!("duplicate instruction at {}", hex_alt(i64::from(pc))),
                    ));
                }
                match shape {
                    "-" => {}
                    "spin" | "poll" | "affine" => {
                        idle.insert(pc, shape.to_string());
                    }
                    _ => {
                        return Err(fail(
                            line,
                            format!("invalid idle shape {shape:?} at {}", hex_alt(i64::from(pc))),
                        ));
                    }
                }
                live_out.insert(pc, parse_flags(&|message| fail(line, message), out)?);
            }
            _ => return Err(fail(line, format!("invalid disposition {disposition:?}"))),
        }
    }
    Ok((live_out, idle))
}
