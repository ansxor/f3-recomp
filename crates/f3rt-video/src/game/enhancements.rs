//! Render-only sprite post-processing: an ordered chain of sprite stages.
//!
//! `RenderEnhancements` is the Rust owner of the enhancement pipeline the C++ runtime used to
//! orchestrate. It reads the game frame counter straight out of machine RAM through the shared
//! `f3rt_sprites` sprite-group tracker, so no host callbacks cross the ABI.

use f3rt_sprites::commandw::FullDetailRecord;
use f3rt_sprites::groups::SpriteGroupTracker;
use f3rt_sprites::presentation::{MachineRam, SpriteGroupSlot};

use crate::game::flicker_hold::{FlickerHoldConfig, FlickerHoldStage, SpriteFrame, SpriteGroups};
use crate::game::full_detail::{CommandwFullDetailStage, FullDetailLookup};
use crate::game::{SceneSprite, SpriteEnhancements};

/// Read-only view of the sprite groups and ROM images a stage resolves against.
#[derive(Clone, Copy)]
pub struct SpriteGroupsView<'a> {
    tracker: &'a SpriteGroupTracker,
    ram: MachineRam<'a>,
    rom: &'a [u8],
}

impl<'a> SpriteGroupsView<'a> {
    pub fn new(tracker: &'a SpriteGroupTracker, ram: &'a [u8], rom: &'a [u8]) -> Self {
        Self {
            tracker,
            ram: MachineRam::new(ram),
            rom,
        }
    }

    pub fn rom(&self) -> &'a [u8] {
        self.rom
    }
}

impl SpriteGroups for SpriteGroupsView<'_> {
    fn current_root(&self, key: u64) -> SpriteGroupSlot {
        self.tracker.current_root(key, self.ram)
    }
}

impl FullDetailLookup for SpriteGroupsView<'_> {
    fn full_detail_record(&self, key: u64, group_x: i32, group_y: i32) -> Option<FullDetailRecord> {
        self.tracker.full_detail_record(key, group_x, group_y)
    }
}

/// One configured enhancement stage (`f3rt::SpriteStage`).
pub enum SpriteStage {
    FlickerHold(FlickerHoldStage),
    FullDetail(CommandwFullDetailStage),
}

impl SpriteStage {
    fn present(
        &mut self,
        sprites: &mut Vec<SceneSprite>,
        groups: &SpriteGroupsView<'_>,
        game_frame: u16,
        flipped: bool,
    ) {
        match self {
            Self::FlickerHold(stage) => stage.present(
                sprites,
                &SpriteFrame {
                    groups,
                    game_frame,
                    flipped,
                },
            ),
            Self::FullDetail(stage) => stage.present(sprites, groups, groups.rom(), flipped),
        }
    }

    fn reset(&mut self) {
        match self {
            Self::FlickerHold(stage) => stage.reset(),
            Self::FullDetail(stage) => stage.reset(),
        }
    }

    fn report(&self) -> String {
        match self {
            Self::FlickerHold(stage) => stage.report(),
            Self::FullDetail(stage) => stage.report(),
        }
    }
}

/// `f3rt::RenderEnhancements`: the latched sprite list after every configured stage.
pub struct RenderEnhancements {
    game_frame_counter: u32,
    stages: Vec<SpriteStage>,
    presented: Vec<SceneSprite>,
}

impl RenderEnhancements {
    pub fn new(game_frame_counter: u32) -> Self {
        Self {
            game_frame_counter,
            stages: Vec::new(),
            presented: Vec::new(),
        }
    }

    pub fn push_flicker_hold(&mut self, config: FlickerHoldConfig) -> &mut Self {
        self.stages
            .push(SpriteStage::FlickerHold(FlickerHoldStage::new(config)));
        self
    }

    pub fn push_full_detail(&mut self, visible_y: i32, visible_height: i32) -> &mut Self {
        self.stages
            .push(SpriteStage::FullDetail(CommandwFullDetailStage::new(
                visible_y,
                visible_height,
            )));
        self
    }

    pub fn is_empty(&self) -> bool {
        self.stages.is_empty()
    }

    /// Runs every stage in insertion order. `groups` is `None`, or cannot supply the game frame,
    /// when the sprite group tracker has no frame counter: stages reset and `latched` passes
    /// through unchanged.
    pub fn present(
        &mut self,
        latched: &[SceneSprite],
        groups: Option<SpriteGroupsView<'_>>,
        flipped: bool,
        out: &mut Vec<SceneSprite>,
    ) {
        let frame = groups.and_then(|groups| {
            let counter = groups.ram.read_ram16(self.game_frame_counter)?;
            Some((groups, counter as u16))
        });
        if frame.is_none() {
            self.reset();
        }
        self.presented.clear();
        self.presented.extend_from_slice(latched);
        if let Some((groups, game_frame)) = frame {
            for stage in &mut self.stages {
                stage.present(&mut self.presented, &groups, game_frame, flipped);
            }
        }
        out.clear();
        out.extend_from_slice(&self.presented);
    }

    pub fn presented(&self) -> &[SceneSprite] {
        &self.presented
    }

    pub fn reset(&mut self) {
        self.presented.clear();
        for stage in &mut self.stages {
            stage.reset();
        }
    }

    pub fn report(&self) -> String {
        let mut out = String::new();
        for stage in &self.stages {
            out.push_str(&stage.report());
        }
        out
    }
}

impl SpriteEnhancements for RenderEnhancements {
    fn present(
        &mut self,
        latched: &[SceneSprite],
        groups: Option<SpriteGroupsView<'_>>,
        flipped: bool,
        out: &mut Vec<SceneSprite>,
    ) {
        RenderEnhancements::present(self, latched, groups, flipped, out);
    }

