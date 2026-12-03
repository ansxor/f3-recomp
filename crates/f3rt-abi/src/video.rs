//! C++ runtime boundary for the F3 renderer.

use f3rt_video as v;
use f3rt_video::config::SpriteList as RVSpriteList;
use f3rt_video::config::VideoConfig as RVVideoConfig;
use f3rt_video::config::{GameVideoOptions as RVOptions, PixelFormat as RVPixelFormat};
use f3rt_video::decode as rdecode;
use f3rt_video::game::enhancements::{RenderEnhancements as REnhancements, SpriteGroupsView};
use f3rt_video::game::flicker_hold as rflicker;
use f3rt_video::game::video::GameVideo as RGameVideo;
use f3rt_video::game::{SceneRow as RSceneRow, SceneSprite as RSceneSprite};

#[cxx::bridge(namespace = "f3rt::rust_video")]
mod ffi {
    /// `f3rt::VideoConfig`.
    struct VideoConfig {
        rotation: u32,
        sprite_lag: u32,
        visible_y: u32,
        visible_height: u32,
        extend: bool,
        extended_alt_maps: bool,
        full_resolution_alt_maps: bool,
    }

    /// `f3rt::GameVideoOptions` (only the fields the renderer reads).
    struct GameVideoOptions {
        scale: u32,
        border: u32,
    }

    /// `f3rt::ScenePixel`.
    struct ScenePixel {
        palette: u16,
        flags: u8,
    }

    /// `f3rt::SceneSprite`; layout shared with the C++ mirror (`scene.hpp`).
    struct SceneSprite {
        x: i32,
        y: i32,
        scale_x: u16,
        scale_y: u16,
        tile: u32,
        palette: u8,
        flip_x: bool,
        flip_y: bool,
        group: u64,
        group_x: i32,
        group_y: i32,
        group_pc: u32,
        blend_weight: f32,
    }

    /// `f3rt::SceneLayer`.
    struct SceneLayer {
        priority: u8,
        blend_mode: u8,
        clip_enabled: u8,
        clip_inverted: u8,
        clip_inverse: bool,
        enabled: bool,
        blend_select: bool,
        mosaic: bool,
    }

    /// `f3rt::ScenePlayfield`.
    struct ScenePlayfield {
        layer: SceneLayer,
        source_x: i32,
        source_y: i32,
        x_step: i32,
        y_step: i32,
        y_fraction: u8,
        palette_add: u16,
        alt_map: bool,
        empty_row: bool,
        full_res_offset: i16,
    }

    /// `f3rt::SceneClip`.
    struct SceneClip {
        left: i16,
        right: i16,
    }

    /// `f3rt::SceneRow`; layout shared with the C++ mirror.
    struct SceneRow {
        playfields: [ScenePlayfield; 4],
        sprites: [SceneLayer; 4],
        text: SceneLayer,
        clips: [SceneClip; 4],
        blend: [u8; 4],
        background: u16,
        text_x: i16,
        text_y: i16,
        mosaic_period: u8,
        bitmap: bool,
        palette_15bit: bool,
        blur: bool,
    }

    /// `f3rt::SpriteRamState` (`renderer/decode.hpp`).
    struct SpriteRamState {
        flipscreen: bool,
        bank: bool,
        trails: bool,
        extra_planes: u8,
        pen_mask: u8,
    }

    /// `f3rt::DecodedSpriteEntry` (`renderer/decode.hpp`).
    struct DecodedSpriteEntry {
        x: i32,
        y: i32,
        scale_x: i32,
        scale_y: i32,
        tile: u32,
        color: u8,
        flip_x: bool,
        flip_y: bool,
        pri: u8,
        group: u64,
        group_x: i32,
        group_y: i32,
        group_pc: u32,
    }

    struct MotionResult {
        paired: bool,
        sprite_x: [i32; 4096],
        sprite_y: [i32; 4096],
    }

    /// Live element counts for the C++ host mirror of a `SceneSnapshot`.
    struct SceneMeta {
        sprite_count: u32,
        canonical_sprite_count: u32,
        pen_mask: u8,
        flipped: bool,
        sprite_flipped: bool,
        fallback: bool,
        trail_count: u32,
    }

    enum SpriteList {
        Presented,
        Canonical,
    }

    enum PixelFormat {
        Argb8888,
        Rgba8888,
    }

