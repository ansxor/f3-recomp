// license:BSD-3-Clause
// copyright-holders:Bryan McPhail, ywy, 12Me21, f3rt authors
//! Independent TC0630FDP scanout for differential verification and offline replay.

mod clip;
mod render;
mod state;

use f3rt_video::game::SceneRow;

pub use f3rt_video::{GraphicsAssets, VideoConfig};

/// Visible scanout width of the FDP.
pub const SCREEN_WIDTH: usize = 320;
/// Visible scanout height of the default geometry.
pub const SCREEN_HEIGHT: usize = 232;

/// One inspected indexed scanout line (`VideoLine`).
pub struct VideoLine<'a> {
    pub palette: &'a [u16],
    pub flags: &'a [u8],
}

/// Standalone TC0630FDP software renderer for configured Taito F3 games.
pub struct Video {
    imp: Box<render::Impl>,
}

impl Video {
    pub fn new(config: VideoConfig) -> Self {
        Self {
            imp: Box::new(render::Impl::new(config)),
        }
    }

    /// Update the geometry configuration in place, preserving renderer state (`load_roms`).
    pub fn set_config(&mut self, config: VideoConfig) {
        self.imp.config = config;
    }

    /// `Video::load_roms` geometry constraints.
    pub fn valid_config(config: &VideoConfig) -> bool {
        config.sprite_lag <= 2
            && config.visible_height != 0
            && config.visible_y < 256
            && config.visible_height <= 256 - config.visible_y
    }

    /// True when the passed assets hold decoded sprite and playfield ROMs.
    pub fn roms_loaded(assets: &GraphicsAssets) -> bool {
        assets.sprite_tile_count() != 0 && assets.playfield_tile_count() != 0
    }

    pub fn reset(&mut self) {
        self.imp.reset();
    }

    pub fn flipscreen(&self) -> bool {
        self.imp.flipscreen
    }

    pub fn enable_scene_inspection(&mut self, enable: bool) {
        self.imp.scene_inspection_enabled = enable;
    }

    pub fn inspect_scene_row(&self, scanout_y: u32) -> &SceneRow {
        &self.imp.oracle_scene_rows[(scanout_y & 255) as usize]
    }
}

impl Default for Video {
    fn default() -> Self {
        Self::new(VideoConfig::default())
    }
}
