mod common;

use common::*;
use f3recomp::analyse::enhancements::{self, Enhancements, FlickerHold};
use f3recomp::analyse::sprite::groups::{Groups, Lane, Writer};
use f3recomp::config::Follow;

fn writer(pc: u32, base: u8, x_offset: i64, group_class: u32) -> Writer {
    Writer {
        pc,
        base,
        x_offset,
        group_class,
        cursor_reg: base,
        lane: Lane::XY,
        y_offset: x_offset + 2,
        rigid: false,
        root_offsets: Vec::new(),
    }
}

fn enhancement_groups(anchor_base: u8) -> Groups {
    Groups::make(
        "fixture",
        0,
        0,
        0,
        vec![writer(0x4010, 11, 4, 2), writer(0x4020, anchor_base, 0, 1)],
        Vec::new(),
        Vec::new(),
    )
}

const HEADER_PREFIX: &str = "#pragma once
#include <array>
#include <cstdint>

namespace f3rt::game_config {
struct FlickerHold {
    const char *name;
    uint8_t group_class, anchor_class, period;
    enum class Follow : uint8_t { Self, Anchor } follow;
};
";

fn resolve(holds: &str, groups: &Groups, expected: &str) {
    let config = parse(&enhancements_fixture("0x408328", holds)).unwrap();
    assert_rejected(enhancements::of_config(&config, groups), expected);
}

#[test]
fn unknown_group_writer() {
    resolve(
        &hold(&[("group_writer", "0x9998")]),
        &enhancement_groups(11),
        "no sprite-group write at 0x9998",
    );
}

#[test]
fn unknown_anchor_writer() {
    resolve(
        &hold(&[("anchor_writer", "0x9998")]),
        &enhancement_groups(11),
        "no sprite-group write at 0x9998",
    );
}

#[test]
fn base_mismatch() {
    resolve(&hold(&[]), &enhancement_groups(12), "base registers differ");
}

#[test]
fn resolve_holds_and_render_header() {
    let config = parse(&enhancements_fixture("0x408328", &hold(&[]))).unwrap();
    let spec = enhancements::of_config(&config, &enhancement_groups(11)).unwrap();
    let expected = Enhancements {
        game_frame_counter: 0x408328,
        flicker_holds: vec![FlickerHold {
            name: "object-shadow".to_string(),
            group_class: 2,
            anchor_class: 1,
            period: 2,
            follow: Follow::Self_,
        }],
    };
    assert_eq!(expected, spec, "resolved spec");
    compile_header(
        &spec.render(),
        r#"
#include "enhancements.hpp"
#include <string_view>
using namespace f3rt::game_config;
static_assert(game_frame_counter == 0x408328);
static_assert(std::size(flicker_holds) == 1);
constexpr auto hold = flicker_holds[0];
static_assert(std::string_view(hold.name) == "object-shadow");
static_assert(hold.group_class == 2 && hold.anchor_class == 1);
static_assert(hold.period == 2 && hold.follow == FlickerHold::Follow::Self);
"#,
        true,
    );
}

#[test]
fn default_ignores_holds() {
    let config = parse(&enhancements_fixture("0x408328", &hold(&[]))).unwrap();
    let spec = enhancements::default(&config);
    assert_eq!(
        Enhancements {
            game_frame_counter: 0,
            flicker_holds: Vec::new()
        },
        spec,
        "default spec"
    );
    compile_header(
        &spec.render(),
        r#"
#include "enhancements.hpp"
using namespace f3rt::game_config;
static_assert(game_frame_counter == 0 && flicker_holds.empty());
"#,
        true,
    );
}

#[test]
fn reference_name_escaping() {
    let spec = Enhancements {
        game_frame_counter: 0x408328,
        flicker_holds: vec![FlickerHold {
            name: "é😀\t\"\\".to_string(),
            group_class: 2,
            anchor_class: 1,
            period: 255,
            follow: Follow::Anchor,
        }],
    };
    let rendered = spec.render();
    let header = &rendered
        .iter()
        .find(|(name, _)| name == "enhancements.hpp")
        .expect("enhancements.hpp")
        .1;
    let expected = format!(
        "{HEADER_PREFIX}inline constexpr uint32_t game_frame_counter = 0x408328;
inline constexpr FlickerHold flicker_holds[] = {{
    {{\"\\u00e9\\ud83d\\ude00\\t\\\"\\\\\", 2, 1, 255, FlickerHold::Follow::Anchor}},
}};
}}
"
    );
    assert_eq!(expected, *header, "header");
}
