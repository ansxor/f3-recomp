use std::fmt::Write as _;

use f3rt_fdp::Video as FdpVideo;
use f3rt_machine::Machine;
use f3rt_video::config::{Geometry, NATIVE_WIDTH, PixelFormat, SpriteList, VideoConfig};
use f3rt_video::game::indexed_compositor::{
    IndexedLayout, IndexedOutput, IndexedScratch, IndexedTiles, RowExecution, TileRowTable,
};
use f3rt_video::game::{
    ALL_LAYERS, GameVideo, LAYER_COUNT, LayerId, LayerInfo, LayerKind, SceneLayer, ScenePixel,
    SceneSnapshot, kind, layer_bit, playfield, sprite_layer, sub_index,
};
use f3rt_video::{GameVideoOptions, GraphicsAssets};

use crate::app::FrontendOracle;

const SPRITE_PLANE_WIDTH: usize = 432;
const SPRITE_PLANE_HEIGHT: usize = 256;
const LAYER_IDS: [LayerId; LAYER_COUNT] = [
    LayerId::Pf0,
    LayerId::Pf1,
    LayerId::Pf2,
    LayerId::Pf3,
    LayerId::Sp0,
    LayerId::Sp1,
    LayerId::Sp2,
    LayerId::Sp3,
    LayerId::Text,
];

fn layer_info(config: &VideoConfig) -> [LayerInfo; LAYER_COUNT] {
    let mut layers = f3rt_video::game::layer_info(config);
    // Only the visible part of the next sprite plane participates in comparison.
    for layer in &mut layers[LayerId::Sp0 as usize..=LayerId::Sp3 as usize] {
        layer.height = config.visible_height as u16;
    }
    layers
}

fn differs(game: ScenePixel, oracle: ScenePixel) -> bool {
    let visible = (game.flags & 0x10) != 0;
    visible != ((oracle.flags & 0x10) != 0)
        || (visible && (game.palette != oracle.palette || game.flags != oracle.flags))
}

fn format_layer(layer: &SceneLayer) -> String {
    format!(
        "{{en={} pri={} bm={} clip_en={} clip_inv={} clip_mode={} b_sel={} mos={}}}",
        u8::from(layer.enabled),
        layer.priority,
        layer.blend_mode,
        layer.clip_enabled,
        layer.clip_inverted,
        u8::from(layer.clip_inverse),
        u8::from(layer.blend_select),
        u8::from(layer.mosaic),
    )
}

fn layers_differ(game: &SceneLayer, oracle: &SceneLayer) -> bool {
    game.enabled != oracle.enabled
        || game.priority != oracle.priority
        || game.blend_mode != oracle.blend_mode
        || game.clip_enabled != oracle.clip_enabled
        || game.clip_inverted != oracle.clip_inverted
        || game.clip_inverse != oracle.clip_inverse
        || game.blend_select != oracle.blend_select
        || game.mosaic != oracle.mosaic
}

pub struct OracleVerifier {
    tile_rows: TileRowTable,
    scratch: IndexedScratch,
    oracle: FdpVideo,
    config: VideoConfig,
    geometry: Geometry,
    layers: [LayerInfo; LAYER_COUNT],
    oracle_pixels: Vec<u32>,
    composite: Vec<u32>,
    sprite_plane: Vec<u16>,
    frames: [u64; LAYER_COUNT],
    mismatches: [u64; LAYER_COUNT],
    alt_frames: [u64; 2],
    alt_mismatches: [u64; 2],
    composite_frames: u64,
    composite_mismatches: u64,
}

impl OracleVerifier {
    pub fn new(assets: &GraphicsAssets, config: &VideoConfig) -> Self {
        let config = *config;
        let geometry = Geometry::from_video(&config);
        let mut oracle = FdpVideo::new(config);
        oracle.enable_scene_inspection(true);
        Self {
            tile_rows: TileRowTable::new(assets.playfield_tiles()),
            scratch: IndexedScratch::new(),
            oracle,
            config,
            geometry,
            layers: layer_info(&config),
            oracle_pixels: vec![0; geometry.native_pixels() as usize],
            composite: Vec::new(),
            sprite_plane: Vec::new(),
            frames: [0; LAYER_COUNT],
            mismatches: [0; LAYER_COUNT],
            alt_frames: [0; 2],
            alt_mismatches: [0; 2],
            composite_frames: 0,
            composite_mismatches: 0,
        }
    }