    extern "Rust" {
        type GraphicsAssets;
        fn new_graphics_assets() -> Box<GraphicsAssets>;
        fn load_roms(
            &mut self,
            sprites: &[u8],
            sprites_hi: &[u8],
            tilemap: &[u8],
            tilemap_hi: &[u8],
        ) -> bool;
        fn sprite_tiles(&self) -> &[u8];
        fn playfield_tiles(&self) -> &[u8];
        fn sprite_tile(&self, code: u32) -> &[u8];
        fn playfield_tile(&self, code: u32) -> &[u8];
    }

    extern "Rust" {
        type SpritePresentation;
        fn new_sprite_presentation() -> Box<SpritePresentation>;
        fn clear(&mut self);
        fn push_group(&mut self, key: u64, x: i32, y: i32, pc: u32);
        fn is_empty(&self) -> bool;

        fn decode_sprites(
            spriteram: &[u8],
            visible_y: i32,
            visible_height: i32,
            out: &mut [DecodedSpriteEntry],
            state: &mut SpriteRamState,
            apply_flip: bool,
            presentation: &SpritePresentation,
        ) -> usize;
    }

    extern "Rust" {
        type SceneSnapshot;
        fn new_scene_snapshot(video: VideoConfig) -> Box<SceneSnapshot>;
        fn clone_scene_snapshot(&self) -> Box<SceneSnapshot>;
        fn copy_from(&mut self, other: &SceneSnapshot);
        fn capture_fallback(&mut self, native: &[u32]);
        fn compose(
            &self,
            output: &mut [u32],
            stride: usize,
            format: PixelFormat,
            border: u32,
            assets: &GraphicsAssets,
            list: SpriteList,
        ) -> Result<()>;
        fn sprite_count(&self, list: SpriteList) -> usize;
        fn trail_len(&self) -> usize;
        fn text_map(&self, out: &mut [u16]);
        fn set_text_map(&mut self, map: &[u16]);
        fn text_pixel(&self, x: i32, y: i32, flipped: bool) -> ScenePixel;
        fn export_scene(
            &self,
            rows: &mut [SceneRow],
            sprites: &mut [SceneSprite],
            canonical: &mut [SceneSprite],
            colors: &mut [u32],
            trail: &mut [u16],
        ) -> SceneMeta;
        fn export_native(&self, native: &mut [u32]);
        fn import_scene(
            &mut self,
            rows: &[SceneRow],
            sprites: &[SceneSprite],
            canonical: &[SceneSprite],
            colors: &[u32],
            trail: &[u16],
            meta: &SceneMeta,
        );
        fn import_native(&mut self, native: &[u32]);
    }

    extern "Rust" {
        // Free functions over a machine-owned `GameVideo` handle. C++ keeps the video inside
        // `rust_machine::Machine`; the façade reborrows it for the duration of each query.
        fn release_render_enhancements(enhancements: Box<RenderEnhancements>) -> usize;
        fn game_video_reset(handle: usize, assets: &GraphicsAssets);
        fn game_video_report(handle: usize) -> String;
        fn game_video_row(handle: usize, screen_y: u32) -> SceneRow;
        fn game_video_playfield_pixel(
            handle: usize,
            layer: u32,
            x: i32,
            y: i32,
            flipped: bool,
            assets: &GraphicsAssets,
            alt: bool,
        ) -> ScenePixel;
        fn game_video_text_pixel(handle: usize, x: i32, y: i32, flipped: bool) -> ScenePixel;
        fn game_video_raster_sprites(handle: usize, assets: &GraphicsAssets, plane: &mut [u16]);
        fn game_video_sprite_list(handle: usize, out: &mut [SceneSprite]) -> usize;
        fn game_video_state_size(handle: usize) -> usize;
        fn game_video_save_state(
            handle: usize,
            dst: &mut [u8],
            assets: &GraphicsAssets,
        ) -> Result<()>;
        fn game_video_load_state(
            handle: usize,
            src: &[u8],
            target: &mut SceneSnapshot,
        ) -> Result<()>;
        fn game_video_materialize_native(
            handle: usize,
            assets: &GraphicsAssets,
            target: &SceneSnapshot,
        );
    }

    extern "Rust" {
        type GpuMotionHistory;
        fn new_motion_history(options: GameVideoOptions) -> Box<GpuMotionHistory>;
        fn capture(&mut self, scene: &SceneSnapshot, frame: u64);

        fn apply(&self, scene: &SceneSnapshot, alpha: f32) -> MotionResult;
    }

    extern "Rust" {
        type GpuReference;
        fn gpu_init_video() -> Result<()>;
        fn new_gpu_reference(
            border: u32,
            visible_y: u32,
            visible_height: u32,
            playfield_tiles: &[u8],
            sprite_tiles: &[u8],
        ) -> Result<Box<GpuReference>>;
        fn render(&mut self, scene: &SceneSnapshot, output: &mut [u32]) -> Result<()>;
    }

