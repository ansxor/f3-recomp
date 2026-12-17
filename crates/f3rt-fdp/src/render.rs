// license:BSD-3-Clause
// copyright-holders:Bryan McPhail, ywy, 12Me21, f3rt authors

use f3rt_video::decode::{
    DecodedSpriteEntry, SpriteRamState, decode_charram_tile, decode_sprite_list,
};
use f3rt_video::game::{SceneClip, SceneRow};
use f3rt_video::{GraphicsAssets, VideoConfig};

use crate::Video as PublicVideo;
use crate::clip::{ClipRanges, clip_ranges};
use crate::{SCREEN_WIDTH, VideoLine};

const H_TOTAL: usize = 432;
const H_VIS: usize = 320;
const H_START: usize = 46;
const H_START_I32: i32 = 46;

const NUM_PLAYFIELDS: usize = 4;
const NUM_SPRITEGROUPS: usize = 4;
const NUM_CLIPPLANES: usize = 4;

const PALETTE_RAM_SIZE: usize = 0x8000;
const GRAPHICS_RAM_SIZE: usize = 0x40000;
pub(crate) const SPRITE_RAM_SIZE: usize = 0x10000;

const OFFS_SPRITERAM: usize = 0x00000;
const OFFS_PLAYFIELDS: usize = 0x10000;
const PLAYFIELD_LAYER_SIZE: usize = 0x2000;
const PLAYFIELD_STANDARD_LAYER_SIZE: usize = 0x1000;
const OFFS_TEXTRAM_MAP: usize = 0x1c000;
const OFFS_TEXTRAM_GLYPHS: usize = 0x1e000;
const TEXTRAM_TILES: usize = 0x1000;
const OFFS_LINERAM: usize = 0x20000;
const LINERAM_SECTIONS_OFFSET: usize = 0x4000;
const LINERAM_SECTION_STRIDE: usize = 0x1000;
const LINERAM_SUBSECTION_STRIDE: usize = 0x200;
const LINERAM_LATCH_STRIDE: usize = 0x200;
const LINERAM_BANK_OFFSET: usize = 0x800;
const OFFS_PIVOT: usize = 0x30000;

const OFFS_PF_RAM: usize = OFFS_PLAYFIELDS;
const OFFS_TEXTRAM: usize = OFFS_TEXTRAM_MAP;
const OFFS_CHARRAM: usize = OFFS_TEXTRAM_GLYPHS;
const OFFS_PIVOT_RAM: usize = OFFS_PIVOT;

fn read_be16(bytes: &[u8], offset: usize) -> u16 {
    u16::from_be_bytes([bytes[offset], bytes[offset + 1]])
}

fn read_be32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_be_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

fn mosaic(x: i32, sample: u8) -> i32 {
    if sample <= 1 {
        return x;
    }
    let mut x_count = x - 46 + 114;
    if x_count >= 432 {
        x_count -= 432;
    }
    x - (x_count % i32::from(sample))
}

#[derive(Clone, Copy, Default)]
struct ClipPlaneInf {
    l: i16,
    r: i16,
}

impl ClipPlaneInf {
    fn set_upper(&mut self, left: i8, right: i8) -> &mut Self {
        self.l = ((self.l as u16 & 0xff) | (((left as i16 as u16) << 8) & 0xff00)) as i16;
        self.r = ((self.r as u16 & 0xff) | (((right as i16 as u16) << 8) & 0xff00)) as i16;
        self
    }

    fn set_lower(&mut self, left: u8, right: u8) -> &mut Self {
        self.l = ((self.l as u16 & 0x100) | u16::from(left)) as i16;
        self.r = ((self.r as u16 & 0x100) | u16::from(right)) as i16;
        self
    }
}

#[derive(Clone, Copy)]
struct PriMode {
    src_prio: [u8; H_TOTAL],
    dst_prio: [u8; H_TOTAL],
    src_blendmode: [u8; H_TOTAL],
    dst_blendmode: [u8; H_TOTAL],
}

impl Default for PriMode {
    fn default() -> Self {
        Self {
            src_prio: [0; H_TOTAL],
            dst_prio: [0; H_TOTAL],
            src_blendmode: [0; H_TOTAL],
            dst_blendmode: [0; H_TOTAL],
        }
    }
}

#[derive(Clone, Copy)]
struct MixPix {
    src_pal: [u16; H_TOTAL],
    dst_pal: [u16; H_TOTAL],
    src_blend: [u8; H_TOTAL],
    dst_blend: [u8; H_TOTAL],
}

impl Default for MixPix {
    fn default() -> Self {
        Self {
            src_pal: [0; H_TOTAL],
            dst_pal: [0; H_TOTAL],
            src_blend: [0; H_TOTAL],
            dst_blend: [0; H_TOTAL],
        }
    }
}

trait Mixable: Copy {
    fn mix_value(&self) -> u16;
    fn set_mix_value(&mut self, value: u16);
    fn prio(&self) -> u8;
    fn set_prio_field(&mut self, value: u8);
    fn blend_mode(&self) -> u8;
    fn set_blend_mode(&mut self, value: u8);
    fn x_sample_enabled(&self) -> bool;
    fn palette_adjust(&self, pal: u16) -> u16;
    fn blend_select(&self, flags: Option<&[u8]>, x: i32) -> bool;
    fn x_index(&self, x: i32) -> i32;
    fn inactive_group(&self, _color: u16) -> bool {
        false
    }
    fn layer_enable(&self) -> bool {
        (self.mix_value() & 0x2000) != 0 && self.blend_mode() != 0b11
    }
    fn clip_inv(&self) -> u8 {
        ((self.mix_value() >> 4) & 0x0f) as u8
    }
    fn clip_enable(&self) -> u8 {
        ((self.mix_value() >> 8) & 0x0f) as u8
    }
    fn clip_inv_mode(&self) -> bool {
        (self.mix_value() & 0x1000) != 0
    }
    fn set_mix(&mut self, value: u16) {
        self.set_mix_value(value);
        self.set_prio_field((value & 0x0f) as u8);
        self.set_blend_mode(((value >> 14) & 3) as u8);
    }
    fn set_prio(&mut self, priority: u8) {
        let mix = (self.mix_value() & 0xfff0) | u16::from(priority & 0x0f);
        self.set_mix_value(mix);
        self.set_prio_field(priority & 0x0f);
    }
    fn set_blend(&mut self, blend: u8) {
        let mix = (self.mix_value() & 0x3fff) | (u16::from(blend & 3) << 14);
        self.set_mix_value(mix);
        self.set_blend_mode(blend & 3);
    }
}

#[derive(Clone, Copy, Default)]
struct SpriteInf {
    x_sample_enable: bool,
    mix_value: u16,
    prio: u8,
    blend_mode: u8,
    index: u8,
    blend_select_v: bool,
}

impl Mixable for SpriteInf {
    fn mix_value(&self) -> u16 {
        self.mix_value
    }
    fn set_mix_value(&mut self, value: u16) {
        self.mix_value = value;
    }
    fn prio(&self) -> u8 {
        self.prio
    }
    fn set_prio_field(&mut self, value: u8) {
        self.prio = value;
    }
    fn blend_mode(&self) -> u8 {
        self.blend_mode
    }
    fn set_blend_mode(&mut self, value: u8) {
        self.blend_mode = value;
    }
    fn x_sample_enabled(&self) -> bool {
        self.x_sample_enable
    }
    fn palette_adjust(&self, pal: u16) -> u16 {
        pal
    }
    fn blend_select(&self, _flags: Option<&[u8]>, _x: i32) -> bool {
        self.blend_select_v
    }
    fn x_index(&self, x: i32) -> i32 {
        x
    }
    fn inactive_group(&self, color: u16) -> bool {
        ((color >> 10) & 3) != u16::from(self.index)
    }
    fn layer_enable(&self) -> bool {
        (self.mix_value & 0x2000) != 0 && self.blend_mode != 0
    }
}