    pub fn reset(&mut self) {
        self.oracle.reset();
        self.frames.fill(0);
        self.mismatches.fill(0);
        self.alt_frames.fill(0);
        self.alt_mismatches.fill(0);
        self.composite_frames = 0;
        self.composite_mismatches = 0;
    }

    /// Render the machine's current palette, video RAM and control registers with the oracle.
    pub fn step(&mut self, machine: &Machine) {
        self.oracle.render_frame(
            &machine.graphics_assets,
            &machine.palette[..],
            &machine.graphics[..],
            &machine.control[..],
            &mut self.oracle_pixels,
        );
    }

    /// The oracle's last composed frame (320 x visible_height ARGB).
    pub fn oracle_pixels(&self) -> &[u32] {
        &self.oracle_pixels
    }

    /// Compare scene rows, then each layer selected by `layer_mask` (bits 0..8, `LayerId` order)
    /// after the oracle's last `step()`. The full mask also compares the composite.
    pub fn compare_layers(
        &mut self,
        machine: &Machine,
        frame: u64,
        layer_mask: u32,
    ) -> Result<(), String> {
        let video = machine
            .game_video
            .as_ref()
            .ok_or_else(|| "Game video is not installed".to_owned())?;
        self.compare_indexed(machine, video, frame, layer_mask)?;
        if layer_mask == ALL_LAYERS {
            let capture = machine
                .snapshot_target
                .as_ref()
                .map(|slot| slot.get())
                .unwrap_or_else(|| video.scene_snapshot());
            self.compare_composite(capture, &machine.graphics_assets, frame)?;
        }
        Ok(())
    }

    fn compare_indexed(
        &mut self,
        machine: &Machine,
        video: &GameVideo,
        frame: u64,
        layer_mask: u32,
    ) -> Result<(), String> {
        if layer_mask == 0 || (layer_mask & !ALL_LAYERS) != 0 {
            return Err("Video layer mask must select PF0..3, SP0..3, text (bits 0..8)".to_owned());
        }
        if (LayerId::Sp0 as usize..=LayerId::Sp3 as usize).any(|i| layer_mask & (1 << i) != 0) {
            self.sprite_plane
                .resize(SPRITE_PLANE_WIDTH * SPRITE_PLANE_HEIGHT, 0);
            let sprites = video.sprites();
            let seed = sprites.trail_seed();
            let count = seed.len().min(self.sprite_plane.len());
            self.sprite_plane[..count].copy_from_slice(&seed[..count]);
            self.sprite_plane[count..].fill(0);
            sprites.raster(
                machine.graphics_assets.sprite_tiles(),
                &mut self.sprite_plane,
                GameVideoOptions::default(),
            );
        }
        if layer_mask & layer_bit(LayerId::Text) != 0 {
            self.oracle.prepare_text_inspection(&machine.graphics[..]);
        }
        if layer_mask == ALL_LAYERS {
            self.compare_rows(video, frame)?;
        }
        for id in LAYER_IDS {
            if layer_mask & layer_bit(id) != 0 {
                self.compare_layer(id, machine, video, frame)?;
            }
        }
        if !self.config.extend || self.config.extended_alt_maps {
            for alt in 0..2u32 {
                if layer_mask & layer_bit(playfield(2 + alt)) != 0 {
                    self.compare_alt_map(alt, machine, video, frame)?;
                }
            }
        }
        Ok(())
    }

    /// Compose `snapshot` canonically on the CPU and compare it with the oracle's last frame.
    pub fn compare_composite(
        &mut self,
        snapshot: &SceneSnapshot,
        assets: &GraphicsAssets,
        frame: u64,
    ) -> Result<(), String> {
        self.composite
            .resize(self.geometry.native_pixels() as usize, 0);
        snapshot.compose(
            IndexedOutput {
                pixels: &mut self.composite,
                layout: IndexedLayout {
                    stride: NATIVE_WIDTH as usize,
                    format: PixelFormat::Argb8888,
                },
            },
            0,
            IndexedTiles {
                playfield_rows: &self.tile_rows,
                playfield_pixels: assets.playfield_tiles(),
                sprite_pixels: assets.sprite_tiles(),
            },
            &mut self.scratch,
            SpriteList::Canonical,
            RowExecution::default(),
        )?;
        let mut count = 0u64;
        let mut first = 0usize;
        for index in 0..self.composite.len() {
            if self.composite[index] == self.oracle_pixels[index] {
                continue;
            }
            if count == 0 {
                first = index;
            }
            count += 1;
        }
        self.composite_frames += 1;
        self.composite_mismatches += count;
        if count == 0 {
            return Ok(());
        }
        let width = NATIVE_WIDTH as usize;
        Err(format!(
            "Game composite frame {frame}: {count} RGB pixel mismatches; first ({},{}) game=0x{:x} oracle=0x{:x}",
            first % width,
            first / width,
            self.composite[first],
            self.oracle_pixels[first]
        ))
    }