    extern "Rust" {
        type RenderEnhancements;
        fn new_render_enhancements(game_frame_counter: u32) -> Box<RenderEnhancements>;
        fn push_flicker_hold(
            &mut self,
            name: &str,
            group_class: u8,
            anchor_class: u8,
            period: u8,
            self_follow: bool,
        );
        fn push_full_detail(&mut self, visible_y: i32, visible_height: i32);
        fn is_empty(&self) -> bool;
        fn reset(&mut self);
        fn report(&self) -> String;
        fn present(
            &mut self,
            latched: &[SceneSprite],
            tracker: usize,
            ram: &[u8],
            rom: &[u8],
            flipped: bool,
            out: &mut Vec<SceneSprite>,
        );
    }
}

fn sprite_list(value: ffi::SpriteList) -> RVSpriteList {
    match value.repr {
        1 => RVSpriteList::Canonical,
        _ => RVSpriteList::Presented,
    }
}

fn pixel_format(value: ffi::PixelFormat) -> RVPixelFormat {
    match value.repr {
        1 => RVPixelFormat::Rgba8888,
        _ => RVPixelFormat::Argb8888,
    }
}

fn video_config(value: &ffi::VideoConfig) -> RVVideoConfig {
    RVVideoConfig {
        rotation: value.rotation,
        sprite_lag: value.sprite_lag,
        visible_y: value.visible_y,
        visible_height: value.visible_height,
        extend: value.extend,
        extended_alt_maps: value.extended_alt_maps,
        full_resolution_alt_maps: value.full_resolution_alt_maps,
    }
}

fn options(value: &ffi::GameVideoOptions) -> RVOptions {
    RVOptions {
        scale: value.scale,
        border: value.border,
    }
}

fn scene_layer(value: &ffi::SceneLayer) -> v::game::scene::SceneLayer {
    v::game::scene::SceneLayer {
        priority: value.priority,
        blend_mode: value.blend_mode,
        clip_enabled: value.clip_enabled,
        clip_inverted: value.clip_inverted,
        clip_inverse: value.clip_inverse,
        enabled: value.enabled,
        blend_select: value.blend_select,
        mosaic: value.mosaic,
    }
}

fn scene_playfield(value: &ffi::ScenePlayfield) -> v::game::scene::ScenePlayfield {
    v::game::scene::ScenePlayfield {
        layer: scene_layer(&value.layer),
        source_x: value.source_x,
        source_y: value.source_y,
        x_step: value.x_step,
        y_step: value.y_step,
        y_fraction: value.y_fraction,
        palette_add: value.palette_add,
        alt_map: value.alt_map,
        empty_row: value.empty_row,
        full_res_offset: value.full_res_offset,
    }
}

fn scene_row(value: &ffi::SceneRow) -> RSceneRow {
    RSceneRow {
        playfields: value.playfields.each_ref().map(scene_playfield),
        sprites: value.sprites.each_ref().map(scene_layer),
        text: scene_layer(&value.text),
        clips: value.clips.each_ref().map(|clip| v::game::SceneClip {
            left: clip.left,
            right: clip.right,
        }),
        blend: value.blend,
        background: value.background,
        text_x: value.text_x,
        text_y: value.text_y,
        mosaic_period: value.mosaic_period,
        bitmap: value.bitmap,
        palette_15bit: value.palette_15bit,
        blur: value.blur,
    }
}

fn scene_sprite(value: &ffi::SceneSprite) -> RSceneSprite {
    RSceneSprite {
        x: value.x,
        y: value.y,
        scale_x: value.scale_x,
        scale_y: value.scale_y,
        tile: value.tile,
        palette: value.palette,
        flip_x: value.flip_x,
        flip_y: value.flip_y,
        group: value.group,
        group_x: value.group_x,
        group_y: value.group_y,
        group_pc: value.group_pc,
        blend_weight: value.blend_weight,
    }
}

fn out_scene_layer(value: &v::game::scene::SceneLayer) -> ffi::SceneLayer {
    ffi::SceneLayer {
        priority: value.priority,
        blend_mode: value.blend_mode,
        clip_enabled: value.clip_enabled,
        clip_inverted: value.clip_inverted,
        clip_inverse: value.clip_inverse,
        enabled: value.enabled,
        blend_select: value.blend_select,
        mosaic: value.mosaic,
    }
}

