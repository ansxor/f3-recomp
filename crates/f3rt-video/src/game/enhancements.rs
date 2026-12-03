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

    #[test]
    fn full_detail_expands_into_sprites_held_by_flicker_hold_and_resets_on_missing_counter() {
        use f3rt_sprites::commandw::{
            BODY_SINGLE_PC, DESC_TABLE_ADDR, OBJ_COLOR_OFF, OBJ_FLAGS0_OFF, OBJ_FLAGS1_OFF,
            OBJ_FULL_DETAIL_DESC_OFF, OBJ_SCREEN_X_OFF, OBJ_SCREEN_Y_OFF, SIZE_OFFSET_TABLE_ADDR,
        };
        use f3rt_sprites::groups::{CpuRegs, SpriteGroupWrite};
        use f3rt_sprites::presentation::GRAPHICS_BASE;

        const OBJ_ADDR: u32 = RAM_BASE + 0x400;
        const WRITES: [SpriteGroupWrite; 1] = [SpriteGroupWrite {
            pc: BODY_SINGLE_PC,
            base: 8 + 3, // A3
            lane: 3,     // XY
            group_class: 1,
            shift: 8,
            x_offset: OBJ_SCREEN_X_OFF as u16,
            y_offset: OBJ_SCREEN_Y_OFF as u16,
        }];

        let mut rom = vec![0u8; 0x0d0000];
        let desc_ptr = 0x010000usize;
        rom[DESC_TABLE_ADDR + 4..DESC_TABLE_ADDR + 8]
            .copy_from_slice(&(desc_ptr as u32).to_be_bytes());
        rom[desc_ptr..desc_ptr + 2].copy_from_slice(&1u16.to_be_bytes());
        rom[desc_ptr + 2..desc_ptr + 4].copy_from_slice(&1u16.to_be_bytes());
        let hdr = desc_ptr + 4;
        for (i, delta) in [10u16, 10, 14].into_iter().enumerate() {
            rom[hdr + i * 2..hdr + i * 2 + 2].copy_from_slice(&delta.to_be_bytes());
        }
        for (i, tile) in [10u16, 11, 12, 13].into_iter().enumerate() {
            rom[hdr + 6 + i * 2..hdr + 8 + i * 2].copy_from_slice(&tile.to_be_bytes());
        }
        let zero_tbl = 0x020000usize;
        for dim in 0..8usize {
            rom[SIZE_OFFSET_TABLE_ADDR + dim * 4..SIZE_OFFSET_TABLE_ADDR + dim * 4 + 4]
                .copy_from_slice(&(zero_tbl as u32).to_be_bytes());
        }

        let write_obj = |ram: &mut [u8], screen_x: i16, screen_y: i16| {
            let base = (OBJ_ADDR & 0x1ffff) as usize;
            ram[base + OBJ_FLAGS0_OFF] = 0x80; // visible, screen-space
            ram[base + OBJ_FLAGS1_OFF] = 0x04; // lod = 1 (non-zero triggers full detail)
            ram[base + OBJ_SCREEN_X_OFF..base + OBJ_SCREEN_X_OFF + 2]
                .copy_from_slice(&screen_x.to_be_bytes());
            ram[base + OBJ_SCREEN_Y_OFF..base + OBJ_SCREEN_Y_OFF + 2]
                .copy_from_slice(&screen_y.to_be_bytes());
            ram[base + OBJ_COLOR_OFF] = 5;
            ram[base + OBJ_FULL_DETAIL_DESC_OFF..base + OBJ_FULL_DETAIL_DESC_OFF + 2]
                .copy_from_slice(&1u16.to_be_bytes());
        };

        let mut ram = ram_with_frame(4);
        write_obj(&mut ram, 248, 120);

        let mut tracker = SpriteGroupTracker::new(SpriteGroupTable {
            writes: &WRITES,
            resets: &[],
        });
        tracker.enable_commandw_full_detail();
        let regs = CpuRegs {
            pc: BODY_SINGLE_PC,
            d: [0; 8],
            a: [0, 0, 0, OBJ_ADDR, 0, 0, 0],
        };
        tracker.note_write(GRAPHICS_BASE + 4, 4, &regs, MachineRam::new(&ram), 4);
        let group = tracker.slot(0);
        assert_ne!(group.key, 0);

        // Full detail runs first (expands class 1 body), then flicker hold caches the expanded
        // 4-tile grid (class 1) anchored to class 2.
        let mut enhancements = RenderEnhancements::new(COUNTER);
        enhancements.push_full_detail(16, 224);
        enhancements.push_flicker_hold(FlickerHoldConfig {
            group_class: 1,
            anchor_class: 2,
            ..config(true)
        });

        let expanded_source = SceneSprite {
            tile: 999,
            group: group.key,
            group_x: group.x,
            group_y: group.y,
            group_pc: group.pc,
            blend_weight: 1.0,
            ..SceneSprite::default()
        };
        let anchor = SceneSprite {
            group: pack_group_key(OBJ_ADDR, 2, 0, 0),
            group_x: 70 << 8,
            group_y: 40 << 8,
            blend_weight: 1.0,
            ..SceneSprite::default()
        };
        let mut out = Vec::new();
        enhancements.present(
            &[expanded_source, anchor],
            Some(SpriteGroupsView::new(&tracker, &ram, &rom)),
            false,
            &mut out,
        );
        assert_eq!(out.len(), 5, "1 sprite must expand to 4 + 1 anchor");
        let expanded_tiles: Vec<u32> = out[..4].iter().map(|s| s.tile).collect();
        assert_eq!(expanded_tiles, vec![10, 11, 12, 13]);
        assert!(out[..4].iter().all(|s| s.blend_weight == 1.0 / 3.0));
        let initial_x: Vec<i32> = out[..4].iter().map(|s| s.x).collect();

        // Next game frame: class-2 body drops out while anchor shifts +5; flicker hold must hold
        // all 4 expanded tiles and shift them by +5.
        let mut ram5 = ram_with_frame(5);
        write_obj(&mut ram5, 248, 120);
        let mut moved_anchor = anchor;
        moved_anchor.group_x += 5 << 8;
        enhancements.present(
            &[moved_anchor],
            Some(SpriteGroupsView::new(&tracker, &ram5, &rom)),
            false,
            &mut out,
        );
        assert_eq!(out.len(), 5, "all 4 expanded tiles must be held");
        let held_tiles: Vec<u32> = out[..4].iter().map(|s| s.tile).collect();
        assert_eq!(held_tiles, vec![10, 11, 12, 13]);
        let held_x: Vec<i32> = out[..4].iter().map(|s| s.x).collect();
        assert_eq!(
            held_x,
            initial_x.iter().map(|x| x + (5 << 8)).collect::<Vec<_>>()
        );
        assert_eq!(
            enhancements.report(),
            "full detail: frames=2 expanded_objects=1 expanded_sprites=4\n\
             flicker hold test: held_frames=1 drops=0 anchor_missing=0\n"
        );

        // Missing frame counter resets both stages and passes through unchanged.
        enhancements.present(
            &[moved_anchor],
            Some(SpriteGroupsView::new(&tracker, &ram5[..8], &rom)),
            false,
            &mut out,
        );
        assert_eq!(out, vec![moved_anchor]);

        // Resuming after reset must not resurrect pre-reset held sprites.
        let ram6 = ram_with_frame(6);
        enhancements.present(
            &[moved_anchor],
            Some(SpriteGroupsView::new(&tracker, &ram6, &rom)),
            false,
            &mut out,
        );
        assert_eq!(out, vec![moved_anchor]);
    }
}
