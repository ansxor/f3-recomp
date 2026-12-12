//! The sprite group tables derived from the provenance trace, and their
//! renderings (C++ header, decision rows, JSON).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

use crate::analyse::sprite::value::{Field, Fields, hex, register_name};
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

    pub fn render_hpp(&self) -> String {
        let mut out = String::with_capacity(1024);
        out.push_str("/* Generated from user-supplied ROM. Do not commit. */\n");
        out.push_str("#pragma once\n#include <span>\n#include \"f3rt/sprite_group.hpp\"\n");
        out.push_str("namespace f3rt::sprite_groups {\n");
        fn array<T>(
            out: &mut String,
            name: &str,
            typ: &str,
            rows: &[T],
            row: impl Fn(&mut String, &T),
        ) -> String {
            if rows.is_empty() {
                return format!("std::span<const {typ}>{{}}");
            }
            let _ = writeln!(out, "inline constexpr {typ} {name}[] = {{");
            for item in rows {
                row(out, item);
            }
            out.push_str("};\n");
            format!("std::span<const {typ}>({name})")
        }
        let writes = array(
            &mut out,
            "writes",
            "SpriteGroupWrite",
            &self.writers,
            |out, writer| {
                let _ = writeln!(
                    out,
                    "    {{0x{:08x}u, {}u, {}u, {}u, {}u, 0x{:0>4}u, 0x{:0>4}u}},",
                    writer.pc,
                    writer.base,
                    writer.lane.bits(),
                    writer.group_class,
                    SHIFT,
                    hex(writer.x_offset),
                    hex(writer.y_offset)
                );
            },
        );
        let resets = array(
            &mut out,
            "resets",
            "SpriteGroupReset",
            &self.resets,
            |out, reset| {
                let _ = writeln!(
                    out,
                    "    {{0x{:08x}u, {}u, 0u, 0x{:0>4}u}},",
                    reset.pc,
                    reset.base,
                    hex(reset.offset)
                );
            },
        );
        let _ = writeln!(
            out,
            "inline constexpr SpriteGroupTable table{{{writes}, {resets}}};"
        );
        out.push_str("} // namespace f3rt::sprite_groups\n");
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