fn out_scene_playfield(value: &v::game::scene::ScenePlayfield) -> ffi::ScenePlayfield {
    ffi::ScenePlayfield {
        layer: out_scene_layer(&value.layer),
        source_x: value.source_x,
        source_y: value.source_y,
        x_step: value.x_step,
        y_step: value.y_step,
        y_fraction: value.y_fraction,
        palette_add: value.palette_add,
        alt_map: value.alt_map,
        empty_row: value.empty_row,
        full_res_offset: value.full_res_offset,
    }
}

fn out_scene_row(value: &RSceneRow) -> ffi::SceneRow {
    ffi::SceneRow {
        playfields: value.playfields.each_ref().map(out_scene_playfield),
        sprites: value.sprites.each_ref().map(out_scene_layer),
        text: out_scene_layer(&value.text),
        clips: value.clips.each_ref().map(|clip| ffi::SceneClip {
            left: clip.left,
            right: clip.right,
        }),
        blend: value.blend,
        background: value.background,
        text_x: value.text_x,
        text_y: value.text_y,
        mosaic_period: value.mosaic_period,
        bitmap: value.bitmap,
        palette_15bit: value.palette_15bit,
        blur: value.blur,
    }
}

fn out_scene_sprite(value: &RSceneSprite) -> ffi::SceneSprite {
    ffi::SceneSprite {
        x: value.x,
        y: value.y,
        scale_x: value.scale_x,
        scale_y: value.scale_y,
        tile: value.tile,
        palette: value.palette,
        flip_x: value.flip_x,
        flip_y: value.flip_y,
        group: value.group,
        group_x: value.group_x,
        group_y: value.group_y,
        group_pc: value.group_pc,
        blend_weight: value.blend_weight,
    }
}

fn out_scene_pixel(value: v::game::scene::ScenePixel) -> ffi::ScenePixel {
    ffi::ScenePixel {
        palette: value.palette,
        flags: value.flags,
    }
}

fn new_graphics_assets() -> Box<GraphicsAssets> {
    GraphicsAssets::new_graphics_assets()
}

fn new_sprite_presentation() -> Box<SpritePresentation> {
    SpritePresentation::new_sprite_presentation()
}

fn new_scene_snapshot(video: ffi::VideoConfig) -> Box<SceneSnapshot> {
    SceneSnapshot::new_scene_snapshot(video)
}

fn new_motion_history(options: ffi::GameVideoOptions) -> Box<GpuMotionHistory> {
    GpuMotionHistory::new_motion_history(options)
}

fn new_render_enhancements(game_frame_counter: u32) -> Box<RenderEnhancements> {
    RenderEnhancements::new_render_enhancements(game_frame_counter)
}

#[repr(transparent)]
pub struct GraphicsAssets {
    inner: v::GraphicsAssets,
}

impl GraphicsAssets {
    /// Layout-guaranteed projection from the domain `GraphicsAssets` owned by `Machine`.
    pub(crate) fn from_domain_ptr(assets: *const v::GraphicsAssets) -> *const Self {
        assets.cast::<Self>()
    }

    fn new_graphics_assets() -> Box<Self> {
        Box::new(Self {
            inner: v::GraphicsAssets::default(),
        })
    }

    fn load_roms(
        &mut self,
        sprites: &[u8],
        sprites_hi: &[u8],
        tilemap: &[u8],
        tilemap_hi: &[u8],
    ) -> bool {
        self.inner
            .load_roms(sprites, sprites_hi, tilemap, tilemap_hi)
    }

    fn sprite_tiles(&self) -> &[u8] {
        self.inner.sprite_tiles()
    }

    fn playfield_tiles(&self) -> &[u8] {
        self.inner.playfield_tiles()
    }

    fn sprite_tile(&self, code: u32) -> &[u8] {
        self.inner.sprite_tile(code)
    }

    fn playfield_tile(&self, code: u32) -> &[u8] {
        self.inner.playfield_tile(code)
    }
}

pub struct SpritePresentation {
    groups: Vec<rdecode::SpriteGroupSlot>,
}

impl SpritePresentation {
    fn new_sprite_presentation() -> Box<Self> {
        Box::new(Self { groups: Vec::new() })
    }

    fn clear(&mut self) {
        self.groups.clear();
    }

    fn push_group(&mut self, key: u64, x: i32, y: i32, pc: u32) {
        self.groups.push(rdecode::SpriteGroupSlot { key, x, y, pc });
    }

    fn is_empty(&self) -> bool {
        self.groups.is_empty()
    }
}

