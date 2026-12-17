//! Generated game sprite tables and enhancement configuration.
//!
//! `f3recomp` emits `sprite_groups.rs` and `enhancements.rs`. CMake
//! passes their paths through `F3_SPRITE_GROUPS_RS` and `F3_ENHANCEMENTS_RS`; without them
//! (bare workspace builds and tests) the tables are empty and no enhancements are registered.

use crate::enhancements::EnhancementSet;
use crate::groups::{SpriteGroupReset, SpriteGroupTable, SpriteGroupWrite};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Follow {
    SelfFollow,
    Anchor,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FlickerHold {
    pub name: &'static str,
    pub group_class: u8,
    pub anchor_class: u8,
    pub period: u8,
    pub follow: Follow,
}

mod generated {
    #[cfg(f3_sprite_groups)]
    mod sprite_groups {
        include!(env!("F3_SPRITE_GROUPS_RS"));
    }

    #[cfg(not(f3_sprite_groups))]
    mod sprite_groups {
        pub const WRITES: &[crate::groups::SpriteGroupWrite] = &[];
        pub const RESETS: &[crate::groups::SpriteGroupReset] = &[];
    }

    #[cfg(f3_enhancements)]
    mod enhancements {
        include!(env!("F3_ENHANCEMENTS_RS"));
    }

    #[cfg(not(f3_enhancements))]
    mod enhancements {
        use super::super::FlickerHold;

        pub const DEFAULT_SET: &str = "";
        pub const GAME_FRAME_COUNTER: u32 = 0;
        pub const FLICKER_HOLDS: &[FlickerHold] = &[];
    }

    pub use enhancements::{DEFAULT_SET, FLICKER_HOLDS, GAME_FRAME_COUNTER};
    pub use sprite_groups::{RESETS, WRITES};
}

pub fn default_set() -> &'static str {
    generated::DEFAULT_SET
}

pub fn game_frame_counter() -> u32 {
    generated::GAME_FRAME_COUNTER
}

pub fn flicker_holds() -> &'static [FlickerHold] {
    generated::FLICKER_HOLDS
}

pub fn table_writes() -> &'static [SpriteGroupWrite] {
    generated::WRITES
}

pub fn table_resets() -> &'static [SpriteGroupReset] {
    generated::RESETS
}

pub fn has_sprite_groups() -> bool {
    !generated::WRITES.is_empty()
}

pub fn game_sprite_group_table() -> SpriteGroupTable<'static> {
    SpriteGroupTable {
        writes: generated::WRITES,
        resets: generated::RESETS,
    }
}

pub fn game_enhancements() -> EnhancementSet {
    EnhancementSet::from_config(
        generated::DEFAULT_SET,
        generated::GAME_FRAME_COUNTER,
        generated::FLICKER_HOLDS,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_detail_is_registered_only_for_commandw() {
        let commandw = EnhancementSet::from_config("commandw", 0x408328, &[]);
        let names: Vec<&str> = commandw
            .entries()
            .iter()
            .map(|entry| entry.name.as_str())
            .collect();
        assert_eq!(names, ["full-detail"]);
        assert!(commandw.full_detail_enabled());

        let other = EnhancementSet::from_config("landmakrj", 0, &[]);
        assert!(other.entries().is_empty());
        assert!(!other.full_detail_enabled());
    }

    #[test]
    fn flicker_holds_follow_config_order_and_gpu_backend() {
        use crate::enhancements::{EnhancementKind, VideoBackend};

        let holds = [
            FlickerHold {
                name: "first",
                group_class: 2,
                anchor_class: 1,
                period: 3,
                follow: Follow::SelfFollow,
            },
            FlickerHold {
                name: "second",
                group_class: 4,
                anchor_class: 3,
                period: 2,
                follow: Follow::Anchor,
            },
        ];
        let set = EnhancementSet::from_config("commandw", 0x1234, &holds);
        let entries: Vec<(&str, EnhancementKind, &[VideoBackend])> = set
            .entries()
            .iter()
            .map(|entry| (entry.name.as_str(), entry.kind, entry.backends.as_slice()))
            .collect();
        assert_eq!(
            entries,
            [
                (
                    "full-detail",
                    EnhancementKind::FullDetail,
                    &[VideoBackend::Cpu, VideoBackend::Gpu][..]
                ),
                (
                    "first",
                    EnhancementKind::FlickerHold,
                    &[VideoBackend::Gpu][..]
                ),
                (
                    "second",
                    EnhancementKind::FlickerHold,
                    &[VideoBackend::Gpu][..]
                ),
            ]
        );
        assert!(!set.is_enabled("first", VideoBackend::Cpu));
        assert!(set.is_enabled("first", VideoBackend::Gpu));

        let plan = set.render_plan(VideoBackend::Gpu, 24, 232);
        assert_eq!(plan.game_frame_counter, 0x1234);
        assert_eq!(plan.stages.len(), 3);
        let crate::enhancements::EnhancementStage::FlickerHold(first) = &plan.stages[1] else {
            panic!("expected flicker hold");
        };
        assert_eq!(first.name, "first");
        assert_eq!(
            (first.group_class, first.anchor_class, first.period),
            (2, 1, 3)
        );
        assert_eq!(first.follow, Follow::SelfFollow);
    }
}