#[derive(Clone, Copy, Default)]
struct PivotInf {
    x_sample_enable: bool,
    mix_value: u16,
    prio: u8,
    blend_mode: u8,
    pivot_control: u8,
    blend_select_v: bool,
    pivot_enable: u16,
    reg_sx: i16,
    reg_sy: i16,
}

impl PivotInf {
    fn use_pix(&self) -> bool {
        (self.pivot_control & 0xa0) != 0
    }
}

impl Mixable for PivotInf {
    fn mix_value(&self) -> u16 {
        self.mix_value
    }
    fn set_mix_value(&mut self, value: u16) {
        self.mix_value = value;
    }
    fn prio(&self) -> u8 {
        self.prio
    }
    fn set_prio_field(&mut self, value: u8) {
        self.prio = value;
    }
    fn blend_mode(&self) -> u8 {
        self.blend_mode
    }
    fn set_blend_mode(&mut self, value: u8) {
        self.blend_mode = value;
    }
    fn x_sample_enabled(&self) -> bool {
        self.x_sample_enable
    }
    fn palette_adjust(&self, pal: u16) -> u16 {
        pal
    }
    fn blend_select(&self, _flags: Option<&[u8]>, _x: i32) -> bool {
        self.blend_select_v
    }
    fn x_index(&self, x: i32) -> i32 {
        (x + i32::from(self.reg_sx)) & 0x1ff
    }
}

impl PivotInf {
    fn y_index(&self, y: i32) -> i32 {
        let mask = if self.use_pix() { 0xff } else { 0x1ff };
        (i32::from(self.reg_sy) + y) & mask
    }
}

#[derive(Clone, Copy)]
struct PlayfieldInf {
    x_sample_enable: bool,
    mix_value: u16,
    prio: u8,
    blend_mode: u8,
    index: u8,
    colscroll: u16,
    alt_tilemap: bool,
    x_scale: i32,
    y_scale: i32,
    pal_add: u16,
    rowscroll: i32,
    reg_sx: i32,
    reg_sy: i32,
    reg_fx_y: i32,
    reg_fx_x: i32,
    width_mask: u16,
}

impl Default for PlayfieldInf {
    fn default() -> Self {
        Self {
            x_sample_enable: false,
            mix_value: 0,
            prio: 0,
            blend_mode: 0,
            index: 0,
            colscroll: 0,
            alt_tilemap: false,
            x_scale: 0x80,
            y_scale: 0,
            pal_add: 0,
            rowscroll: 0,
            reg_sx: 0,
            reg_sy: 0,
            reg_fx_y: 0,
            reg_fx_x: 0,
            width_mask: 0x3ff,
        }
    }
}

impl Mixable for PlayfieldInf {
    fn mix_value(&self) -> u16 {
        self.mix_value
    }
    fn set_mix_value(&mut self, value: u16) {
        self.mix_value = value;
    }
    fn prio(&self) -> u8 {
        self.prio
    }
    fn set_prio_field(&mut self, value: u8) {
        self.prio = value;
    }
    fn blend_mode(&self) -> u8 {
        self.blend_mode
    }
    fn set_blend_mode(&mut self, value: u8) {
        self.blend_mode = value;
    }
    fn x_sample_enabled(&self) -> bool {
        self.x_sample_enable
    }
    fn palette_adjust(&self, pal: u16) -> u16 {
        pal.wrapping_add(self.pal_add)
    }
    fn blend_select(&self, flags: Option<&[u8]>, x: i32) -> bool {
        flags.is_some_and(|line_flags| (line_flags[x as usize] & 1) != 0)
    }
    fn x_index(&self, x: i32) -> i32 {
        let v = self
            .reg_fx_x
            .wrapping_add((x - H_START_I32).wrapping_mul(self.x_scale));
        ((v >> 8).wrapping_add(H_START_I32)) & i32::from(self.width_mask)
    }
}

impl PlayfieldInf {
    fn y_index(&self, _y: i32) -> i32 {
        ((self.reg_fx_y >> 8).wrapping_add(i32::from(self.colscroll))) & 0x1ff
    }
}

#[derive(Clone, Copy)]
struct F3LineInf {
    y: i32,
    clip: [ClipPlaneInf; NUM_CLIPPLANES],
    blend: [u8; 4],
    x_sample: u8,
    palette_15bit: bool,
    blur: bool,
    bg_palette: u16,
    pivot: PivotInf,
    sp: [SpriteInf; NUM_SPRITEGROUPS],
    pf: [PlayfieldInf; NUM_PLAYFIELDS],
}

impl Default for F3LineInf {
    fn default() -> Self {
        Self {
            y: 0,
            clip: [ClipPlaneInf::default(); NUM_CLIPPLANES],
            blend: [0; 4],
            x_sample: 16,
            palette_15bit: true,
            blur: true,
            bg_palette: 0,
            pivot: PivotInf::default(),
            sp: [SpriteInf::default(); NUM_SPRITEGROUPS],
            pf: [PlayfieldInf::default(); NUM_PLAYFIELDS],
        }
    }
}

#[derive(Clone, Copy, Default)]
pub(crate) struct Tempsprite {
    pub(crate) code: i32,
    pub(crate) color: u8,
    pub(crate) flip_x: bool,
    pub(crate) flip_y: bool,
    pub(crate) x: i32,
    pub(crate) y: i32,
    pub(crate) scale_x: i32,
    pub(crate) scale_y: i32,
    pub(crate) pri: u8,
}

#[derive(Clone, Copy)]
pub(crate) struct LineBuffer {
    pub(crate) last_y: i32,
    pub(crate) pix: [u16; 1024],
    pub(crate) flags: [u8; 1024],
}

impl Default for LineBuffer {
    fn default() -> Self {
        Self {
            last_y: -1,
            pix: [0; 1024],
            flags: [0; 1024],
        }
    }
}

pub(crate) struct Impl {
    pub(crate) config: VideoConfig,
    decoded_chars: [u8; 256 * 64],
    decoded_pivot: Box<[u8]>,
    pub(crate) spritelist: [Tempsprite; 1024],
    pub(crate) sprite_count: usize,
    pub(crate) sprite_framebuffer: Box<[u16]>,
    pub(crate) sprite_pri_row_usage: [u8; 256],
    pub(crate) sprite_draw_pending: bool,
    pub(crate) buffered_spriteram: [u8; SPRITE_RAM_SIZE],
    pub(crate) has_buffered_spriteram: bool,
    pub(crate) flipscreen: bool,
    pub(crate) sprite_bank: bool,
    pub(crate) sprite_trails: bool,
    pub(crate) sprite_extra_planes: u8,
    pub(crate) sprite_pen_mask: u8,
    pub(crate) control_0: [u16; 8],
    pub(crate) control_1: [u16; 8],
    pub(crate) tilemap_row_usage: [[u8; 8]; 32],
    pub(crate) textram_row_usage: [u8; 64],
    pub(crate) pf_lines: [LineBuffer; 8],
    pub(crate) text_line: LineBuffer,
    pub(crate) pivot_line: LineBuffer,
    pub(crate) oracle_scene_rows: [SceneRow; 256],
    pub(crate) scene_inspection_enabled: bool,
}