fn decode_sprites(
    spriteram: &[u8],
    visible_y: i32,
    visible_height: i32,
    out: &mut [ffi::DecodedSpriteEntry],
    state: &mut ffi::SpriteRamState,
    apply_flip: bool,
    presentation: &SpritePresentation,
) -> usize {
    let mut ram = rdecode::SpriteRamState {
        flipscreen: state.flipscreen,
        bank: state.bank,
        trails: state.trails,
        extra_planes: state.extra_planes,
        pen_mask: state.pen_mask,
    };
    let mut decoded = vec![rdecode::DecodedSpriteEntry::default(); out.len()];
    let view = rdecode::SpritePresentation {
        groups: &presentation.groups,
    };
    let count = rdecode::decode_sprite_list(
        spriteram,
        visible_y..visible_y + visible_height,
        &mut decoded,
        &mut ram,
        apply_flip,
        (!view.empty()).then_some(&view),
    );
    for (dst, src) in out.iter_mut().zip(decoded.iter()).take(count) {
        *dst = ffi::DecodedSpriteEntry {
            x: src.x,
            y: src.y,
            scale_x: src.scale_x,
            scale_y: src.scale_y,
            tile: src.tile,
            color: src.color,
            flip_x: src.flip_x,
            flip_y: src.flip_y,
            pri: src.pri,
            group: src.group,
            group_x: src.group_x,
            group_y: src.group_y,
            group_pc: src.group_pc,
        };
    }
    state.flipscreen = ram.flipscreen;
    state.bank = ram.bank;
    state.trails = ram.trails;
    state.extra_planes = ram.extra_planes;
    state.pen_mask = ram.pen_mask;
    count
}

#[repr(transparent)]
pub struct SceneSnapshot {
    inner: v::game::SceneSnapshot,
}

impl SceneSnapshot {
    /// Layout-guaranteed projection from a bridge `SceneSnapshot` handle to its domain storage.
    pub(crate) fn into_domain_ptr(snapshot: *mut Self) -> *mut v::game::SceneSnapshot {
        snapshot.cast::<v::game::SceneSnapshot>()
    }

    fn new_scene_snapshot(video: ffi::VideoConfig) -> Box<Self> {
        Box::new(Self {
            inner: v::game::SceneSnapshot::new(&video_config(&video)),
        })
    }

    fn clone_scene_snapshot(&self) -> Box<Self> {
        Box::new(Self {
            inner: self.inner.clone(),
        })
    }

    fn copy_from(&mut self, other: &SceneSnapshot) {
        self.inner.clone_from(&other.inner);
    }

    fn capture_fallback(&mut self, native: &[u32]) {
        self.inner.capture_fallback(native);
    }

    fn compose(
        &self,
        output: &mut [u32],
        stride: usize,
        format: ffi::PixelFormat,
        border: u32,
        assets: &GraphicsAssets,
        list: ffi::SpriteList,
    ) -> Result<(), String> {
        let tile_rows =
            v::game::indexed_compositor::TileRowTable::new(assets.inner.playfield_tiles());
        let mut scratch = v::game::indexed_compositor::IndexedScratch::new();
        self.inner.compose(
            v::game::indexed_compositor::IndexedOutput {
                pixels: output,
                layout: v::game::indexed_compositor::IndexedLayout {
                    stride,
                    format: pixel_format(format),
                },
            },
            border,
            v::game::indexed_compositor::IndexedTiles {
                playfield_rows: &tile_rows,
                playfield_pixels: assets.inner.playfield_tiles(),
                sprite_pixels: assets.inner.sprite_tiles(),
            },
            &mut scratch,
            sprite_list(list),
            v::game::indexed_compositor::RowExecution::default(),
        )
    }

    fn sprite_count(&self, list: ffi::SpriteList) -> usize {
        self.inner.sprite_list_for(sprite_list(list)).len()
    }

    fn trail_len(&self) -> usize {
        self.inner.sprite_trail_seed.len()
    }

    fn text_map(&self, out: &mut [u16]) {
        let map = self.inner.text.map();
        let count = out.len().min(map.len());
        out[..count].copy_from_slice(&map[..count]);
    }

    fn set_text_map(&mut self, map: &[u16]) {
        let target = self.inner.text.map_mut();
        let count = map.len().min(target.len());
        target[..count].copy_from_slice(&map[..count]);
    }

    fn text_pixel(&self, x: i32, y: i32, flipped: bool) -> ffi::ScenePixel {
        out_scene_pixel(self.inner.text.pixel(x, y, flipped, false))
    }