    fn compare_rows(&self, video: &GameVideo, frame: u64) -> Result<(), String> {
        for screen_y in self.geometry.first_line()..self.geometry.end_line() {
            let g = video.lines().row(screen_y as usize);
            let o = self.oracle.inspect_scene_row(screen_y);
            if g.background != o.background {
                return Err(format!(
                    "Frame {frame} row {screen_y} background mismatch: game 0x{:x} vs oracle 0x{:x}",
                    g.background, o.background
                ));
            }
            if g.mosaic_period != o.mosaic_period {
                return Err(format!(
                    "Frame {frame} row {screen_y} mosaic_period mismatch: game {} vs oracle {}",
                    g.mosaic_period, o.mosaic_period
                ));
            }
            if g.bitmap != o.bitmap {
                return Err(format!(
                    "Frame {frame} row {screen_y} bitmap mismatch: game {} vs oracle {}",
                    u8::from(g.bitmap),
                    u8::from(o.bitmap)
                ));
            }
            for i in 0..4 {
                if g.blend[i] != o.blend[i] {
                    return Err(format!(
                        "Frame {frame} row {screen_y} blend[{i}] mismatch: game {} vs oracle {}",
                        g.blend[i], o.blend[i]
                    ));
                }
                if g.clips[i].left != o.clips[i].left || g.clips[i].right != o.clips[i].right {
                    return Err(format!(
                        "Frame {frame} row {screen_y} clip[{i}] mismatch: game [{}, {}] vs oracle [{}, {}]",
                        g.clips[i].left, g.clips[i].right, o.clips[i].left, o.clips[i].right
                    ));
                }
            }
            if layers_differ(&g.text, &o.text) {
                return Err(format!(
                    "Frame {frame} row {screen_y} text layer mismatch: game {} vs oracle {}",
                    format_layer(&g.text),
                    format_layer(&o.text)
                ));
            }
            if g.text.enabled && (g.text_x != o.text_x || g.text_y != o.text_y) {
                return Err(format!(
                    "Frame {frame} row {screen_y} text coords mismatch: game ({}, {}) vs oracle ({}, {})",
                    g.text_x, g.text_y, o.text_x, o.text_y
                ));
            }
            for i in 0..4 {
                if layers_differ(&g.sprites[i], &o.sprites[i]) {
                    return Err(format!(
                        "Frame {frame} row {screen_y} sprite[{i}] mismatch: game {} vs oracle {}",
                        format_layer(&g.sprites[i]),
                        format_layer(&o.sprites[i])
                    ));
                }
            }
            for i in 0..4 {
                let g_pf = &g.playfields[i];
                let o_pf = &o.playfields[i];
                if layers_differ(&g_pf.layer, &o_pf.layer) {
                    return Err(format!(
                        "Frame {frame} row {screen_y} PF[{i}] layer mismatch: game {} vs oracle {}",
                        format_layer(&g_pf.layer),
                        format_layer(&o_pf.layer)
                    ));
                }
                if g_pf.layer.enabled
                    && (g_pf.source_x != o_pf.source_x
                        || g_pf.source_y != o_pf.source_y
                        || g_pf.x_step != o_pf.x_step
                        || g_pf.y_step != o_pf.y_step
                        || g_pf.y_fraction != o_pf.y_fraction
                        || g_pf.palette_add != o_pf.palette_add)
                {
                    return Err(format!(
                        "Frame {frame} row {screen_y} PF[{i}] coords mismatch: game {{sx={} sy={} step={} y_step={} y_phase={} pal_add={}}} vs oracle {{sx={} sy={} step={} y_step={} y_phase={} pal_add={}}}",
                        g_pf.source_x,
                        g_pf.source_y,
                        g_pf.x_step,
                        g_pf.y_step,
                        g_pf.y_fraction,
                        g_pf.palette_add,
                        o_pf.source_x,
                        o_pf.source_y,
                        o_pf.x_step,
                        o_pf.y_step,
                        o_pf.y_fraction,
                        o_pf.palette_add
                    ));
                }
            }
        }
        Ok(())
    }