impl Impl {
    pub(crate) fn new(config: VideoConfig) -> Self {
        Self {
            config,
            decoded_chars: [0; 256 * 64],
            decoded_pivot: vec![0; 2048 * 64].into_boxed_slice(),
            spritelist: [Tempsprite::default(); 1024],
            sprite_count: 0,
            sprite_framebuffer: vec![0; H_TOTAL * 256].into_boxed_slice(),
            sprite_pri_row_usage: [0; 256],
            sprite_draw_pending: false,
            buffered_spriteram: [0; SPRITE_RAM_SIZE],
            has_buffered_spriteram: false,
            flipscreen: false,
            sprite_bank: false,
            sprite_trails: false,
            sprite_extra_planes: 0,
            sprite_pen_mask: 0x0f,
            control_0: [0; 8],
            control_1: [0; 8],
            tilemap_row_usage: [[0; 8]; 32],
            textram_row_usage: [0; 64],
            pf_lines: [LineBuffer::default(); 8],
            text_line: LineBuffer::default(),
            pivot_line: LineBuffer::default(),
            oracle_scene_rows: [SceneRow::default(); 256],
            scene_inspection_enabled: false,
        }
    }

    pub(crate) fn reset(&mut self) {
        self.sprite_count = 0;
        self.sprite_framebuffer.fill(0);
        self.sprite_pri_row_usage.fill(0);
        self.sprite_draw_pending = false;
        self.buffered_spriteram.fill(0);
        self.has_buffered_spriteram = false;
        self.flipscreen = false;
        self.sprite_bank = false;
        self.sprite_trails = false;
        self.sprite_extra_planes = 0;
        self.sprite_pen_mask = 0x0f;
        self.oracle_scene_rows = [SceneRow::default(); 256];
        self.control_0 = [0; 8];
        self.control_1 = [0; 8];
        self.tilemap_row_usage = [[0; 8]; 32];
        self.textram_row_usage = [0; 64];
        for pf in &mut self.pf_lines {
            pf.last_y = -1;
        }
        self.text_line.last_y = -1;
        self.pivot_line.last_y = -1;
    }

    fn decode_charram(&mut self, charram: &[u8]) {
        for c in 0..256 {
            decode_charram_tile(
                &charram[c * 32..c * 32 + 32],
                &mut self.decoded_chars[c * 64..c * 64 + 64],
            );
        }
    }

    fn decode_pivot_ram(&mut self, pivot_ram: &[u8]) {
        for c in 0..2048 {
            decode_charram_tile(
                &pivot_ram[c * 32..c * 32 + 32],
                &mut self.decoded_pivot[c * 64..c * 64 + 64],
            );
        }
    }

    fn physical_map_count(&self) -> usize {
        if self.config.extend {
            if self.config.extended_alt_maps { 6 } else { 4 }
        } else {
            8
        }
    }

    fn update_row_usages(&mut self, pf_ram: &[u8], textram: &[u8]) {
        self.tilemap_row_usage = [[0; 8]; 32];
        self.textram_row_usage = [0; 64];

        // Four/six 64x32 maps or eight 32x32 maps, two words per tile.
        // Six extended maps fill PF RAM exactly, stopping before text RAM.
        let words = self.physical_map_count() * if self.config.extend { 0x1000 } else { 0x800 };
        let mut offset = 1;
        while offset < words {
            let tile = read_be16(pf_ram, offset * 2);
            if tile != 0 {
                let row = (offset >> if self.config.extend { 7 } else { 6 }) & 0x1f;
                let tmap = offset >> if self.config.extend { 12 } else { 11 };
                if tmap < 8 {
                    self.tilemap_row_usage[row][tmap] =
                        self.tilemap_row_usage[row][tmap].wrapping_add(1);
                }
            }
            offset += 2;
        }

        // Textram: 64x64 tiles (1 word per tile)
        for offset in 0..TEXTRAM_TILES {
            let vram_tile = read_be16(textram, offset * 2);
            if (vram_tile & 0xff) != 0 {
                let row = (offset >> 6) & 0x3f;
                self.textram_row_usage[row] = self.textram_row_usage[row].wrapping_add(1);
            }
        }
    }

    fn get_sprite_info(&mut self, spriteram_base: &[u8], assets: &GraphicsAssets) {
        let mut state = SpriteRamState {
            flipscreen: self.flipscreen,
            bank: self.sprite_bank,
            trails: self.sprite_trails,
            extra_planes: self.sprite_extra_planes,
            pen_mask: self.sprite_pen_mask,
        };
        let mut decoded = [DecodedSpriteEntry::default(); 1024];
        let visible = self.config.visible_y as i32
            ..(self.config.visible_y + self.config.visible_height) as i32;
        let count = decode_sprite_list(
            spriteram_base,
            visible,
            &mut decoded[..],
            &mut state,
            true,
            None,
        );
        if self.sprite_draw_pending && state.trails {
            self.draw_sprites(assets);
        }
        self.apply_sprite_info(count, &decoded, &state);
    }

    fn apply_sprite_info(
        &mut self,
        count: usize,
        decoded: &[DecodedSpriteEntry; 1024],
        state: &SpriteRamState,
    ) {
        self.sprite_count = count;
        for (dst, &d) in self
            .spritelist
            .iter_mut()
            .zip(&decoded[..self.sprite_count])
        {
            *dst = Tempsprite {
                code: d.tile as i32,
                color: d.color,
                flip_x: d.flip_x,
                flip_y: d.flip_y,
                x: d.x,
                y: d.y,
                scale_x: d.scale_x,
                scale_y: d.scale_y,
                pri: d.pri,
            };
        }
        self.flipscreen = state.flipscreen;
        self.sprite_bank = state.bank;
        self.sprite_trails = state.trails;
        self.sprite_extra_planes = state.extra_planes;
        self.sprite_pen_mask = state.pen_mask;
    }

    fn draw_gfx_sprite(&mut self, sprite: &Tempsprite, assets: &GraphicsAssets) {
        let code_base = assets.sprite_tile(sprite.code as u32);
        if code_base.len() < 256 {
            return;
        }
        let flipx: usize = if sprite.flip_x { 0x0f } else { 0 };
        let flipy: usize = if sprite.flip_y { 0x0f } else { 0 };

        let mut dy8 = sprite.y;
        if !self.flipscreen {
            dy8 = dy8.wrapping_add(255);
        }

        for y in 0..16usize {
            let dy = dy8 >> 8;
            dy8 = dy8.wrapping_add(sprite.scale_y);
            if dy < self.config.visible_y as i32
                || dy >= (self.config.visible_y + self.config.visible_height) as i32
            {
                continue;
            }

            let dest_start = dy as usize * H_TOTAL;
            let src_start = (y ^ flipy) * 16;
            let src = &code_base[src_start..src_start + 16];

            let mut dx8 = sprite.x.wrapping_add(128);
            for x in 0..16usize {
                let dx = dx8 >> 8;
                dx8 = dx8.wrapping_add(sprite.scale_x);
                if dx < H_START_I32 || dx >= (H_START_I32 + H_VIS as i32) {
                    continue;
                }
                if dx == (dx8 >> 8) {
                    continue;
                }

                let c = src[x ^ flipx] & self.sprite_pen_mask;
                let dxu = dx as usize;
                if c != 0 && self.sprite_framebuffer[dest_start + dxu] == 0 {
                    self.sprite_framebuffer[dest_start + dxu] =
                        0x1000 + ((u16::from(sprite.color) << 4) | u16::from(c));
                    self.sprite_pri_row_usage[dy as usize] |= 1 << sprite.pri;
                }
            }
        }
    }