    fn export_scene(
        &self,
        rows: &mut [ffi::SceneRow],
        sprites: &mut [ffi::SceneSprite],
        canonical: &mut [ffi::SceneSprite],
        colors: &mut [u32],
        trail: &mut [u16],
    ) -> ffi::SceneMeta {
        let presented = self.inner.sprite_list();
        let canonical_list = self.inner.canonical_sprite_list();
        for (dst, src) in rows.iter_mut().zip(self.inner.rows.iter()) {
            *dst = out_scene_row(src);
        }
        for (dst, src) in sprites.iter_mut().zip(presented.iter()) {
            *dst = out_scene_sprite(src);
        }
        for (dst, src) in canonical.iter_mut().zip(canonical_list.iter()) {
            *dst = out_scene_sprite(src);
        }
        let colors_len = colors.len().min(self.inner.colors.len());
        colors[..colors_len].copy_from_slice(&self.inner.colors[..colors_len]);
        let trail_len = trail.len().min(self.inner.sprite_trail_seed.len());
        trail[..trail_len].copy_from_slice(&self.inner.sprite_trail_seed[..trail_len]);
        ffi::SceneMeta {
            sprite_count: presented.len() as u32,
            canonical_sprite_count: canonical_list.len() as u32,
            pen_mask: self.inner.pen_mask,
            flipped: self.inner.flipped,
            sprite_flipped: self.inner.sprite_flipped,
            fallback: self.inner.fallback,
            trail_count: trail_len as u32,
        }
    }

    fn export_native(&self, native: &mut [u32]) {
        let len = native.len().min(self.inner.native_pixels.len());
        native[..len].copy_from_slice(&self.inner.native_pixels[..len]);
    }

    fn import_scene(
        &mut self,
        rows: &[ffi::SceneRow],
        sprites: &[ffi::SceneSprite],
        canonical: &[ffi::SceneSprite],
        colors: &[u32],
        trail: &[u16],
        meta: &ffi::SceneMeta,
    ) {
        for (dst, src) in self.inner.rows.iter_mut().zip(rows.iter()) {
            *dst = scene_row(src);
        }
        let sprite_count = (meta.sprite_count as usize).min(sprites.len());
        for (dst, src) in self
            .inner
            .sprites
            .iter_mut()
            .zip(sprites.iter())
            .take(sprite_count)
        {
            *dst = scene_sprite(src);
        }
        self.inner.sprite_count = sprite_count;
        let canonical_count = (meta.canonical_sprite_count as usize).min(canonical.len());
        for (dst, src) in self
            .inner
            .canonical_sprites
            .iter_mut()
            .zip(canonical.iter())
            .take(canonical_count)
        {
            *dst = scene_sprite(src);
        }
        self.inner.canonical_sprite_count = canonical_count;
        let colors_len = colors.len().min(self.inner.colors.len());
        self.inner.colors[..colors_len].copy_from_slice(&colors[..colors_len]);
        let trail_count = (meta.trail_count as usize).min(trail.len());
        self.inner.sprite_trail_seed.clear();
        self.inner
            .sprite_trail_seed
            .extend_from_slice(&trail[..trail_count]);
        self.inner.pen_mask = meta.pen_mask;
        self.inner.flipped = meta.flipped;
        self.inner.sprite_flipped = meta.sprite_flipped;
        self.inner.fallback = meta.fallback;
    }

    fn import_native(&mut self, native: &[u32]) {
        let len = native.len().min(self.inner.native_pixels.len());
        self.inner.native_pixels[..len].copy_from_slice(&native[..len]);
    }
}

/// Borrows the live sprite-group tracker the C++ runtime passes as an opaque pointer handle.
fn groups_view<'a>(tracker: usize, ram: &'a [u8], rom: &'a [u8]) -> Option<SpriteGroupsView<'a>> {
    if tracker == 0 {
        return None;
    }
    // SAFETY: the machine owns the tracker for at least this call; the pointer is only
    // reborrowed for the duration of the frame.
    let tracker = unsafe { &*(tracker as *const f3rt_sprites::groups::SpriteGroupTracker) };
    Some(SpriteGroupsView::new(tracker, ram, rom))
}

pub struct RenderEnhancements {
    inner: REnhancements,
    latched: Vec<RSceneSprite>,
    presented: Vec<RSceneSprite>,
}

impl RenderEnhancements {
    fn new_render_enhancements(game_frame_counter: u32) -> Box<Self> {
        Box::new(Self {
            inner: REnhancements::new(game_frame_counter),
            latched: Vec::new(),
            presented: Vec::new(),
        })
    }

    fn push_flicker_hold(
        &mut self,
        name: &str,
        group_class: u8,
        anchor_class: u8,
        period: u8,
        self_follow: bool,
    ) {
        self.inner.push_flicker_hold(rflicker::FlickerHoldConfig {
            name: name.to_string(),
            group_class,
            anchor_class,
            period,
            follow: if self_follow {
                rflicker::FlickerFollow::SelfFollow
            } else {
                rflicker::FlickerFollow::Anchor
            },
        });
    }