    fn compare_layer(
        &mut self,
        id: LayerId,
        machine: &Machine,
        video: &GameVideo,
        frame: u64,
    ) -> Result<(), String> {
        let layer = id as usize;
        let name = self.layers[layer].name;
        let width = self.layers[layer].width as i32;
        let height = self.layers[layer].height as i32;
        let layer_kind = kind(id);
        let flipped = self.oracle.flipscreen();
        let assets = &machine.graphics_assets;
        let graphics = &machine.graphics[..];
        let first_line = self.geometry.first_line() as i32;
        let mut count = 0u64;
        let mut first_x = -1i32;
        let mut first_y = -1i32;
        let mut first_game = ScenePixel::default();
        let mut first_oracle = ScenePixel::default();

        match layer_kind {
            LayerKind::Playfield => {
                let sub = sub_index(id) as u32;
                for y in 0..height {
                    let reference_line =
                        self.oracle.inspect_playfield_line(assets, sub, y, graphics);
                    for x in 0..width {
                        let game = video.tiles().playfield_pixel(
                            sub as usize,
                            x,
                            y,
                            flipped,
                            assets.playfield_tiles(),
                            false,
                        );
                        let expected = ScenePixel {
                            palette: reference_line.palette[x as usize],
                            flags: reference_line.flags[x as usize],
                        };
                        if differs(game, expected) {
                            if count == 0 {
                                first_x = x;
                                first_y = y;
                                first_game = game;
                                first_oracle = expected;
                            }
                            count += 1;
                        }
                    }
                }
            }
            LayerKind::Text => {
                for y in 0..height {
                    let reference_line = self.oracle.inspect_text_line(y, graphics);
                    for x in 0..width {
                        let game = video.text().pixel(x, y, flipped, false);
                        let expected = ScenePixel {
                            palette: reference_line.palette[x as usize],
                            flags: reference_line.flags[x as usize],
                        };
                        if differs(game, expected) {
                            if count == 0 {
                                first_x = x;
                                first_y = y;
                                first_game = game;
                                first_oracle = expected;
                            }
                            count += 1;
                        }
                    }
                }
            }
            LayerKind::Sprite => {
                let reference_plane = self.oracle.sprite_plane(assets);
                for y in 0..height {
                    for x in 0..width {
                        let offset =
                            (y + first_line) as usize * SPRITE_PLANE_WIDTH + x as usize + 46;
                        let actual = self.sprite_plane[offset];
                        let reference = reference_plane[offset];
                        let game = ScenePixel {
                            palette: actual,
                            flags: if actual != 0 && sprite_layer(actual) == id {
                                0x10
                            } else {
                                0
                            },
                        };
                        let expected = ScenePixel {
                            palette: reference,
                            flags: if reference != 0 && sprite_layer(reference) == id {
                                0x10
                            } else {
                                0
                            },
                        };
                        if differs(game, expected) {
                            if count == 0 {
                                first_x = x;
                                first_y = y;
                                first_game = game;
                                first_oracle = expected;
                            }
                            count += 1;
                        }
                    }
                }
            }
        }

        self.frames[layer] += 1;
        self.mismatches[layer] += count;
        if count == 0 {
            return Ok(());
        }
        let mut error = format!(
            "Game {name} frame {frame}: {count} indexed pixel mismatches; first ({first_x},{first_y}) game=0x{:x}/{:x} oracle=0x{:x}/{:x}",
            first_game.palette, first_game.flags, first_oracle.palette, first_oracle.flags
        );
        if layer_kind == LayerKind::Sprite {
            for sprite in video.sprites().sprites() {
                let dx = (sprite.x >> 8) - (first_x + 46);
                let dy = (sprite.y >> 8) - (first_y + first_line);
                if !(-32..=32).contains(&dx) || !(-32..=32).contains(&dy) {
                    continue;
                }
                let _ = write!(
                    error,
                    "\n nearby tile=0x{:x} palette=0x{:x} xy8=({},{}) scale=({},{}) flip=({},{})",
                    sprite.tile,
                    sprite.palette,
                    sprite.x,
                    sprite.y,
                    sprite.scale_x,
                    sprite.scale_y,
                    u8::from(sprite.flip_x),
                    u8::from(sprite.flip_y),
                );
            }
        }
        Err(error)
    }