    fn draw_sprites(&mut self, assets: &GraphicsAssets) {
        if !self.sprite_trails {
            self.sprite_pri_row_usage.fill(0);
            self.sprite_framebuffer.fill(0);
        }

        // Draw in reverse order so earlier sprites have priority over later sprites
        let mut i = self.sprite_count;
        while i > 0 {
            i -= 1;
            let sprite = self.spritelist[i];
            self.draw_gfx_sprite(&sprite, assets);
        }
        self.sprite_draw_pending = false;
    }

    pub(crate) fn flush_sprites(&mut self, assets: &GraphicsAssets) {
        if self.sprite_draw_pending {
            self.draw_sprites(assets);
        }
    }

    fn generate_playfield_line(
        &mut self,
        pf_num: usize,
        y: i32,
        pf_ram: &[u8],
        assets: &GraphicsAssets,
    ) {
        if self.pf_lines[pf_num].last_y == y {
            return;
        }
        self.pf_lines[pf_num].last_y = y;

        let columns = if self.config.extend { 64 } else { 32 };
        let layer_base = pf_num
            * if self.config.extend {
                PLAYFIELD_LAYER_SIZE
            } else {
                PLAYFIELD_STANDARD_LAYER_SIZE
            };
        let tile_row = ((y / 16) & 31) as usize;
        let in_y = (y % 16) as usize;

        for tile_col in 0..columns {
            let effective_col = if self.flipscreen {
                columns - 1 - tile_col
            } else {
                tile_col
            };
            let effective_row = if self.flipscreen {
                31 - tile_row
            } else {
                tile_row
            };
            let tile_idx = effective_row * columns + effective_col;

            let attr = read_be16(pf_ram, layer_base + tile_idx * 4);
            let code = read_be16(pf_ram, layer_base + tile_idx * 4 + 2);

            let palette_code = attr & 0x1ff;
            let blend_sel = ((attr >> 9) & 1) as u8;
            let extra_planes = ((attr >> 10) & 3) as u8;
            let mut flip_x = (attr & 0x4000) != 0;
            let mut flip_y = (attr & 0x8000) != 0;
            if self.flipscreen {
                flip_x = !flip_x;
                flip_y = !flip_y;
            }

            let pen_mask = ((extra_planes & !(palette_code as u8)) << 4) | 0x0f;
            let palette_base = palette_code * 16;

            let tile_gfx = assets.playfield_tile(u32::from(code));
            let src_y = if flip_y { 15 - in_y } else { in_y };

            for in_x in 0..16usize {
                let src_x = if flip_x { 15 - in_x } else { in_x };
                let raw_pen = tile_gfx[src_y * 16 + src_x];
                let pen = raw_pen & pen_mask;

                let idx = tile_col * 16 + in_x;
                self.pf_lines[pf_num].pix[idx] = palette_base + u16::from(pen);
                self.pf_lines[pf_num].flags[idx] = (if pen != 0 { 0x10 } else { 0x00 }) | blend_sel;
            }
        }
    }

    fn generate_text_line(&mut self, y: i32, textram: &[u8]) {
        if self.text_line.last_y == y {
            return;
        }
        self.text_line.last_y = y;

        let tile_row = (y / 8) & 63;
        let in_y = (y % 8) as usize;
        let effective_row = if self.flipscreen {
            63 - tile_row
        } else {
            tile_row
        };

        for tile_col in 0..64usize {
            let effective_col = if self.flipscreen {
                63 - tile_col
            } else {
                tile_col
            };
            let tile_idx = (effective_row as usize) * 64 + effective_col;

            let vram_tile = read_be16(textram, tile_idx * 2);
            let tile_code = (vram_tile & 0xff) as usize;
            let palette = (vram_tile >> 9) & 0x3f;
            let mut flip_x = (vram_tile & 0x0100) != 0;
            let mut flip_y = (vram_tile & 0x8000) != 0;
            if self.flipscreen {
                flip_x = !flip_x;
                flip_y = !flip_y;
            }

            let src_y = if flip_y { 7 - in_y } else { in_y };
            for in_x in 0..8usize {
                let src_x = if flip_x { 7 - in_x } else { in_x };
                let pen = self.decoded_chars[tile_code * 64 + src_y * 8 + src_x];

                let idx = tile_col * 8 + in_x;
                self.text_line.pix[idx] = (palette * 16) + u16::from(pen);
                self.text_line.flags[idx] = if pen != 0 { 0x10 } else { 0x00 };
            }
        }
    }

    fn generate_pixel_line(&mut self, y: i32, textram: &[u8]) {
        if self.pivot_line.last_y == y {
            return;
        }
        self.pivot_line.last_y = y;

        let tile_row = (y / 8) & 31;
        let in_y = (y % 8) as usize;

        let mut y_offs = tile_row * 8 + i32::from(self.control_1[5]);
        if self.flipscreen {
            y_offs += 0x100;
        }
        let mut text_row = tile_row;
        if (y_offs & 0x1ff) >= 256 {
            text_row += 32;
        }

        for tile_col in 0..64usize {
            let effective_col = if self.flipscreen {
                63 - tile_col
            } else {
                tile_col
            };
            let effective_row = if self.flipscreen {
                31 - tile_row
            } else {
                tile_row
            };
            let tile = (effective_col as i32) * 32 + effective_row;

            let text_col = if self.flipscreen {
                63 - tile_col
            } else {
                tile_col
            };
            let vram_tile = read_be16(textram, ((text_row as usize) * 64 + text_col) * 2);
            let palette = (vram_tile >> 9) & 0x3f;
            let mut flip_x = (vram_tile & 0x0100) != 0;
            let mut flip_y = (vram_tile & 0x8000) != 0;
            if self.flipscreen {
                flip_x = !flip_x;
                flip_y = !flip_y;
            }

            let src_y = if flip_y { 7 - in_y } else { in_y };
            let base = (tile as usize) * 64;
            for in_x in 0..8usize {
                let src_x = if flip_x { 7 - in_x } else { in_x };
                let pen = self.decoded_pivot[base + src_y * 8 + src_x];

                let idx = tile_col * 8 + in_x;
                self.pivot_line.pix[idx] = (palette * 16) + u16::from(pen);
                self.pivot_line.flags[idx] = if pen != 0 { 0x10 } else { 0x00 };
            }
        }
    }

    fn is_used_pivot(&self, layer: &PivotInf, y: i32) -> bool {
        let y_adj = if self.flipscreen {
            0x1ff - layer.y_index(y)
        } else {
            layer.y_index(y)
        };
        layer.use_pix() || self.textram_row_usage[(y_adj >> 3) as usize] > 0
    }

    fn is_used_sprite(&self, layer: &SpriteInf, y: usize) -> bool {
        (self.sprite_pri_row_usage[y] & (1 << layer.index)) != 0
    }

    fn is_used_playfield(&self, layer: &PlayfieldInf, y: i32) -> bool {
        let y_adj = if self.flipscreen {
            0x1ff - layer.y_index(y)
        } else {
            layer.y_index(y)
        };
        self.tilemap_row_usage[(y_adj >> 4) as usize]
            [usize::from(layer.index) + 2 * usize::from(layer.alt_tilemap)]
            > 0
    }