    fn push_full_detail(&mut self, visible_y: i32, visible_height: i32) {
        self.inner.push_full_detail(visible_y, visible_height);
    }

    fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }

    fn reset(&mut self) {
        self.inner.reset();
    }

    fn report(&self) -> String {
        self.inner.report()
    }

    fn present(
        &mut self,
        latched: &[ffi::SceneSprite],
        tracker: usize,
        ram: &[u8],
        rom: &[u8],
        flipped: bool,
        out: &mut Vec<ffi::SceneSprite>,
    ) {
        self.latched.clear();
        self.latched.extend(latched.iter().map(scene_sprite));
        let groups = groups_view(tracker, ram, rom);
        self.inner
            .present(&self.latched, groups, flipped, &mut self.presented);
        out.clear();
        out.extend(self.presented.iter().map(out_scene_sprite));
    }
}

impl RenderEnhancements {
    /// Move the configured pipeline into a machine-owned `GameVideo`.
    pub(crate) fn into_inner(self) -> REnhancements {
        self.inner
    }
}

/// Transfer a configured enhancement pipeline to the machine as an opaque handle. The machine
/// consumes it exactly once through `rust_machine::Machine::install_video`.
fn release_render_enhancements(enhancements: Box<RenderEnhancements>) -> usize {
    Box::into_raw(enhancements) as usize
}

fn video_at(handle: usize) -> Option<&'static RGameVideo> {
    if handle == 0 {
        return None;
    }
    // SAFETY: nonzero `handle` is `Machine::game_video_handle` for an installed video that lives
    // until cleared; every caller runs before that.
    unsafe { (handle as *const RGameVideo).as_ref() }
}

fn video_at_mut(handle: usize) -> Option<&'static mut RGameVideo> {
    if handle == 0 {
        return None;
    }
    // SAFETY: nonzero `handle` is exclusively borrowed for the duration of this call.
    unsafe { (handle as *mut RGameVideo).as_mut() }
}

fn game_video_reset(handle: usize, assets: &GraphicsAssets) {
    if let Some(video) = video_at_mut(handle) {
        video.reset(&assets.inner);
    }
}

fn game_video_report(handle: usize) -> String {
    let mut out = String::new();
    if let Some(video) = video_at(handle) {
        video.report(&mut out);
    }
    out
}

fn game_video_row(handle: usize, screen_y: u32) -> ffi::SceneRow {
    video_at(handle)
        .map(|video| out_scene_row(video.lines().row(screen_y as usize)))
        .unwrap_or_else(|| out_scene_row(&RSceneRow::default()))
}

fn game_video_playfield_pixel(
    handle: usize,
    layer: u32,
    x: i32,
    y: i32,
    flipped: bool,
    assets: &GraphicsAssets,
    alt: bool,
) -> ffi::ScenePixel {
    video_at(handle)
        .map(|video| {
            out_scene_pixel(video.tiles().playfield_pixel(
                layer as usize,
                x,
                y,
                flipped,
                assets.inner.playfield_tiles(),
                alt,
            ))
        })
        .unwrap_or(ffi::ScenePixel {
            palette: 0,
            flags: 0,
        })
}

fn game_video_text_pixel(handle: usize, x: i32, y: i32, flipped: bool) -> ffi::ScenePixel {
    video_at(handle)
        .map(|video| out_scene_pixel(video.text().pixel(x, y, flipped, false)))
        .unwrap_or(ffi::ScenePixel {
            palette: 0,
            flags: 0,
        })
}

fn game_video_raster_sprites(handle: usize, assets: &GraphicsAssets, plane: &mut [u16]) {
    plane.fill(0);
    let Some(video) = video_at(handle) else {
        return;
    };
    let seed = video.sprites().trail_seed();
    let count = seed.len().min(plane.len());
    plane[..count].copy_from_slice(&seed[..count]);
    video
        .sprites()
        .raster(assets.inner.sprite_tiles(), plane, RVOptions::default());
}

fn game_video_sprite_list(handle: usize, out: &mut [ffi::SceneSprite]) -> usize {
    let Some(video) = video_at(handle) else {
        return 0;
    };
    let sprites = video.sprites().sprites();
    let count = sprites.len().min(out.len());
    for (dst, src) in out.iter_mut().zip(sprites.iter()).take(count) {
        *dst = out_scene_sprite(src);
    }
    count
}