    fn reset(&mut self) {
        RenderEnhancements::reset(self);
    }

    fn report(&self, out: &mut String) {
        out.push_str(&RenderEnhancements::report(self));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode::pack_group_key;
    use f3rt_sprites::groups::SpriteGroupTable;
    use f3rt_sprites::presentation::RAM_BASE;

    const COUNTER: u32 = RAM_BASE + 0x100;

    fn config(follow_anchor: bool) -> FlickerHoldConfig {
        FlickerHoldConfig {
            name: "test".to_string(),
            group_class: 2,
            anchor_class: 1,
            period: 3,
            follow: if follow_anchor {
                crate::game::flicker_hold::FlickerFollow::Anchor
            } else {
                crate::game::flicker_hold::FlickerFollow::SelfFollow
            },
        }
    }

    fn ram_with_frame(frame: u16) -> Vec<u8> {
        let mut ram = vec![0u8; 0x20000];
        let offset = (COUNTER & 0x1ffff) as usize;
        ram[offset..offset + 2].copy_from_slice(&frame.to_be_bytes());
        ram
    }

    fn shadow() -> SceneSprite {
        SceneSprite {
            x: 20 << 8,
            group: pack_group_key(0x1234, 2, 0, 0),
            group_x: 10 << 8,
            ..SceneSprite::default()
        }
    }

    fn body() -> SceneSprite {
        SceneSprite {
            group: pack_group_key(0x1234, 1, 0, 0),
            group_x: 70 << 8,
            ..SceneSprite::default()
        }
    }

    #[test]
    fn reports_stages_in_insertion_order() {
        let mut enhancements = RenderEnhancements::new(COUNTER);
        enhancements.push_flicker_hold(config(true));
        enhancements.push_full_detail(16, 224);
        assert!(!enhancements.is_empty());
        assert_eq!(
            enhancements.report(),
            "flicker hold test: held_frames=0 drops=0 anchor_missing=0\n\
             full detail: frames=0 expanded_objects=0 expanded_sprites=0\n"
        );

        enhancements.push_flicker_hold(FlickerHoldConfig {
            name: "second".to_string(),
            ..config(true)
        });
        assert_eq!(
            enhancements.report(),
            "flicker hold test: held_frames=0 drops=0 anchor_missing=0\n\
             full detail: frames=0 expanded_objects=0 expanded_sprites=0\n\
             flicker hold second: held_frames=0 drops=0 anchor_missing=0\n"
        );

        enhancements.reset();
        assert!(enhancements.presented().is_empty());
        assert_eq!(
            enhancements.report(),
            "flicker hold test: held_frames=0 drops=0 anchor_missing=0\n\
             full detail: frames=0 expanded_objects=0 expanded_sprites=0\n\
             flicker hold second: held_frames=0 drops=0 anchor_missing=0\n"
        );
    }

    #[test]
    fn missing_frame_counter_resets_stages_and_passes_through() {
        let tracker = SpriteGroupTracker::new(SpriteGroupTable::default());
        let mut enhancements = RenderEnhancements::new(COUNTER);
        enhancements.push_flicker_hold(config(true));
        enhancements.push_full_detail(16, 224);
        let mut out = Vec::new();
        let latched = [shadow(), body()];

        let ram = ram_with_frame(4);
        enhancements.present(
            &latched,
            Some(SpriteGroupsView::new(&tracker, &ram, &[])),
            false,
            &mut out,
        );
        assert_eq!(out, latched);
        assert_ne!(enhancements.report(), String::new());
        assert!(!enhancements.presented().is_empty());

        // A ram image too short for the counter cannot supply a game frame.
        enhancements.present(
            &latched,
            Some(SpriteGroupsView::new(&tracker, &ram[..8], &[])),
            false,
            &mut out,
        );
        assert_eq!(out, latched);
        assert_eq!(
            enhancements.report(),
            "flicker hold test: held_frames=0 drops=0 anchor_missing=0\n\
             full detail: frames=1 expanded_objects=0 expanded_sprites=0\n"
        );

        // No tracker at all behaves the same way.
        enhancements.present(&latched, None, false, &mut out);
        assert_eq!(out, latched);
        assert_eq!(
            enhancements.report(),
            "flicker hold test: held_frames=0 drops=0 anchor_missing=0\n\
             full detail: frames=1 expanded_objects=0 expanded_sprites=0\n"
        );
    }

    #[test]
    fn flicker_hold_and_full_detail_share_the_stage_list() {
        let tracker = SpriteGroupTracker::new(SpriteGroupTable::default());
        let mut enhancements = RenderEnhancements::new(COUNTER);
        enhancements.push_flicker_hold(config(true));
        enhancements.push_full_detail(16, 224);
        let mut out = Vec::new();

        let ram = ram_with_frame(4);
        let mut latched = vec![shadow(), body()];
        enhancements.present(
            &latched,
            Some(SpriteGroupsView::new(&tracker, &ram, &[])),
            false,
            &mut out,
        );
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].blend_weight, 1.0 / 3.0);
        assert_eq!(out[1].blend_weight, 1.0);

        // The body moves; the flicker stage reinserts the held shadow at the anchor offsets.
        latched.clear();
        let mut body = body();
        body.group_x += 5 << 8;
        latched.push(body);
        let ram = ram_with_frame(5);
        enhancements.present(
            &latched,
            Some(SpriteGroupsView::new(&tracker, &ram, &[])),
            false,
            &mut out,
        );
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].group, shadow().group);
        assert_eq!(out[0].x, 25 << 8);
        assert_eq!(
            enhancements.report(),
            "flicker hold test: held_frames=1 drops=0 anchor_missing=0\n\
             full detail: frames=2 expanded_objects=0 expanded_sprites=0\n"
        );
    }
}
