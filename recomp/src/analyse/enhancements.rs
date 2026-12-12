use std::fmt::Write as _;

use super::sprite::groups::Groups;
use crate::base::error::{Error, Result};
use crate::base::output::Output;
use crate::config::{Config, Follow};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FlickerHold {
    pub name: String,
    pub group_class: u32,
    pub anchor_class: u32,
    pub period: i64,
    pub follow: Follow,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Enhancements {
    pub game_frame_counter: i64,
    pub flicker_holds: Vec<FlickerHold>,
}

pub fn default(_config: &Config) -> Enhancements {
    Enhancements {
        game_frame_counter: 0,
        flicker_holds: Vec::new(),
    }
}

pub fn of_config(config: &Config, groups: &Groups) -> Result<Enhancements> {
    let writer = |name: &str, pc: u32| {
        groups.writer(pc).ok_or_else(|| {
            Error::at(
                config.path.clone(),
                format!("{name}: no sprite-group write at 0x{pc:x}"),
            )
        })
    };
    let mut flicker_holds = Vec::new();
    for hold in &config.enhancements.flicker_holds {
        let group = writer(&hold.name, hold.group_writer)?;
        let anchor = writer(&hold.name, hold.anchor_writer)?;
        if group.base != anchor.base {
            return Err(Error::at(
                config.path.clone(),
                format!("{}: sprite-group writer base registers differ", hold.name),
            ));
        }
        flicker_holds.push(FlickerHold {
            name: hold.name.clone(),
            group_class: group.group_class,
            anchor_class: anchor.group_class,
            period: hold.period,
            follow: hold.follow,
        });
    }
    Ok(Enhancements {
        game_frame_counter: config.enhancements.game_frame_counter,
        flicker_holds,
    })
}

/// Match the reference's json.dumps string literal, including ASCII-only output.
fn quote_name(name: &str) -> String {
    let mut quoted = String::from("\"");
    for ch in name.chars() {
        match u32::from(ch) {
            0x22 => quoted.push_str("\\\""),
            0x5c => quoted.push_str("\\\\"),
            0x08 => quoted.push_str("\\b"),
            0x0c => quoted.push_str("\\f"),
            0x0a => quoted.push_str("\\n"),
            0x0d => quoted.push_str("\\r"),
            0x09 => quoted.push_str("\\t"),
            n if (0x20..0x7f).contains(&n) => quoted.push(ch),
            n if n <= 0xffff => {
                let _ = write!(quoted, "\\u{n:04x}");
            }
            n => {
                let scalar = n - 0x10000;
                let _ = write!(
                    quoted,
                    "\\u{:04x}\\u{:04x}",
                    0xd800 + (scalar >> 10),
                    0xdc00 + (scalar & 0x3ff)
                );
            }
        }
    }
    quoted.push('"');
    quoted
}

impl Enhancements {
    pub fn render(&self) -> Output {
        let mut out = String::from(
            r#"#pragma once
#include <array>
#include <cstdint>

namespace f3rt::game_config {
struct FlickerHold {
    const char *name;
    uint8_t group_class, anchor_class, period;
    enum class Follow : uint8_t { Self, Anchor } follow;
};
"#,
        );
        let _ = writeln!(
            out,
            "inline constexpr uint32_t game_frame_counter = 0x{:x};",
            self.game_frame_counter
        );
        if self.flicker_holds.is_empty() {
            out.push_str("inline constexpr std::array<FlickerHold, 0> flicker_holds{};\n");
        } else {
            out.push_str("inline constexpr FlickerHold flicker_holds[] = {\n");
            for hold in &self.flicker_holds {
                let follow = match hold.follow {
                    Follow::Self_ => "Self",
                    Follow::Anchor => "Anchor",
                };
                let _ = writeln!(
                    out,
                    "    {{{}, {}, {}, {}, FlickerHold::Follow::{follow}}},",
                    quote_name(&hold.name),
                    hold.group_class,
                    hold.anchor_class,
                    hold.period
                );
            }
            out.push_str("};\n");
        }
        out.push_str("}\n");
        vec![("enhancements.hpp".to_string(), out)]
    }
}
