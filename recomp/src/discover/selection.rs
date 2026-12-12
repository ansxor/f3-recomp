use std::fmt::Write as _;

use super::code_space::{CodeSpace, Region};
use super::program::Program;
use crate::base::error::{Result, hex_alt};
use crate::base::pc::{Pc, PcMap, PcSet};
use crate::config::exclusion::Cpu;
use crate::config::{Config, EmitUnits, Profile};
use crate::m68k::decode::Decoded;
use crate::m68k::flow::Flow;
use crate::m68k::insn::Insn;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Disposition<'a> {
    Native(&'a Insn),
    ExceptionEntry(u32),
    Ram(&'a Insn),
    RamException(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Tier {
    Hot,
    Cold,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Mode {
    Baseline,
    Tiers,
    Slim,
}

#[derive(Clone, Copy, Debug)]
pub enum ProfileSel<'a> {
    Tiers(&'a Profile),
    Slim(&'a Profile),
}

/// The decoded instructions retained for emission. Entries borrow the
/// program's instructions.
#[derive(Clone, Debug)]
pub struct Selection<'a> {
    pub program: &'a Program,
    pub units: EmitUnits,
    pub mode: Mode,
    pub entries: PcMap<(Disposition<'a>, Tier)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Violation {
    UndecodedHook {
        unit_name: String,
        kind: &'static str,
        pc: Pc,
    },
    DroppedHook {
        unit_name: String,
        kind: &'static str,
        pc: Pc,
    },
    InaccessibleEntry(Pc),
    NoEntries,
    NoExecutableHits,
}

fn disposition<'a>(space: &CodeSpace, pc: Pc, decoded: &'a Decoded) -> Option<Disposition<'a>> {
    match (space.region(pc), decoded) {
        (Region::Rom, Decoded::Insn(insn)) => Some(Disposition::Native(insn)),
        (Region::Rom, Decoded::Illegal(illegal)) => {
            Some(Disposition::ExceptionEntry(illegal.vector))
        }
        (Region::Ram(_), Decoded::Insn(insn)) => Some(Disposition::Ram(insn)),
        (Region::Ram(_), Decoded::Illegal(illegal)) => {
            Some(Disposition::RamException(illegal.vector))
        }
        (Region::Excluded(_) | Region::Outside, _) => None,
    }
}

impl<'a> Selection<'a> {
    pub fn of_program(
        profile: Option<ProfileSel<'_>>,
        program: &'a Program,
    ) -> Result<Selection<'a>> {
        let config = &program.game.config;
        let hot =
            |profile: &Profile| profile.hot(Cpu::Main, &program.game.rom, &program.game.exclusions);
        let (mode, hot): (Mode, PcSet) = match profile {
            None => (Mode::Baseline, PcSet::new()),
            Some(ProfileSel::Tiers(profile)) => (Mode::Tiers, hot(profile)?),
            Some(ProfileSel::Slim(profile)) => (Mode::Slim, hot(profile)?),
        };
        let mut entries = PcMap::new();
        for (&pc, decoded) in &program.decoded {
            let Some(entry) = disposition(&program.space, pc, decoded) else {
                continue;
            };
            let ram = matches!(entry, Disposition::Ram(_) | Disposition::RamException(_));
            let tier = if mode == Mode::Baseline || ram || hot.contains(&pc) {
                Tier::Hot
            } else if mode == Mode::Tiers {
                Tier::Cold
            } else {
                continue;
            };
            entries.insert(pc, (entry, tier));
        }
        Ok(Selection {
            program,
            units: EmitUnits::of_config(config),
            mode,
            entries,
        })
    }

    pub fn config(&self) -> &'a Config {
        &self.program.game.config
    }

    pub fn check(&self) -> std::result::Result<(), Vec<Violation>> {
        let hot_rom = self.entries.values().any(|(disposition, tier)| {
            matches!(
                disposition,
                Disposition::Native(_) | Disposition::ExceptionEntry(_)
            ) && *tier == Tier::Hot
        });
        let mut violations = Vec::new();
        match self.mode {
            Mode::Baseline if self.entries.is_empty() => violations.push(Violation::NoEntries),
            Mode::Tiers | Mode::Slim if !hot_rom => violations.push(Violation::NoExecutableHits),
            _ => {}
        }
        for &pc in self.program.decoded.keys() {
            if matches!(
                self.program.space.region(pc),
                Region::Excluded(_) | Region::Outside
            ) {
                violations.push(Violation::InaccessibleEntry(pc));
            }
        }
        for unit in &self.config().video.emit_units {
            for (kind, pcs) in [("start", &unit.starts), ("end", &unit.ends)] {
                for &pc in pcs {
                    let unit_name = unit.name.clone();
                    let rom_insn = self.program.space.region(pc) == Region::Rom
                        && self.program.insn(pc).is_some();
                    if rom_insn && self.entries.contains_key(&pc) {
                        continue;
                    }
                    violations.push(if rom_insn {
                        Violation::DroppedHook {
                            unit_name,
                            kind,
                            pc,
                        }
                    } else {
                        Violation::UndecodedHook {
                            unit_name,
                            kind,
                            pc,
                        }
                    });
                }
            }
        }
        if violations.is_empty() {
            Ok(())
        } else {
            Err(violations)
        }
    }

    pub fn chain_candidates(&self, insn: &Insn, flow: &Flow) -> Vec<Pc> {
        self.program
            .chain_candidates(insn, flow, &|pc| self.entries.contains_key(&pc))
    }
}

/// OCaml `%S`: a double-quoted, escaped string literal.
pub fn ocaml_quote(text: &str) -> String {
    let mut quoted = String::from("\"");
    for byte in text.bytes() {
        match byte {
            b'"' => quoted.push_str("\\\""),
            b'\\' => quoted.push_str("\\\\"),
            b'\n' => quoted.push_str("\\n"),
            b'\t' => quoted.push_str("\\t"),
            b'\r' => quoted.push_str("\\r"),
            8 => quoted.push_str("\\b"),
            32..=126 => quoted.push(char::from(byte)),
            _ => {
                let _ = write!(quoted, "\\{byte:03}");
            }
        }
    }
    quoted.push('"');
    quoted
}

pub fn describe_violation(violation: &Violation) -> String {
    match violation {
        Violation::UndecodedHook {
            unit_name,
            kind,
            pc,
        } => format!(
            "emit unit {} {kind} {} is not a decoded instruction",
            ocaml_quote(unit_name),
            hex_alt(i64::from(*pc))
        ),
        Violation::DroppedHook {
            unit_name,
            kind,
            pc,
        } => format!(
            "emit unit {} {kind} {} is not retained by the slim profile; add it to the profile or use tiers",
            ocaml_quote(unit_name),
            hex_alt(i64::from(*pc))
        ),
        Violation::InaccessibleEntry(pc) => {
            format!(
                "discovery entry at inaccessible PC {}",
                hex_alt(i64::from(*pc))
            )
        }
        Violation::NoEntries => "discovery produced no instructions".to_string(),
        Violation::NoExecutableHits => {
            "profile contains no matching main executable hits".to_string()
        }
    }
}
