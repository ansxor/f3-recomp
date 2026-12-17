// license:BSD-3-Clause
// copyright-holders:Bryan McPhail, ywy, 12Me21, f3rt authors
//! Canonical video save-state layout (`CanonicalVideo` + sprite plane).

use f3rt_video::{GraphicsAssets, StateReader, StateWriter};

use crate::Video;
use crate::render::{SPRITE_RAM_SIZE, Tempsprite};

const CANONICAL_VIDEO_SIZE: usize = 24938;
const SPRITE_FRAMEBUFFER_BYTES: usize = 432 * 256 * 2;
const SPRITE_PRI_ROW_USAGE_SIZE: usize = 256;
const STATE_SIZE: usize =
    CANONICAL_VIDEO_SIZE + SPRITE_RAM_SIZE + SPRITE_FRAMEBUFFER_BYTES + SPRITE_PRI_ROW_USAGE_SIZE;

const _: () = assert!(STATE_SIZE == 311914);

#[derive(Clone, Copy, Default)]
struct CanonicalTempsprite {
    code: i32,
    color: u8,
    flip_x: u8,
    flip_y: u8,
    pri: u8,
    x: i32,
    y: i32,
    scale_x: i32,
    scale_y: i32,
}

fn validate(
    sprite_count: u32,
    has: u8,
    flip: u8,
    bank: u8,
    trails: u8,
    extra: u8,
    pen: u8,
) -> Result<(), String> {
    if sprite_count <= 1024
        && has <= 1
        && flip <= 1
        && bank <= 1
        && trails <= 1
        && extra <= 3
        && pen <= 0x3f
    {
        Ok(())
    } else {
        Err("Snapshot field outside canonical representation: CanonicalVideo".to_string())
    }
}

impl Video {
    pub fn state_size(&self) -> usize {
        STATE_SIZE
    }

    pub fn save_state(&mut self, assets: &GraphicsAssets, dst: &mut [u8]) -> Result<(), String> {
        if dst.len() != STATE_SIZE {
            return Err("Video::save_state size mismatch".to_string());
        }
        self.imp.flush_sprites(assets);
        let mut writer = StateWriter::new(dst);
        let imp = &*self.imp;

        writer.write_u8(imp.has_buffered_spriteram as u8)?;
        writer.write_u8(imp.flipscreen as u8)?;
        writer.write_u8(imp.sprite_bank as u8)?;
        writer.write_u8(imp.sprite_trails as u8)?;
        writer.write_u8(imp.sprite_extra_planes)?;
        writer.write_u8(imp.sprite_pen_mask)?;
        writer.write_u32(imp.sprite_count as u32)?;
        for value in imp.control_0 {
            writer.write_u16(value)?;
        }
        for value in imp.control_1 {
            writer.write_u16(value)?;
        }
        for row in &imp.tilemap_row_usage {
            writer.write_bytes(row)?;
        }
        writer.write_bytes(&imp.textram_row_usage)?;
        for src in &imp.spritelist {
            writer.write_i32(src.code)?;
            writer.write_u8(src.color)?;
            writer.write_u8(src.flip_x as u8)?;
            writer.write_u8(src.flip_y as u8)?;
            writer.write_u8(src.pri)?;
            writer.write_i32(src.x)?;
            writer.write_i32(src.y)?;
            writer.write_i32(src.scale_x)?;
            writer.write_i32(src.scale_y)?;
        }
        writer.write_bytes(&imp.buffered_spriteram)?;
        for &value in &imp.sprite_framebuffer {
            writer.write_u16(value)?;
        }
        writer.write_bytes(&imp.sprite_pri_row_usage)?;

        if writer.remaining() != 0 {
            return Err("Video::save_state remaining unwritten bytes".to_string());
        }
        Ok(())
    }

    pub fn load_state(&mut self, src: &[u8]) -> Result<(), String> {
        if src.len() != STATE_SIZE {
            return Err("Video::load_state size mismatch".to_string());
        }
        let mut reader = StateReader::new(src);

        let has_buffered = reader.read_u8()?;
        let flipscreen = reader.read_u8()?;
        let sprite_bank = reader.read_u8()?;
        let sprite_trails = reader.read_u8()?;
        let sprite_extra_planes = reader.read_u8()?;
        let sprite_pen_mask = reader.read_u8()?;
        let sprite_count = reader.read_u32()?;
        let mut control_0 = [0u16; 8];
        let mut control_1 = [0u16; 8];
        for value in &mut control_0 {
            *value = reader.read_u16()?;
        }
        for value in &mut control_1 {
            *value = reader.read_u16()?;
        }
        let mut tilemap_row_usage = [[0u8; 8]; 32];
        for row in &mut tilemap_row_usage {
            reader.read_bytes(row)?;
        }
        let mut textram_row_usage = [0u8; 64];
        reader.read_bytes(&mut textram_row_usage)?;
        let mut spritelist = [CanonicalTempsprite::default(); 1024];
        for dst in &mut spritelist {
            dst.code = reader.read_i32()?;
            dst.color = reader.read_u8()?;
            dst.flip_x = reader.read_u8()?;
            dst.flip_y = reader.read_u8()?;
            dst.pri = reader.read_u8()?;
            dst.x = reader.read_i32()?;
            dst.y = reader.read_i32()?;
            dst.scale_x = reader.read_i32()?;
            dst.scale_y = reader.read_i32()?;
        }
        validate(
            sprite_count,
            has_buffered,
            flipscreen,
            sprite_bank,
            sprite_trails,
            sprite_extra_planes,
            sprite_pen_mask,
        )?;

        let imp = &mut *self.imp;
        imp.has_buffered_spriteram = has_buffered != 0;
        imp.flipscreen = flipscreen != 0;
        imp.sprite_bank = sprite_bank != 0;
        imp.sprite_trails = sprite_trails != 0;
        imp.sprite_extra_planes = sprite_extra_planes;
        imp.sprite_pen_mask = sprite_pen_mask;
        imp.sprite_count = (sprite_count as usize).min(1024);
        imp.control_0 = control_0;
        imp.control_1 = control_1;
        imp.tilemap_row_usage = tilemap_row_usage;
        imp.textram_row_usage = textram_row_usage;
        for pf in &mut imp.pf_lines {
            pf.last_y = -1;
        }
        imp.text_line.last_y = -1;
        imp.pivot_line.last_y = -1;
        imp.oracle_scene_rows = [Default::default(); 256];
        for (dst, src) in imp.spritelist.iter_mut().zip(spritelist.iter()) {
            *dst = Tempsprite {
                code: src.code,
                color: src.color,
                flip_x: src.flip_x != 0,
                flip_y: src.flip_y != 0,
                pri: src.pri,
                x: src.x,
                y: src.y,
                scale_x: src.scale_x,
                scale_y: src.scale_y,
            };
        }
        reader.read_bytes(&mut imp.buffered_spriteram)?;
        for value in &mut imp.sprite_framebuffer {
            *value = reader.read_u16()?;
        }
        reader.read_bytes(&mut imp.sprite_pri_row_usage)?;
        imp.sprite_draw_pending = false;

        if reader.remaining() != 0 {
            return Err("Video::load_state remaining unread bytes".to_string());
        }
        Ok(())
    }
}