    fn compare_alt_map(
        &mut self,
        alt: u32,
        machine: &Machine,
        video: &GameVideo,
        frame: u64,
    ) -> Result<(), String> {
        let id = playfield(2 + alt);
        let layer = id as usize;
        let name = self.layers[layer].name;
        let width = self.layers[layer].width as i32;
        let height = self.layers[layer].height as i32;
        let flipped = self.oracle.flipscreen();
        let assets = &machine.graphics_assets;
        let graphics = &machine.graphics[..];
        let mut count = 0u64;
        let mut first_x = -1i32;
        let mut first_y = -1i32;
        let mut first_game = ScenePixel::default();
        let mut first_oracle = ScenePixel::default();
        for y in 0..height {
            let reference = self
                .oracle
                .inspect_playfield_line(assets, 4 + alt, y, graphics);
            for x in 0..width {
                let game = video.tiles().playfield_pixel(
                    (2 + alt) as usize,
                    x,
                    y,
                    flipped,
                    assets.playfield_tiles(),
                    true,
                );
                let expected = ScenePixel {
                    palette: reference.palette[x as usize],
                    flags: reference.flags[x as usize],
                };
                if !differs(game, expected) {
                    continue;
                }
                if count == 0 {
                    first_x = x;
                    first_y = y;
                    first_game = game;
                    first_oracle = expected;
                }
                count += 1;
            }
        }
        let alt_index = alt as usize;
        self.alt_frames[alt_index] += 1;
        self.alt_mismatches[alt_index] += count;
        if count == 0 {
            return Ok(());
        }
        Err(format!(
            "Game {name} alternate map frame {frame}: {count} indexed pixel mismatches; first ({first_x},{first_y}) game=0x{:x}/{:x} oracle=0x{:x}/{:x}",
            first_game.palette, first_game.flags, first_oracle.palette, first_oracle.flags
        ))
    }

    /// Append the oracle's per-layer comparison summary.
    pub fn report(&self, output: &mut String) {
        for layer in 0..LAYER_COUNT {
            if self.frames[layer] == 0 {
                continue;
            }
            let info = &self.layers[layer];
            let pixels = u64::from(info.width) * u64::from(info.height);
            let _ = writeln!(
                output,
                "VIDEO layer={} domain={}x{}-{} sampled_frames={} compared_pixels={} pixel_mismatches={}",
                info.name,
                info.width,
                info.height,
                info.domain,
                self.frames[layer],
                self.frames[layer] * pixels,
                self.mismatches[layer]
            );
        }
        if !self.config.extend || self.config.extended_alt_maps {
            for alt in 0..2 {
                if self.alt_frames[alt] == 0 {
                    continue;
                }
                let info = &self.layers[LayerId::Pf2 as usize + alt];
                let pixels = u64::from(info.width) * u64::from(info.height);
                let _ = writeln!(
                    output,
                    "VIDEO layer={}-alt domain={}x{}-{} sampled_frames={} compared_pixels={} pixel_mismatches={}",
                    info.name,
                    info.width,
                    info.height,
                    info.domain,
                    self.alt_frames[alt],
                    self.alt_frames[alt] * pixels,
                    self.alt_mismatches[alt]
                );
            }
        }
        if self.composite_frames != 0 {
            let _ = writeln!(
                output,
                "VIDEO layer=composite domain={}x{}-RGB sampled_frames={} compared_pixels={} pixel_mismatches={}",
                NATIVE_WIDTH,
                self.geometry.height(),
                self.composite_frames,
                self.composite_frames * u64::from(self.geometry.native_pixels()),
                self.composite_mismatches
            );
        }
    }

    pub fn report_string(&self) -> String {
        let mut output = String::new();
        self.report(&mut output);
        output
    }
}

impl FrontendOracle for OracleVerifier {
    fn step(&mut self, m: &mut Machine) {
        self.step(m);
    }

    fn oracle_pixels(&self) -> &[u32] {
        &self.oracle_pixels
    }

    fn compare_layers(
        &mut self,
        m: &mut Machine,
        frame: u64,
        layer_mask: u32,
    ) -> Result<(), String> {
        let video = m
            .game_video
            .as_ref()
            .ok_or_else(|| "Game video is not installed".to_owned())?;
        // The frontend already compared the captured frame, which can be in a presenter slot.
        self.compare_indexed(m, video, frame, layer_mask)
    }

    fn compare_composite(
        &mut self,
        snapshot: &SceneSnapshot,
        m: &Machine,
        frame: u64,
    ) -> Result<(), String> {
        self.compare_composite(snapshot, &m.graphics_assets, frame)
    }

    fn report(&self) -> String {
        self.report_string()
    }

    fn reset(&mut self) {
        self.reset();
    }
}