    fn scanline_draw(
        &mut self,
        assets: &GraphicsAssets,
        palette_ram: &[u8],
        graphics_ram: &[u8],
        output_argb: &mut [u32],
    ) {
        let lineram = &graphics_ram[OFFS_LINERAM..];
        let pf_ram = &graphics_ram[OFFS_PF_RAM..];
        let textram = &graphics_ram[OFFS_TEXTRAM..];

        self.decode_charram(&graphics_ram[OFFS_CHARRAM..]);
        self.decode_pivot_ram(&graphics_ram[OFFS_PIVOT_RAM..]);
        self.update_row_usages(pf_ram, textram);

        for pf in &mut self.pf_lines {
            pf.last_y = -1;
        }
        self.text_line.last_y = -1;
        self.pivot_line.last_y = -1;

        let mut line_data = F3LineInf::default();
        for i in 0..NUM_SPRITEGROUPS {
            line_data.sp[i].index = i as u8;
        }
        for pf in 0..NUM_PLAYFIELDS {
            let (reg_sx, reg_sy) = get_pf_scroll(&self.control_0, self.flipscreen, pf);
            line_data.pf[pf].reg_sx = reg_sx;
            line_data.pf[pf].reg_sy = reg_sy;
            line_data.pf[pf].reg_fx_y = reg_sy;
            line_data.pf[pf].width_mask = if self.config.extend { 0x3ff } else { 0x1ff };
            line_data.pf[pf].index = pf as u8;
        }

        if self.flipscreen {
            line_data.pivot.reg_sx = (i32::from(self.control_1[4] as i16) - 12) as i16;
            line_data.pivot.reg_sy = self.control_1[5] as i16;
        } else {
            line_data.pivot.reg_sx = (-i32::from(self.control_1[4] as i16) - 5) as i16;
            line_data.pivot.reg_sy = (-i32::from(self.control_1[5] as i16)) as i16;
        }

        for screen_y in 0..256usize {
            let y = if self.flipscreen {
                255 - screen_y as i32
            } else {
                screen_y as i32
            };
            read_line_ram(&mut line_data, y, lineram, &self.config);
            line_data.y = screen_y as i32;

            for pf_num in 0..NUM_PLAYFIELDS {
                let pf = &mut line_data.pf[pf_num];
                pf.reg_fx_x = pf.reg_sx.wrapping_add(pf.rowscroll);
                pf.reg_fx_x = pf
                    .reg_fx_x
                    .wrapping_add(10i32.wrapping_mul(pf.x_scale.wrapping_sub(1 << 8)));
            }
            let mut windows = [SceneClip::default(); NUM_CLIPPLANES];
            for (window, clip) in windows.iter_mut().zip(line_data.clip.iter()) {
                *window = SceneClip {
                    left: (i32::from(clip.l) - 1) as i16,
                    right: (i32::from(clip.r) - 2) as i16,
                };
            }
            if self.scene_inspection_enabled {
                let oracle_row = &mut self.oracle_scene_rows[screen_y];
                oracle_row.clips = windows;
                oracle_row.blend = line_data.blend;
                oracle_row.background = line_data.bg_palette;
                oracle_row.mosaic_period = line_data.x_sample;
                oracle_row.bitmap = line_data.pivot.use_pix();

                oracle_row.text.priority = line_data.pivot.prio;
                oracle_row.text.blend_mode = line_data.pivot.blend_mode;
                oracle_row.text.clip_enabled = line_data.pivot.clip_enable();
                oracle_row.text.clip_inverted = line_data.pivot.clip_inv();
                oracle_row.text.clip_inverse = line_data.pivot.clip_inv_mode();
                oracle_row.text.enabled = line_data.pivot.layer_enable();
                oracle_row.text.blend_select = line_data.pivot.blend_select_v;
                oracle_row.text.mosaic = line_data.pivot.x_sample_enable;
                oracle_row.text_x =
                    ((H_START_I32 + i32::from(line_data.pivot.reg_sx)) & 0x1ff) as i16;
                oracle_row.text_y = line_data.pivot.y_index(line_data.y) as i16;

                for i in 0..NUM_SPRITEGROUPS {
                    let sp = &line_data.sp[i];
                    let layer = &mut oracle_row.sprites[i];
                    layer.priority = sp.prio;
                    layer.blend_mode = sp.blend_mode;
                    layer.clip_enabled = sp.clip_enable();
                    layer.clip_inverted = sp.clip_inv();
                    layer.clip_inverse = sp.clip_inv_mode();
                    layer.enabled = sp.layer_enable();
                    layer.blend_select = sp.blend_select_v;
                    layer.mosaic = sp.x_sample_enable;
                }

                for i in 0..NUM_PLAYFIELDS {
                    let pf = &line_data.pf[i];
                    let playfield = &mut oracle_row.playfields[i];
                    playfield.layer.priority = pf.prio;
                    playfield.layer.blend_mode = pf.blend_mode;
                    playfield.layer.clip_enabled = pf.clip_enable();
                    playfield.layer.clip_inverted = pf.clip_inv();
                    playfield.layer.clip_inverse = pf.clip_inv_mode();
                    playfield.layer.enabled = pf.layer_enable();
                    playfield.layer.blend_select = false;
                    playfield.layer.mosaic = pf.x_sample_enable;

                    playfield.source_x = pf.reg_fx_x.wrapping_add(H_START_I32 << 8);
                    playfield.x_step = pf.x_scale;
                    playfield.y_step = pf.y_scale;
                    playfield.y_fraction = pf.reg_fx_y as u8;
                    playfield.palette_add = pf.pal_add;
                    playfield.source_y = pf.y_index(line_data.y);
                }
            }

            let mut line_buf = MixPix::default();
            let mut line_pri = PriMode::default();
            line_buf.dst_pal.fill(line_data.bg_palette);
            line_buf.dst_blend.fill(8);
            line_pri.src_blendmode.fill(0xff);
            line_pri.dst_blendmode.fill(0xff);

            let mut layers = [
                LayerRef::Pivot,
                LayerRef::Sprite(0),
                LayerRef::Pf(0),
                LayerRef::Sprite(3),
                LayerRef::Pf(3),
                LayerRef::Sprite(2),
                LayerRef::Pf(2),
                LayerRef::Sprite(1),
                LayerRef::Pf(1),
            ];

            for i in 1..layers.len() {
                let layer = layers[i];
                let priority = layer_prio(&line_data, layer);
                let mut j = i;
                while j > 0 && layer_prio(&line_data, layers[j - 1]) < priority {
                    layers[j] = layers[j - 1];
                    j -= 1;
                }
                layers[j] = layer;
            }

            if screen_y >= self.config.visible_y as usize
                && screen_y < (self.config.visible_y + self.config.visible_height) as usize
            {
                for layer in layers {
                    match layer {
                        LayerRef::Pivot => {
                            let pivot = line_data.pivot;
                            if pivot.layer_enable() && self.is_used_pivot(&pivot, screen_y as i32) {
                                let clip_ranges = calc_clip(&windows, &pivot);
                                let line_y = pivot.y_index(line_data.y);
                                if pivot.use_pix() {
                                    self.generate_pixel_line(line_y, textram);
                                    for clip in clip_ranges.as_slice() {
                                        mix_line_layer(
                                            &pivot,
                                            &mut line_buf,
                                            &mut line_pri,
                                            &line_data,
                                            *clip,
                                            &self.pivot_line.pix,
                                            Some(&self.pivot_line.flags),
                                        );
                                    }
                                } else {
                                    self.generate_text_line(line_y, textram);
                                    for clip in clip_ranges.as_slice() {
                                        mix_line_layer(
                                            &pivot,
                                            &mut line_buf,
                                            &mut line_pri,
                                            &line_data,
                                            *clip,
                                            &self.text_line.pix,
                                            Some(&self.text_line.flags),
                                        );
                                    }
                                }
                            }
                        }
                        LayerRef::Sprite(sp_index) => {
                            let sp = line_data.sp[sp_index];
                            if sp.layer_enable() && self.is_used_sprite(&sp, screen_y) {
                                let clip_ranges = calc_clip(&windows, &sp);
                                let row_start = line_data.y as usize * H_TOTAL;
                                let src = &self.sprite_framebuffer[row_start..row_start + H_TOTAL];
                                for clip in clip_ranges.as_slice() {
                                    mix_line_layer(
                                        &sp,
                                        &mut line_buf,
                                        &mut line_pri,
                                        &line_data,
                                        *clip,
                                        src,
                                        None,
                                    );
                                }
                            }
                        }
                        LayerRef::Pf(pf_index) => {
                            let pf = line_data.pf[pf_index];
                            if pf.layer_enable() && self.is_used_playfield(&pf, screen_y as i32) {
                                let clip_ranges = calc_clip(&windows, &pf);
                                let line_y = pf.y_index(line_data.y);
                                let map = usize::from(pf.index) + 2 * usize::from(pf.alt_tilemap);
                                self.generate_playfield_line(map, line_y, pf_ram, assets);
                                let cache = &self.pf_lines[map];
                                for clip in clip_ranges.as_slice() {
                                    mix_line_layer(
                                        &pf,
                                        &mut line_buf,
                                        &mut line_pri,
                                        &line_data,
                                        *clip,
                                        &cache.pix,
                                        Some(&cache.flags),
                                    );
                                }
                            }
                        }
                    }
                }

                let dst_start = (screen_y - self.config.visible_y as usize) * SCREEN_WIDTH;
                let dst = &mut output_argb[dst_start..dst_start + SCREEN_WIDTH];
                if line_data.palette_15bit {
                    render_line::<true>(dst, &line_buf, palette_ram, line_data.blur);
                } else {
                    render_line::<false>(dst, &line_buf, palette_ram, line_data.blur);
                }
            }

            if screen_y != 0 {
                for pf in &mut line_data.pf {
                    pf.reg_fx_y = pf.reg_fx_y.wrapping_add(pf.y_scale);
                }
            }
        }
    }
}

