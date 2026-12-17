//! The sprite group tables derived from the provenance trace, and their
//! renderings (native Rust table, decision rows, JSON).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

use crate::analyse::sprite::value::{Field, Fields, hex, register_name};
use crate::base::json::{self, Json};
use crate::base::pc::Pc;
use crate::base::quoted;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Lane {
    X,
    Y,
    XY,
}

impl Lane {
    pub fn bits(self) -> u32 {
        match self {
            Lane::X => 1,
            Lane::Y => 2,
            Lane::XY => 3,
        }
    }

    fn names(self) -> &'static [&'static str] {
        match self {
            Lane::X => &["X"],
            Lane::Y => &["Y"],
            Lane::XY => &["X", "Y"],
        }
    }
}

pub const ABSENT: i64 = 0xffff;
pub const SHIFT: u32 = 8;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Writer {
    pub pc: Pc,
    pub cursor_reg: u8,
    pub base: u8,
    pub lane: Lane,
    pub x_offset: i64,
    pub y_offset: i64,
    pub group_class: u32,
    pub rigid: bool,
    pub root_offsets: Vec<Field>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unresolved {
    pub pc: Pc,
    pub cursor_reg: u8,
    pub base_reg: u8,
    pub lane: Lane,
    pub destination: String,
    pub reason: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClassificationKind {
    Reset,
    Continuation,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Classification {
    pub pc: Pc,
    pub base: u8,
    pub offset: i64,
    pub kind: ClassificationKind,
    pub instruction: String,
    pub evidence: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Groups {
    pub game_id: String,
    pub writers: Vec<Writer>,
    pub resets: Vec<Classification>,
    pub classifications: Vec<Classification>,
    pub unresolved: Vec<Unresolved>,
    pub stats: Vec<(&'static str, usize)>,
    reset_pcs: BTreeSet<Pc>,
}

fn class_key(writer: &Writer) -> (u8, i64, i64) {
    let (x, y) = match writer.lane {
        Lane::XY => (writer.x_offset, writer.y_offset),
        Lane::X => (writer.x_offset, writer.x_offset + 2),
        Lane::Y => (writer.y_offset - 2, writer.y_offset),
    };
    (writer.base, x, y)
}

/// Number each distinct (base, x, y) class from 1 in sorted key order.
pub fn assign_classes(mut writers: Vec<Writer>) -> Vec<Writer> {
    let keys: BTreeSet<_> = writers.iter().map(class_key).collect();
    let classes: BTreeMap<_, _> = keys
        .into_iter()
        .enumerate()
        .map(|(index, key)| (key, index as u32 + 1))
        .collect();
    for writer in &mut writers {
        writer.group_class = classes[&class_key(writer)];
    }
    writers
}

pub fn fields(writers: &[Writer]) -> Fields {
    writers
        .iter()
        .flat_map(|writer| {
            [writer.x_offset, writer.y_offset]
                .into_iter()
                .filter(|&offset| offset != ABSENT)
                .map(|offset| Field {
                    base: writer.base,
                    offset,
                })
        })
        .collect()
}

impl Groups {
    pub fn make(
        game_id: &str,
        instructions: usize,
        analysed: usize,
        dispatch_targets: usize,
        writers: Vec<Writer>,
        unresolved: Vec<Unresolved>,
        classifications: Vec<Classification>,
    ) -> Groups {
        let resets: Vec<Classification> = classifications
            .iter()
            .filter(|item| item.kind == ClassificationKind::Reset)
            .cloned()
            .collect();
        let resolved = writers.len();
        let unproven = unresolved.len();
        let stats = if instructions == 0 {
            vec![("instructions", 0), ("writers", 0), ("resolved", 0)]
        } else {
            let classes: BTreeSet<u32> = writers.iter().map(|writer| writer.group_class).collect();
            vec![
                ("instructions", instructions),
                ("analysed_instructions", analysed),
                ("dispatch_targets", dispatch_targets),
                ("x_y_writers", resolved + unproven),
                ("resolved_writers", resolved),
                ("unresolved_writers", unproven),
                ("undeclared_x_y_writers", unproven),
                ("root_fields", fields(&writers).len()),
                ("group_classes", classes.len()),
                ("field_writers", classifications.len()),
                ("resets", resets.len()),
            ]
        };
        let reset_pcs = resets.iter().map(|reset| reset.pc).collect();
        Groups {
            game_id: game_id.to_string(),
            writers,
            resets,
            classifications,
            unresolved,
            stats,
            reset_pcs,
        }
    }

    pub fn empty() -> Groups {
        Groups::make("", 0, 0, 0, Vec::new(), Vec::new(), Vec::new())
    }

    pub fn writer(&self, pc: Pc) -> Option<&Writer> {
        self.writers.iter().find(|writer| writer.pc == pc)
    }

    pub fn is_reset(&self, pc: Pc) -> bool {
        self.reset_pcs.contains(&pc)
    }

    pub fn stat(&self, name: &str) -> Option<usize> {
        self.stats
            .iter()
            .find(|(key, _)| *key == name)
            .map(|(_, count)| *count)
    }

    /// Native Rust table consumed by `f3rt_sprites::config`.
    pub fn render_rs(&self) -> String {
        let mut out = String::from("// Generated from user-supplied ROM. Do not commit.\n");
        if self.writers.is_empty() {
            out.push_str("pub const WRITES: &[crate::groups::SpriteGroupWrite] = &[];\n");
        } else {
            out.push_str("pub const WRITES: &[crate::groups::SpriteGroupWrite] = &[\n");
            for writer in &self.writers {
                let _ = writeln!(
                    out,
                    "    crate::groups::SpriteGroupWrite {{ pc: 0x{:08x}, base: {}, lane: {}, group_class: {}, shift: {}, x_offset: 0x{:0>4}, y_offset: 0x{:0>4} }},",
                    writer.pc,
                    writer.base,
                    writer.lane.bits(),
                    writer.group_class,
                    SHIFT,
                    hex(writer.x_offset),
                    hex(writer.y_offset)
                );
            }
            out.push_str("];\n");
        }
        if self.resets.is_empty() {
            out.push_str("pub const RESETS: &[crate::groups::SpriteGroupReset] = &[];\n");
        } else {
            out.push_str("pub const RESETS: &[crate::groups::SpriteGroupReset] = &[\n");
            for reset in &self.resets {
                let _ = writeln!(
                    out,
                    "    crate::groups::SpriteGroupReset {{ pc: 0x{:08x}, base: {}, offset: 0x{:0>4} }},",
                    reset.pc,
                    reset.base,
                    hex(reset.offset)
                );
            }
            out.push_str("];\n");
        }
        out
    }

    /// `(pc, row)` pairs in decision-table order: by pc, writers before resets.
    pub fn decision_rows(&self) -> Vec<(Pc, String)> {
        let mut rows: Vec<(Pc, u8, &'static str, String)> = Vec::new();
        for writer in &self.writers {
            let roots: Vec<String> = writer
                .root_offsets
                .iter()
                .map(|field| format!("{}:{}", field.base, field.offset))
                .collect();
            let record = format!(
                "{},{},{},{},{},{},{},{}",
                writer.cursor_reg,
                writer.base,
                writer.lane.bits(),
                writer.x_offset,
                writer.y_offset,
                writer.group_class,
                u8::from(writer.rigid),
                if roots.is_empty() {
                    "-".to_string()
                } else {
                    roots.join("+")
                }
            );
            rows.push((writer.pc, 0, "sprite-writer", record));
        }
        for reset in &self.resets {
            rows.push((
                reset.pc,
                1,
                "sprite-reset",
                format!("{},{}", reset.base, reset.offset),
            ));
        }
        rows.sort();
        rows.into_iter()
            .map(|(pc, _, kind, record)| {
                (
                    pc,
                    format!("0x{pc:06x}\t{kind}\t-\t{record}\t-\t-\t-\t-\t-\n"),
                )
            })
            .collect()
    }

    pub fn render_json(&self) -> String {
        fn array<T>(rows: &[T], render: impl Fn(&T) -> String) -> String {
            format!(
                "[{}]",
                rows.iter().map(render).collect::<Vec<_>>().join(", ")
            )
        }
        fn obj(fields: Vec<(&str, String)>) -> String {
            let body: Vec<String> = fields
                .into_iter()
                .map(|(key, value)| format!("{}: {value}", quoted::json(key)))
                .collect();
            format!("{{{}}}", body.join(", "))
        }
        let string = |value: &str| quoted::json(value);
        let number = |value: usize| value.to_string();
        let pc = |address: Pc| quoted::json(&format!("0x{address:06x}"));
        let reg = |index: u8| quoted::json(&register_name(index));
        let writes = array(&self.writers, |w| {
            obj(vec![
                ("pc", pc(w.pc)),
                ("cursor_register", reg(w.cursor_reg)),
                ("base", number(usize::from(w.base))),
                ("base_register", reg(w.base)),
                ("lane", w.lane.bits().to_string()),
                ("lane_names", array(w.lane.names(), |name| string(name))),
                ("group_class", number(w.group_class as usize)),
                ("shift", SHIFT.to_string()),
                ("x_offset", w.x_offset.to_string()),
                ("y_offset", w.y_offset.to_string()),
                ("rigid", w.rigid.to_string()),
                (
                    "root_fields",
                    array(&w.root_offsets, |f| string(&f.describe())),
                ),
            ])
        });
        let unresolved = array(&self.unresolved, |w| {
            obj(vec![
                ("pc", pc(w.pc)),
                ("cursor_register", reg(w.cursor_reg)),
                ("base_register", reg(w.base_reg)),
                ("lane", w.lane.bits().to_string()),
                ("destination", string(&w.destination)),
                ("reason", string(&w.reason)),
            ])
        });
        let classification = |item: &Classification, extra: Vec<(&str, String)>| {
            let mut fields = vec![
                ("pc", pc(item.pc)),
                ("base", number(usize::from(item.base))),
                ("base_register", reg(item.base)),
                ("offset", item.offset.to_string()),
                ("instruction", string(&item.instruction)),
                ("evidence", string(&item.evidence)),
            ];
            fields.extend(extra);
            obj(fields)
        };
        let summary = obj(self
            .stats
            .iter()
            .map(|(key, count)| (*key, number(*count)))
            .collect());
        let mut out = obj(vec![
            ("game", string(&self.game_id)),
            ("summary", summary),
            ("writes", writes),
            ("unresolved", unresolved),
            (
                "resets",
                array(&self.resets, |item| classification(item, Vec::new())),
            ),
            (
                "classifications",
                array(&self.classifications, |item| {
                    let kind = match item.kind {
                        ClassificationKind::Reset => "reset",
                        ClassificationKind::Continuation => "continuation",
                    };
                    classification(item, vec![("kind", string(kind))])
                }),
            ),
        ]);
        out.push('\n');
        out
    }
}

fn json_number(value: &Json) -> Option<i64> {
    value
        .as_i64()
        .or_else(|| value.as_u64().and_then(|value| i64::try_from(value).ok()))
}

fn json_pc(value: &Json) -> Option<u32> {
    match value {
        Json::String(text) => text
            .strip_prefix("0x")
            .and_then(|digits| u32::from_str_radix(digits, 16).ok()),
        _ => json_number(value).and_then(|value| u32::try_from(value).ok()),
    }
}

fn json_field<'a>(item: &'a Json, key: &str) -> std::result::Result<&'a Json, String> {
    json::member(item, key).ok_or_else(|| format!("sprite_groups.json: missing '{key}'"))
}

/// Rebuild the sprite group table from a previously emitted `sprite_groups.json`.
pub fn groups_from_json(text: &str) -> std::result::Result<Groups, String> {
    let root = json::parse(text)?;
    let array = |key: &str| -> std::result::Result<&[Json], String> {
        json::member(&root, key)
            .and_then(Json::as_array)
            .map(Vec::as_slice)
            .ok_or_else(|| format!("sprite_groups.json: missing array '{key}'"))
    };
    let writers = array("writes")?
        .iter()
        .map(|item| {
            let pc = json_pc(json_field(item, "pc")?)
                .ok_or_else(|| "sprite_groups.json: invalid writer pc".to_string())?;
            let base = json_number(json_field(item, "base")?)
                .and_then(|value| u8::try_from(value).ok())
                .ok_or_else(|| format!("sprite_groups.json: invalid writer base at 0x{pc:06x}"))?;
            let lane = match json_number(json_field(item, "lane")?) {
                Some(1) => Lane::X,
                Some(2) => Lane::Y,
                Some(3) => Lane::XY,
                _ => {
                    return Err(format!(
                        "sprite_groups.json: invalid writer lane at 0x{pc:06x}"
                    ));
                }
            };
            let group_class = json_number(json_field(item, "group_class")?)
                .and_then(|value| u32::try_from(value).ok())
                .ok_or_else(|| format!("sprite_groups.json: invalid group_class at 0x{pc:06x}"))?;
            let x_offset = json_number(json_field(item, "x_offset")?)
                .ok_or_else(|| format!("sprite_groups.json: invalid x_offset at 0x{pc:06x}"))?;
            let y_offset = json_number(json_field(item, "y_offset")?)
                .ok_or_else(|| format!("sprite_groups.json: invalid y_offset at 0x{pc:06x}"))?;
            Ok(Writer {
                pc,
                cursor_reg: base,
                base,
                lane,
                x_offset,
                y_offset,
                group_class,
                rigid: false,
                root_offsets: Vec::new(),
            })
        })
        .collect::<std::result::Result<Vec<_>, String>>()?;
    let classifications = array("resets")?
        .iter()
        .map(|item| {
            let pc = json_pc(json_field(item, "pc")?)
                .ok_or_else(|| "sprite_groups.json: invalid reset pc".to_string())?;
            let base = json_number(json_field(item, "base")?)
                .and_then(|value| u8::try_from(value).ok())
                .ok_or_else(|| format!("sprite_groups.json: invalid reset base at 0x{pc:06x}"))?;
            let offset = json_number(json_field(item, "offset")?)
                .ok_or_else(|| format!("sprite_groups.json: invalid reset offset at 0x{pc:06x}"))?;
            Ok(Classification {
                pc,
                base,
                offset,
                kind: ClassificationKind::Reset,
                instruction: String::new(),
                evidence: String::new(),
            })
        })
        .collect::<std::result::Result<Vec<_>, String>>()?;
    let game_id = json::member(&root, "game")
        .and_then(Json::as_str)
        .unwrap_or("");
    Ok(Groups::make(
        game_id,
        0,
        0,
        0,
        writers,
        Vec::new(),
        classifications,
    ))
}

/// Render the native Rust table from a previously emitted `sprite_groups.json`.
pub fn render_rs_from_json(text: &str) -> std::result::Result<String, String> {
    Ok(groups_from_json(text)?.render_rs())
}