fn game_video_state_size(handle: usize) -> usize {
    video_at(handle).map_or(0, RGameVideo::state_size)
}

fn game_video_save_state(
    handle: usize,
    dst: &mut [u8],
    assets: &GraphicsAssets,
) -> Result<(), String> {
    let Some(video) = video_at_mut(handle) else {
        return Err("No game video installed".to_string());
    };
    video.save_state(dst, &assets.inner)
}

fn game_video_load_state(
    handle: usize,
    src: &[u8],
    target: &mut SceneSnapshot,
) -> Result<(), String> {
    let Some(video) = video_at_mut(handle) else {
        return Err("No game video installed".to_string());
    };
    video.load_state(src, Some(&mut target.inner))
}

fn game_video_materialize_native(handle: usize, assets: &GraphicsAssets, target: &SceneSnapshot) {
    if let Some(video) = video_at_mut(handle) {
        video.materialize_native_from(&assets.inner, Some(&target.inner));
    }
}

pub struct GpuMotionHistory {
    inner: v::gpu::GpuMotionHistory,
}

impl GpuMotionHistory {
    fn new_motion_history(opts: ffi::GameVideoOptions) -> Box<Self> {
        Box::new(Self {
            inner: v::gpu::GpuMotionHistory::new(options(&opts)),
        })
    }

    fn capture(&mut self, scene: &SceneSnapshot, frame: u64) {
        self.inner.capture(&scene.inner, frame);
    }

    fn apply(&self, scene: &SceneSnapshot, alpha: f32) -> ffi::MotionResult {
        let result = self.inner.apply(&scene.inner, alpha);
        ffi::MotionResult {
            paired: result.stats.paired,
            sprite_x: result.state.sprite_x,
            sprite_y: result.state.sprite_y,
        }
    }
}

pub struct GpuReference {
    #[cfg(feature = "gpu")]
    inner: v::gpu::GpuVideo,
}

#[cfg(feature = "gpu")]
fn gpu_init_video() -> Result<(), String> {
    use sdl3_sys::{error::SDL_GetError, init::*};

    // SAFETY: the C++ test calls this once on its video thread before constructing any renderer.
    let ready = unsafe { SDL_WasInit(SDL_INIT_VIDEO).0 != 0 || SDL_InitSubSystem(SDL_INIT_VIDEO) };
    if ready {
        return Ok(());
    }
    // SAFETY: SDL returns a NUL-terminated thread-local error string.
    Err(unsafe { std::ffi::CStr::from_ptr(SDL_GetError()) }
        .to_string_lossy()
        .into_owned())
}

#[cfg(not(feature = "gpu"))]
fn gpu_init_video() -> Result<(), String> {
    Err(gpu_unavailable())
}

#[cfg(not(feature = "gpu"))]
fn gpu_unavailable() -> String {
    "GPU video requires a build with F3RT_SDL=ON and F3RT_GPU=ON".to_owned()
}

#[cfg(feature = "gpu")]
fn new_gpu_reference(
    border: u32,
    visible_y: u32,
    visible_height: u32,
    playfield_tiles: &[u8],
    sprite_tiles: &[u8],
) -> Result<Box<GpuReference>, String> {
    gpu_init_video()?;
    let config = v::gpu::GpuVideoConfig {
        options: RVOptions { scale: 1, border },
        geometry: v::config::Geometry {
            visible_y,
            visible_height,
        },
        linear: false,
        vsync: false,
        interpolation: v::gpu::VideoInterpolation::Off,
        fields: v::gpu::InterpolationFields::None,
        rotation: 0,
    };
    // SAFETY: video is initialized above; a zero window requests an offscreen renderer.
    let inner = unsafe { v::gpu::GpuVideo::new(0, config, playfield_tiles, sprite_tiles, None) }?;
    Ok(Box::new(GpuReference { inner }))
}

#[cfg(not(feature = "gpu"))]
fn new_gpu_reference(
    _border: u32,
    _visible_y: u32,
    _visible_height: u32,
    _playfield_tiles: &[u8],
    _sprite_tiles: &[u8],
) -> Result<Box<GpuReference>, String> {
    Err(gpu_unavailable())
}

impl GpuReference {
    #[cfg(feature = "gpu")]
    fn render(&mut self, scene: &SceneSnapshot, output: &mut [u32]) -> Result<(), String> {
        self.inner
            .render(&scene.inner, output, &v::gpu::RenderRequest::default())
    }

    #[cfg(not(feature = "gpu"))]
    fn render(&mut self, _scene: &SceneSnapshot, _output: &mut [u32]) -> Result<(), String> {
        gpu_init_video()
    }
}