#[derive(Clone, Copy)]
enum LayerRef {
    Pivot,
    Sprite(usize),
    Pf(usize),
}

fn layer_prio(line: &F3LineInf, layer: LayerRef) -> u8 {
    match layer {
        LayerRef::Pivot => line.pivot.prio,
        LayerRef::Sprite(i) => line.sp[i].prio,
        LayerRef::Pf(i) => line.pf[i].prio,
    }
}

fn calc_clip(windows: &[SceneClip; NUM_CLIPPLANES], layer: &impl Mixable) -> ClipRanges {
    clip_ranges(
        windows,
        u32::from(layer.clip_enable()),
        u32::from(layer.clip_inv()),
        layer.clip_inv_mode(),
        H_START_I32 as i16,
        (H_START_I32 + H_VIS as i32) as i16,
    )
}

fn mix_line_layer<L: Mixable>(
    gfx: &L,
    z: &mut MixPix,
    pri: &mut PriMode,
    line: &F3LineInf,
    range: SceneClip,
    src: &[u16],
    flags: Option<&[u8]>,
) {
    for x in i32::from(range.left)..i32::from(range.right) {
        let xu = x as usize;
        if gfx.blend_mode() == pri.src_blendmode[xu] {
            continue;
        }

        let real_x = if gfx.x_sample_enabled() {
            mosaic(x, line.x_sample)
        } else {
            x
        };
        let gfx_x = gfx.x_index(real_x);
        let gx = gfx_x as usize;

        let color = src[gx];
        if gfx.inactive_group(color) {
            continue;
        }

        if let Some(flags) = flags
            && (flags[gx] & 0xf0) == 0
        {
            continue;
        }

        if gfx.prio() > pri.src_prio[xu] {
            if color != 0 {
                let pal = gfx.palette_adjust(color);
                let mut sel = usize::from(gfx.blend_select(flags, gfx_x));

                match gfx.blend_mode() {
                    0b01 => {
                        sel += 2;
                        if line.blend[sel] == 0 {
                            continue;
                        }
                        z.src_blend[xu] = line.blend[sel];
                    }
                    0b10 => {
                        if line.blend[sel] == 0 {
                            continue;
                        }
                        z.src_blend[xu] = line.blend[sel];
                    }
                    _ => {
                        if u16::from(line.blend[sel]) + u16::from(line.blend[2 + sel]) == 0 {
                            continue;
                        }
                        z.src_blend[xu] = line.blend[2 + sel];
                        z.dst_blend[xu] = line.blend[sel];
                        pri.dst_prio[xu] = gfx.prio();
                        z.dst_pal[xu] = pal;
                    }
                }

                z.src_pal[xu] = pal;
                pri.src_blendmode[xu] = gfx.blend_mode();
                pri.src_prio[xu] = gfx.prio();
            }
        } else if gfx.prio() >= pri.dst_prio[xu] && color != 0 {
            let pal = gfx.palette_adjust(color);
            if gfx.prio() != pri.dst_prio[xu] {
                z.dst_pal[xu] = pal;
            } else {
                z.dst_pal[xu] = 0; // Prio conflict
            }
            pri.dst_prio[xu] = gfx.prio();
            let sel = gfx.blend_select(flags, gfx_x);
            if pri.src_blendmode[xu] == 0b01 {
                z.dst_blend[xu] = line.blend[usize::from(sel)];
            } else {
                z.dst_blend[xu] = line.blend[2 + usize::from(sel)];
            }
        }
    }
}

fn render_line<const PALETTE_15: bool>(
    dst: &mut [u32],
    z: &MixPix,
    palette_ram: &[u8],
    blur: bool,
) {
    for x in H_START..H_START + H_VIS {
        let s_pal = usize::from(z.src_pal[x] & 0x1fff);
        let d_pal = usize::from(z.dst_pal[x] & 0x1fff);

        let mut s_col = read_be32(palette_ram, s_pal * 4);
        let mut d_col = read_be32(palette_ram, d_pal * 4);
        if PALETTE_15 {
            // FDA: RRRRGGGGBBBBRGBx; five-bit channels are shifted, not replicated.
            const fn color15(color: u32) -> u32 {
                ((color & 0xf000u32) << 8)
                    | ((color & 8u32) << 16)
                    | ((color & 0x0f00u32) << 4)
                    | ((color & 4u32) << 9)
                    | (color & 0x00f0u32)
                    | ((color & 2u32) << 2)
            }
            s_col = color15(s_col);
            d_col = color15(d_col);
        }

        let mut r1 = ((s_col >> 16) & 0xff) as u16;
        let mut g1 = ((s_col >> 8) & 0xff) as u16;
        let mut b1 = (s_col & 0xff) as u16;

        let mut r2 = ((d_col >> 16) & 0xff) as u16;
        let mut g2 = ((d_col >> 8) & 0xff) as u16;
        let mut b2 = (d_col & 0xff) as u16;

        r1 *= u16::from(z.src_blend[x]);
        g1 *= u16::from(z.src_blend[x]);
        b1 *= u16::from(z.src_blend[x]);

        r2 *= u16::from(z.dst_blend[x]);
        g2 *= u16::from(z.dst_blend[x]);
        b2 *= u16::from(z.dst_blend[x]);

        r1 += r2;
        g1 += g2;
        b1 += b2;

        r1 >>= 3;
        g1 >>= 3;
        b1 >>= 3;

        r1 = r1.min(255);
        g1 = g1.min(255);
        b1 = b1.min(255);

        dst[x - H_START] =
            0xff00_0000 | (u32::from(r1) << 16) | (u32::from(g1) << 8) | u32::from(b1);
    }
    if blur {
        let mut previous = 0u32;
        for color in dst.iter_mut().take(H_VIS) {
            let current = *color;
            let rb = (((current & 0x00ff_00ff) + (previous & 0x00ff_00ff)) >> 1) & 0x00ff_00ff;
            let g = (((current & 0x0000_ff00) + (previous & 0x0000_ff00)) >> 1) & 0x0000_ff00;
            *color = 0xff00_0000 | rb | g;
            previous = current;
        }
    }
}

fn latched_addr(lineram: &[u8], y: i32, section: usize, subsection: usize) -> usize {
    let latches = read_be16(lineram, section * LINERAM_LATCH_STRIDE + y as usize * 2);
    let base = LINERAM_SECTIONS_OFFSET
        + LINERAM_SECTION_STRIDE * section
        + LINERAM_SUBSECTION_STRIDE * subsection;
    if latches & (1 << (subsection + 4)) != 0 {
        base + LINERAM_BANK_OFFSET + y as usize * 2
    } else if latches & (1 << subsection) != 0 {
        base + y as usize * 2
    } else {
        0
    }
}

fn read_line_ram(line: &mut F3LineInf, y: i32, lineram: &[u8], config: &VideoConfig) {
    // 4000 (Column scroll & clip plane high bits for PF 2 and 3)
    for i in [2usize, 3] {
        let where_ = latched_addr(lineram, y, 0, i);
        if where_ != 0 {
            let colscroll = read_be16(lineram, where_);
            line.pf[i].colscroll = colscroll & 0x1ff;
            line.pf[i].alt_tilemap =
                (!config.extend || config.extended_alt_maps) && (colscroll & 0x200) != 0;
            line.clip[2 * (i - 2)]
                .set_upper(((colscroll >> 12) & 1) as i8, ((colscroll >> 13) & 1) as i8);
            line.clip[2 * (i - 2) + 1]
                .set_upper(((colscroll >> 14) & 1) as i8, ((colscroll >> 15) & 1) as i8);
        }
    }

    // 5000 (Clip planes low 8 bits)
    for i in 0..4usize {
        let where_ = latched_addr(lineram, y, 1, i);
        if where_ != 0 {
            let clip_lows = read_be16(lineram, where_);
            line.clip[i].set_lower((clip_lows & 0xff) as u8, ((clip_lows >> 8) & 0xff) as u8);
        }
    }

    // 6000 (Sprite blend modes, pivot control, alpha values, mosaic, bg palette)
    let where_ = latched_addr(lineram, y, 2, 0);
    if where_ != 0 {
        let line_6000 = read_be16(lineram, where_);
        line.pivot.blend_select_v = (line_6000 & 0x0200) != 0;
        line.pivot.pivot_control = ((line_6000 >> 8) & 0xff) as u8;
        for sp_group in 0..4usize {
            line.sp[sp_group].set_blend(((line_6000 >> (sp_group * 2)) & 3) as u8);
        }
    }
    let where_ = latched_addr(lineram, y, 2, 1);
    if where_ != 0 {
        let blend_vals = read_be16(lineram, where_);
        for idx in 0..4usize {
            let alpha = ((blend_vals >> (4 * idx)) & 0x0f) as u8;
            line.blend[idx] = 8.min(0x0f - alpha);
        }
    }
    let where_ = latched_addr(lineram, y, 2, 2);
    if where_ != 0 {
        let x_mosaic = read_be16(lineram, where_);
        line.x_sample = 16 - ((x_mosaic >> 4) & 0x0f) as u8;
        for pf_num in 0..4usize {
            line.pf[pf_num].x_sample_enable = (x_mosaic & (1 << pf_num)) != 0;
        }
        for sp in &mut line.sp {
            sp.x_sample_enable = (x_mosaic & 0x100) != 0;
        }
        line.pivot.x_sample_enable = (x_mosaic & 0x200) != 0;
        line.palette_15bit = (x_mosaic & 0x4000) == 0;
        line.blur = (x_mosaic & 0x2000) == 0;
    }
    let where_ = latched_addr(lineram, y, 2, 3);
    if where_ != 0 {
        line.bg_palette = read_be16(lineram, where_);
    }

    // 7000 (Pivot & sprite mixing / priority)
    let where_ = latched_addr(lineram, y, 3, 0);
    if where_ != 0 {
        line.pivot.pivot_enable = read_be16(lineram, where_);
    }
    let where_ = latched_addr(lineram, y, 3, 1);
    if where_ != 0 {
        line.pivot.set_mix(read_be16(lineram, where_));
    }
    let where_ = latched_addr(lineram, y, 3, 2);
    if where_ != 0 {
        let sprite_mix = read_be16(lineram, where_);
        for group in 0..4usize {
            let mix = (line.sp[group].mix_value & 0xc00f) | ((sprite_mix & 0x3ff) << 4);
            line.sp[group].set_mix(mix);
            line.sp[group].blend_select_v = ((sprite_mix >> (12 + group)) & 1) != 0;
        }
    }
    let where_ = latched_addr(lineram, y, 3, 3);
    if where_ != 0 {
        let sprite_prio = read_be16(lineram, where_);
        for group in 0..4usize {
            line.sp[group].set_prio(((sprite_prio >> (group * 4)) & 0x0f) as u8);
        }
    }

    // 8000 (Playfield zoom)
    for i in 0..4usize {
        let where_ = latched_addr(lineram, y, 4, i);
        if where_ != 0 {
            let pf_scale = read_be16(lineram, where_);
            let fix_y = [0usize, 3, 2, 1];
            line.pf[i].x_scale = 256 - i32::from((pf_scale >> 8) & 0xff);
            line.pf[fix_y[i]].y_scale = i32::from(pf_scale & 0xff) << 1;
        }
    }

    // 9000 (Playfield palette add)
    for i in 0..4usize {
        let where_ = latched_addr(lineram, y, 5, i);
        if where_ != 0 {
            let pf_pal_add = read_be16(lineram, where_);
            line.pf[i].pal_add = pf_pal_add.wrapping_mul(16);
        }
    }

    // A000 (Playfield rowscroll)
    for i in 0..4usize {
        let where_ = latched_addr(lineram, y, 6, i);
        if where_ != 0 {
            let rowscroll = i32::from(read_be16(lineram, where_)) << (8 - 6);
            let rowscroll = (rowscroll & 0xffff_ff00u32 as i32).wrapping_sub(rowscroll & 0xff);
            line.pf[i].rowscroll = rowscroll;
        }
    }

    // B000 (Playfield mixing info)
    for i in 0..4usize {
        let where_ = latched_addr(lineram, y, 7, i);
        if where_ != 0 {
            line.pf[i].set_mix(read_be16(lineram, where_));
        }
    }
}

fn get_pf_scroll(control_0: &[u16; 8], flipscreen: bool, pf_num: usize) -> (i32, i32) {
    let mut sx_raw = control_0[pf_num] as i16;
    let mut sy_raw = control_0[pf_num + 4] as i16;

    sy_raw = (i32::from(sy_raw) + (1 << 7)) as i16; // 9.7 fixed point

    if flipscreen {
        sx_raw = (i32::from(sx_raw) + (320 << 6)) as i16;
        sx_raw = (i32::from(sx_raw) + ((512 + 192) << 6)) as i16;
        sy_raw = (-i32::from(sy_raw)) as i16;
    }

    sx_raw = (i32::from(sx_raw) + ((40 - 4 * pf_num as i32) << 6)) as i16;

    let mut sx = (i32::from(sx_raw)) << (8 - 6);
    let mut sy = (i32::from(sy_raw)) << (8 - 7);
    sx ^= 0b1111_1100;
    sx = sx.wrapping_sub(H_START_I32 << 8);
    if flipscreen {
        sy = -sy;
    }

    (sx, sy)
}

impl PublicVideo {
    pub fn render_frame(
        &mut self,
        assets: &GraphicsAssets,
        palette_ram: &[u8],
        graphics_ram: &[u8],
        control_regs: &[u8],
        output_argb: &mut [u32],
    ) {
        let visible_height = self.imp.config.visible_height as usize;
        let required = SCREEN_WIDTH * visible_height;
        if palette_ram.len() < PALETTE_RAM_SIZE
            || graphics_ram.len() < GRAPHICS_RAM_SIZE
            || control_regs.len() < 0x20
            || output_argb.len() < required
        {
            return;
        }

        // Load control registers:
        // control_regs[0..15] = control_0[0..7] (pf0..pf3 X, pf0..pf3 Y)
        // control_regs[16..31] = control_1[0..7] (pivot regs etc.)
        for i in 0..8 {
            self.imp.control_0[i] = read_be16(control_regs, i * 2);
            self.imp.control_1[i] = read_be16(control_regs, 16 + i * 2);
        }

        self.imp.flush_sprites(assets);

        // Lag 2: compose old framebuffer, draw old parsed list, parse new list.
        // Lag 1: compose old framebuffer, parse and draw current list.
        // Lag 0: parse and draw before composing.
        if self.imp.config.sprite_lag == 0 {
            self.imp
                .get_sprite_info(&graphics_ram[OFFS_SPRITERAM..], assets);
            self.imp.draw_sprites(assets);
        }
        self.imp
            .scanline_draw(assets, palette_ram, graphics_ram, output_argb);
        if self.imp.config.sprite_lag == 2 {
            self.imp.draw_sprites(assets);
            self.imp
                .get_sprite_info(&graphics_ram[OFFS_SPRITERAM..], assets);
        } else if self.imp.config.sprite_lag == 1 {
            self.imp
                .get_sprite_info(&graphics_ram[OFFS_SPRITERAM..], assets);
            self.imp.draw_sprites(assets);
        }
        self.imp
            .buffered_spriteram
            .copy_from_slice(&graphics_ram[OFFS_SPRITERAM..OFFS_SPRITERAM + SPRITE_RAM_SIZE]);
        self.imp.has_buffered_spriteram = true;
    }

    pub fn vblank(&mut self, assets: &GraphicsAssets, graphics_ram: &[u8]) {
        if graphics_ram.len() >= GRAPHICS_RAM_SIZE {
            if self.imp.config.sprite_lag == 2 {
                self.imp.draw_sprites(assets);
            }
            self.imp
                .get_sprite_info(&graphics_ram[OFFS_SPRITERAM..], assets);
            self.imp.sprite_draw_pending = self.imp.config.sprite_lag != 2;
            self.imp
                .buffered_spriteram
                .copy_from_slice(&graphics_ram[OFFS_SPRITERAM..OFFS_SPRITERAM + SPRITE_RAM_SIZE]);
            self.imp.has_buffered_spriteram = true;
        }
    }

    pub fn set_active_spriteram(&mut self, assets: &GraphicsAssets, spriteram: &[u8]) {
        if spriteram.len() >= SPRITE_RAM_SIZE {
            self.imp.buffered_spriteram[..SPRITE_RAM_SIZE]
                .copy_from_slice(&spriteram[..SPRITE_RAM_SIZE]);
            self.imp.has_buffered_spriteram = true;

            let mut state = SpriteRamState {
                flipscreen: self.imp.flipscreen,
                bank: self.imp.sprite_bank,
                trails: self.imp.sprite_trails,
                extra_planes: self.imp.sprite_extra_planes,
                pen_mask: self.imp.sprite_pen_mask,
            };
            let mut decoded = [DecodedSpriteEntry::default(); 1024];
            let visible = self.imp.config.visible_y as i32
                ..(self.imp.config.visible_y + self.imp.config.visible_height) as i32;
            let count = decode_sprite_list(
                &self.imp.buffered_spriteram[..],
                visible,
                &mut decoded[..],
                &mut state,
                true,
                None,
            );
            if self.imp.sprite_draw_pending && state.trails {
                self.imp.draw_sprites(assets);
            }
            self.imp.apply_sprite_info(count, &decoded, &state);
            self.imp.draw_sprites(assets);
        }
    }

    pub fn inspect_playfield_line(
        &mut self,
        assets: &GraphicsAssets,
        layer: u32,
        y: i32,
        graphics_ram: &[u8],
    ) -> VideoLine<'_> {
        if layer as usize >= self.imp.physical_map_count()
            || graphics_ram.len() < GRAPHICS_RAM_SIZE
            || !(0..512).contains(&y)
            || !Self::roms_loaded(assets)
        {
            return VideoLine {
                palette: &[],
                flags: &[],
            };
        }
        let layer = layer as usize;
        self.imp.pf_lines[layer].last_y = -1;
        self.imp
            .generate_playfield_line(layer, y, &graphics_ram[OFFS_PF_RAM..], assets);
        let width = if self.imp.config.extend { 1024 } else { 512 };
        let line = &self.imp.pf_lines[layer];
        VideoLine {
            palette: &line.pix[..width],
            flags: &line.flags[..width],
        }
    }

    pub fn prepare_text_inspection(&mut self, graphics_ram: &[u8]) {
        if graphics_ram.len() < GRAPHICS_RAM_SIZE {
            return;
        }
        self.imp.decode_charram(&graphics_ram[OFFS_CHARRAM..]);
        self.imp.text_line.last_y = -1;
    }

    pub fn inspect_text_line(&mut self, y: i32, graphics_ram: &[u8]) -> VideoLine<'_> {
        if graphics_ram.len() < GRAPHICS_RAM_SIZE || !(0..512).contains(&y) {
            return VideoLine {
                palette: &[],
                flags: &[],
            };
        }
        self.imp
            .generate_text_line(y, &graphics_ram[OFFS_TEXTRAM..]);
        VideoLine {
            palette: &self.imp.text_line.pix,
            flags: &self.imp.text_line.flags,
        }
    }

    pub fn sprite_plane(&mut self, assets: &GraphicsAssets) -> &[u16] {
        self.imp.flush_sprites(assets);
        &self.imp.sprite_framebuffer
    }
}
