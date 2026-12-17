// Ported assertions from `runtime/tests/video.cpp` (now `tools/tests/video.cpp`),
// original test copyright f3rt authors, license BSD-3-Clause.

use f3rt_fdp::{Video, VideoConfig};
use f3rt_video::GraphicsAssets;

const LINE_LATCH_TABLE: usize = 0x20400;
const LINE_MODE_TABLE: usize = 0x26400;
const LINE_BACKGROUND_TABLE: usize = 0x26600;
const LINE_MODE_ALT_TABLE: usize = 0x26c00;
const LINE_SELECT_TABLE: usize = 0x26200;
const LINE_TABLE_20800: usize = 0x20800;
const LINE_TABLE_28600: usize = 0x28600;
const PF_ROW_TABLE_24000: usize = 0x24000;
const PF_ROW_TABLE_24400: usize = 0x24400;
const PF_ROW_TABLE_24600: usize = 0x24600;
const PF_ROW_STRIDE: usize = 0x200;
const PF_SELECT_TABLE: usize = 0x20e00;
const PF_ALT_ENABLE_0: usize = 0x2b400;
const PF_ALT_ENABLE_1: usize = 0x2b600;
const PF_MAP_STRIDE: usize = 0x1000;
const PF_EXT_MAP_STRIDE: usize = 0x2000;
const PF_MAP2_BASE: usize = 0x10000 + 2 * PF_MAP_STRIDE;
const PF_EXT_ALT_BASE: usize = 0x1a000;
const OFFS_PLAYFIELDS: usize = 0x10000;
const OFFS_LINERAM: usize = 0x20000;

fn cfg(
    rotation: u32,
    sprite_lag: u32,
    visible_y: u32,
    visible_height: u32,
    extend: bool,
) -> VideoConfig {
    VideoConfig {
        rotation,
        sprite_lag,
        visible_y,
        visible_height,
        extend,
        extended_alt_maps: false,
        full_resolution_alt_maps: false,
    }
}

fn set_word(bytes: &mut [u8], at: usize, value: u16) {
    bytes[at] = (value >> 8) as u8;
    bytes[at + 1] = value as u8;
}

fn set_color(bytes: &mut [u8], at: usize, value: u32) {
    bytes[at..at + 4].copy_from_slice(&value.to_be_bytes());
}

fn assets(sprites: &[u8], tiles: &[u8]) -> GraphicsAssets {
    let mut loaded = GraphicsAssets::default();
    assert!(loaded.load_roms(sprites, &[], tiles, &[]));
    loaded
}

#[test]
fn config_validation_matches_load_roms_guards() {
    assert!(Video::valid_config(&cfg(0, 0, 0, 256, true)));
    assert!(Video::valid_config(&cfg(90, 2, 31, 224, true)));
    assert!(!Video::valid_config(&cfg(0, 3, 0, 256, true)));
    assert!(!Video::valid_config(&cfg(0, 0, 0, 0, true)));
    assert!(!Video::valid_config(&cfg(0, 0, 256, 1, true)));
    assert!(!Video::valid_config(&cfg(0, 0, 200, 57, true)));
    assert!(Video::valid_config(&cfg(0, 0, 200, 56, true)));
}

#[test]
fn rom_plane_loading_4bpp_and_custom_visible_scanline() {
    let sprites = vec![0x21u8; 256];
    let tiles = vec![0x43u8; 128];
    let assets = assets(&sprites, &tiles);
    assert_eq!(&assets.sprite_tiles()[256..258], &[1, 2]);
    assert_eq!(&assets.playfield_tiles()[0..2], &[3, 4]);

    let config = cfg(90, 2, 31, 224, true);
    let mut video = Video::new(config);
    let mut palette = vec![0u8; 0x8000];
    let mut graphics = vec![0u8; 0x40000];
    let control = vec![0u8; 0x20];
    let mut pixels = vec![0u32; 320 * 224];
    set_color(&mut palette, 4, 0x0011_2233);
    set_color(&mut palette, 8, 0x0044_5566);
    set_word(&mut graphics, LINE_LATCH_TABLE + 31 * 2, 12);
    set_word(&mut graphics, LINE_BACKGROUND_TABLE + 31 * 2, 1);
    set_word(&mut graphics, LINE_MODE_TABLE + 31 * 2, 0x6000);
    set_word(&mut graphics, LINE_LATCH_TABLE + 32 * 2, 8);
    set_word(&mut graphics, LINE_BACKGROUND_TABLE + 32 * 2, 2);
    set_word(&mut graphics, 0, 1);
    set_word(&mut graphics, 4, 46);
    set_word(&mut graphics, 6, 31);
    set_word(&mut graphics, 8, 1);
    set_word(&mut graphics, 16 + 12, 0x8001);
    video.render_frame(&assets, &palette, &graphics, &control, &mut pixels);
    assert_eq!(pixels[0], 0xff11_2233);
    assert_eq!(pixels[320], 0xff44_5566);
}

#[test]
fn sprite_lag_and_delayed_position_snapshot() {
    let sprites = vec![0x21u8; 256];
    let tiles = vec![0x43u8; 128];
    let assets = assets(&sprites, &tiles);
    let config = cfg(90, 2, 31, 224, true);
    let mut video = Video::new(config);
    let palette = vec![0u8; 0x8000];
    let mut graphics = vec![0u8; 0x40000];
    let control = vec![0u8; 0x20];
    let mut pixels = vec![0u32; 320 * 224];
    set_word(&mut graphics, 0, 1);
    set_word(&mut graphics, 4, 46);
    set_word(&mut graphics, 6, 31);
    set_word(&mut graphics, 8, 1);
    set_word(&mut graphics, 16 + 12, 0x8001);
    video.render_frame(&assets, &palette, &graphics, &control, &mut pixels);
    assert_eq!(video.sprite_plane(&assets)[31 * 432 + 46], 0);

    let mut snapshot = vec![0u8; video.state_size()];
    video.save_state(&assets, &mut snapshot).unwrap();
    set_word(&mut graphics, 4, 50);
    video.render_frame(&assets, &palette, &graphics, &control, &mut pixels);
    assert_eq!(video.sprite_plane(&assets)[31 * 432 + 46], 0x1011);
    assert_eq!(video.sprite_plane(&assets)[31 * 432 + 50], 0x1011);
    video.render_frame(&assets, &palette, &graphics, &control, &mut pixels);
    assert_eq!(video.sprite_plane(&assets)[31 * 432 + 46], 0);
    assert_eq!(video.sprite_plane(&assets)[31 * 432 + 50], 0x1011);
    video.load_state(&snapshot).unwrap();
    video.render_frame(&assets, &palette, &graphics, &control, &mut pixels);
    assert_eq!(video.sprite_plane(&assets)[31 * 432 + 46], 0x1011);
}

struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 ^ (self.0 >> 29)
    }
}

#[test]
fn vblank_deferred_sprite_draw_matches_immediate() {
    let mut rng = Lcg(5);
    let mut sprites = vec![0u8; 16 * 128];
    for byte in &mut sprites {
        *byte = if !rng.next().is_multiple_of(3) {
            rng.next() as u8
        } else {
            0
        };
    }
    let tiles = vec![0x43u8; 128];
    let assets = assets(&sprites, &tiles);
    let config = cfg(0, 1, 31, 224, true);
    let mut deferred = Video::new(config);
    let mut immediate = Video::new(config);
    let mut palette = vec![0u8; 0x8000];
    for byte in &mut palette {
        *byte = rng.next() as u8;
    }
    let mut graphics = vec![0u8; 0x40000];
    let control = vec![0u8; 0x20];
    let mut deferred_pixels = vec![0u32; 320 * 224];
    let mut immediate_pixels = vec![0u32; 320 * 224];
    let state_of = |video: &mut Video| {
        let mut state = vec![0u8; video.state_size()];
        video.save_state(&assets, &mut state).unwrap();
        state
    };
    for frame in 0..80u32 {
        graphics[..0x10000].fill(0);
        let count = 12 + (rng.next() % 30) as usize;
        let trails = rng.next() % 10 < 3;
        for i in 0..count {
            let entry = i * 16;
            set_word(&mut graphics, entry, (1 + rng.next() % 15) as u16);
            set_word(&mut graphics, entry + 4, (46 + rng.next() % 300) as u16);
            set_word(
                &mut graphics,
                entry + 6,
                ((31 + rng.next() % 200) as u16) | if i == 0 { 0x8000 } else { 0 },
            );
            set_word(&mut graphics, entry + 8, (rng.next() & 0xff) as u16);
            if i == 0 {
                set_word(
                    &mut graphics,
                    entry + 10,
                    if trails { 0x0002 } else { 0x0000 },
                );
            }
        }
        deferred.vblank(&assets, &graphics);
        immediate.set_active_spriteram(&assets, &graphics[..0x10000]);
        if frame % 5 == 1 {
            assert_eq!(
                deferred.sprite_plane(&assets),
                immediate.sprite_plane(&assets),
                "frame {frame}: plane"
            );
        }
        if frame % 7 == 3 {
            assert_eq!(
                state_of(&mut deferred),
                state_of(&mut immediate),
                "frame {frame}: state"
            );
        }
        if frame % 11 == 5 {
            deferred.render_frame(&assets, &palette, &graphics, &control, &mut deferred_pixels);
            immediate.render_frame(
                &assets,
                &palette,
                &graphics,
                &control,
                &mut immediate_pixels,
            );
            assert_eq!(deferred_pixels, immediate_pixels, "frame {frame}: pixels");
            assert_eq!(
                deferred.sprite_plane(&assets),
                immediate.sprite_plane(&assets),
                "frame {frame}: plane after render"
            );
        }
    }
    assert_eq!(state_of(&mut deferred), state_of(&mut immediate));
}

#[test]
fn custom_geometry_and_fda_palette_blur() {
    let sprites = vec![0x21u8; 256];
    let tiles = vec![0x43u8; 128];
    let assets = assets(&sprites, &tiles);
    let mut video = Video::new(cfg(0, 1, 32, 224, true));
    video.reset();
    let mut graphics = vec![0u8; 0x40000];
    let mut palette = vec![0u8; 0x8000];
    let control = vec![0u8; 0x20];
    let mut pixels = vec![0u32; 320 * 224];
    set_color(&mut palette, 0, 0x00ab_cdee);
    set_color(&mut palette, 4, 0x0000_abc8);
    set_color(&mut palette, 8, 0x0000_abc4);
    set_color(&mut palette, 12, 0x0000_abc2);
    set_color(&mut palette, 16, 0x0000_fffe);
    set_color(&mut palette, 20, 0x00ab_cdef);

    let line = |graphics: &mut [u8], y: usize, latch: u16, mode: u16, background: u16| {
        set_word(graphics, LINE_LATCH_TABLE + y * 2, latch);
        set_word(graphics, LINE_MODE_TABLE + y * 2, mode);
        set_word(graphics, LINE_BACKGROUND_TABLE + y * 2, background);
    };
    line(&mut graphics, 32, 12, 0x2000, 1);
    line(&mut graphics, 33, 8, 0x6000, 2);
    line(&mut graphics, 34, 12, 0x6000, 3);
    line(&mut graphics, 35, 0x48, 0x6000, 4);
    set_word(&mut graphics, LINE_MODE_ALT_TABLE + 35 * 2, 0x2000);
    line(&mut graphics, 36, 8, 0, 0);
    line(&mut graphics, 37, 8, 0, 5);
    line(&mut graphics, 38, 12, 0, 1);
    video.render_frame(&assets, &palette, &graphics, &control, &mut pixels);
    assert_eq!(pixels[0], 0xffa8_b0c0);
    assert_eq!(pixels[320], 0xffa0_b8c0);
    assert_eq!(pixels[640], 0xff00_abc2);
    assert_eq!(pixels[960], 0xfff8_f8f8);
    assert_eq!(pixels[1280], 0xffc8_d8e8);
    assert_eq!(pixels[1600], 0xffc8_d8e8);
    assert_eq!(pixels[1920], 0xff54_5860);
    assert_eq!(pixels[1921], 0xffa8_b0c0);
}

#[test]
fn fdp_geometry_and_non_power_of_two_assets() {
    let mut sprites = vec![0u8; 3 * 128];
    let mut tiles = vec![0u8; 5 * 128];
    for tile in 0..3 {
        sprites[tile * 128..(tile + 1) * 128].fill(((tile + 1) * 0x11) as u8);
    }
    for tile in 0..5 {
        tiles[tile * 128..(tile + 1) * 128].fill(((tile + 1) * 0x11) as u8);
    }
    let assets = assets(&sprites, &tiles);
    let mut config = cfg(0, 0, 0, 256, false);
    let mut video = Video::new(config);
    let mut graphics = vec![0u8; 0x40000];
    let mut palette = vec![0u8; 0x8000];
    let mut control = vec![0u8; 0x20];
    let mut pixels = vec![0xdead_beefu32; 320 * 256 + 1];
    for map in 0..8 {
        for cell in 0..1024 {
            set_word(
                &mut graphics,
                OFFS_PLAYFIELDS + map * PF_MAP_STRIDE + cell * 4 + 2,
                (map + 5) as u16,
            );
        }
    }
    let line = video.inspect_playfield_line(&assets, 4, 511, &graphics);
    assert_eq!(line.palette.len(), 512);
    assert_eq!(line.palette[0], 5);
    assert_eq!(line.palette[511], 5);
    let line = video.inspect_playfield_line(&assets, 7, 0, &graphics);
    assert_eq!(line.palette[0], 3);

    for cell in 0..1024 {
        set_word(&mut graphics, PF_MAP2_BASE + cell * 4 + 2, 0);
    }
    for y in 0..3 {
        set_word(&mut graphics, OFFS_LINERAM + y * 2, 4);
        set_word(
            &mut graphics,
            PF_ROW_TABLE_24400 + y * 2,
            if y == 1 { 0x200 } else { 0 },
        );
    }
    set_word(&mut graphics, LINE_LATCH_TABLE, 6);
    set_word(&mut graphics, LINE_SELECT_TABLE, 0xff00);
    set_word(&mut graphics, LINE_MODE_TABLE, 0x6000);
    set_word(&mut graphics, PF_SELECT_TABLE, 4);
    set_word(&mut graphics, PF_ALT_ENABLE_0, 0x3001);
    palette[5 * 4 + 1] = 0x12;
    palette[5 * 4 + 2] = 0x34;
    palette[5 * 4 + 3] = 0x56;
    video.render_frame(&assets, &palette, &graphics, &control, &mut pixels);
    assert_eq!(pixels[0], 0xff00_0000);
    assert_eq!(pixels[320], 0xff12_3456);
    assert_eq!(pixels[640], 0xff00_0000);
    assert_eq!(pixels[320 * 256], 0xdead_beef);

    set_word(&mut graphics, PF_SELECT_TABLE, 12);
    set_word(&mut graphics, PF_ALT_ENABLE_0, 0);
    set_word(&mut graphics, PF_ALT_ENABLE_1, 0x3001);
    set_word(&mut graphics, OFFS_LINERAM, 8);
    set_word(&mut graphics, PF_ROW_TABLE_24600, 0x200);
    palette[4 + 1] = 0x65;
    palette[4 + 2] = 0x43;
    palette[4 + 3] = 0x21;
    video.render_frame(&assets, &palette, &graphics, &control, &mut pixels);
    assert_eq!(pixels[0], 0xff65_4321);

    graphics.fill(0);
    set_word(&mut graphics, 0, 5);
    set_word(&mut graphics, 4, 46);
    set_word(&mut graphics, 6, 0);
    set_word(&mut graphics, 16 + 12, 0x8001);
    video.render_frame(&assets, &palette, &graphics, &control, &mut pixels);
    assert_eq!(video.sprite_plane(&assets)[46], 0x1003);

    config = cfg(0, 0, 255, 1, false);
    video.set_config(config);
    video.reset();
    graphics.fill(0);
    palette.fill(0);
    control.fill(0);
    set_word(&mut graphics, 0, 4);
    set_word(&mut graphics, 4, 365);
    set_word(&mut graphics, 6, 255);
    set_word(&mut graphics, 16 + 12, 0x8001);
    pixels = vec![0xdead_beef; 321];
    video.render_frame(&assets, &palette, &graphics, &control, &mut pixels);
    assert_eq!(video.sprite_plane(&assets)[255 * 432 + 365], 0x1002);
    assert_eq!(video.sprite_plane(&assets)[254 * 432 + 365], 0);
    assert_eq!(pixels[320], 0xdead_beef);

    config = cfg(0, 0, 24, 232, true);
    video.set_config(config);
    graphics.fill(0);
    set_word(&mut graphics, OFFS_PLAYFIELDS + 63 * 4 + 2, 9);
    set_word(&mut graphics, OFFS_PLAYFIELDS + 64 * 4 + 2, 7);
    let line = video.inspect_playfield_line(&assets, 0, 0, &graphics);
    assert_eq!(line.palette.len(), 1024);
    assert_eq!(line.palette[1008], 5);
    let line = video.inspect_playfield_line(&assets, 0, 16, &graphics);
    assert_eq!(line.palette[0], 3);
    assert!(!config.extended_alt_maps);
    assert!(
        video
            .inspect_playfield_line(&assets, 4, 0, &graphics)
            .palette
            .is_empty()
    );

    config = VideoConfig {
        extended_alt_maps: true,
        ..cfg(0, 0, 0, 256, true)
    };
    video.set_config(config);
    pixels = vec![0xdead_beef; 320 * 256 + 1];
    graphics.fill(0);
    control.fill(0);
    palette.fill(0);
    for map in 4..6 {
        for cell in 0..2048 {
            set_word(
                &mut graphics,
                OFFS_PLAYFIELDS + map * PF_EXT_MAP_STRIDE + cell * 4 + 2,
                (map + 5) as u16,
            );
        }
    }
    set_word(&mut graphics, PF_EXT_ALT_BASE + 63 * 4 + 2, 7);
    set_word(&mut graphics, PF_EXT_ALT_BASE + 64 * 4 + 2, 8);
    set_word(&mut graphics, PF_EXT_ALT_BASE + (31 * 64 + 63) * 4 + 2, 9);
    let line = video.inspect_playfield_line(&assets, 5, 0, &graphics);
    assert_eq!(line.palette.len(), 1024);
    assert_eq!(line.palette[0], 1);
    assert_eq!(line.palette[1008], 3);
    let line = video.inspect_playfield_line(&assets, 5, 16, &graphics);
    assert_eq!(line.palette[0], 4);
    let line = video.inspect_playfield_line(&assets, 5, 511, &graphics);
    assert_eq!(line.palette[1023], 5);
    assert!(
        video
            .inspect_playfield_line(&assets, 6, 0, &graphics)
            .palette
            .is_empty()
    );

    for pen in 1..=5 {
        palette[pen * 4 + 3] = (pen * 0x11) as u8;
    }
    for pf in 2..=3u32 {
        set_word(&mut graphics, PF_SELECT_TABLE, 1u16 << pf);
        set_word(
            &mut graphics,
            PF_ALT_ENABLE_0,
            if pf == 2 { 0x3001 } else { 0 },
        );
        set_word(
            &mut graphics,
            PF_ALT_ENABLE_1,
            if pf == 3 { 0x3001 } else { 0 },
        );
        for y in 0..4 {
            set_word(
                &mut graphics,
                OFFS_LINERAM + y * 2,
                if y == 2 { 0 } else { 1u16 << pf },
            );
            set_word(
                &mut graphics,
                PF_ROW_TABLE_24000 + pf as usize * PF_ROW_STRIDE + y * 2,
                if y == 1 { 0x200 } else { 0 },
            );
        }
        set_word(&mut graphics, LINE_LATCH_TABLE, 6);
        set_word(&mut graphics, LINE_SELECT_TABLE, 0xff00);
        set_word(&mut graphics, LINE_MODE_TABLE, 0x6000);
        video.set_config(config);
        video.render_frame(&assets, &palette, &graphics, &control, &mut pixels);
        let alternate = if pf == 2 { 0xff00_0055 } else { 0xff00_0011 };
        assert_eq!(pixels[0], 0xff00_0000);
        assert_eq!(pixels[320], alternate);
        assert_eq!(pixels[640], alternate);
        assert_eq!(pixels[960], 0xff00_0000);

        config.extended_alt_maps = false;
        video.set_config(config);
        video.render_frame(&assets, &palette, &graphics, &control, &mut pixels);
        assert_eq!(pixels[320], 0xff00_0000);

        config.extended_alt_maps = true;
    }

    video.set_config(config);
    set_word(&mut control, 6, ((1016 - 28) * 64) as u16);
    set_word(&mut control, 14, (-128i16) as u16);
    set_word(&mut graphics, LINE_TABLE_20800, 8);
    set_word(&mut graphics, LINE_TABLE_28600, 0);
    set_word(&mut graphics, OFFS_LINERAM, 8);
    set_word(&mut graphics, PF_ROW_TABLE_24600, 0x3ff);
    set_word(&mut graphics, OFFS_LINERAM + 2, 8);
    set_word(&mut graphics, PF_ROW_TABLE_24600 + 2, 0x200);
    video.render_frame(&assets, &palette, &graphics, &control, &mut pixels);
    assert_eq!(pixels[0], 0xff00_0055);
    assert_eq!(pixels[8], 0xff00_0011);
    assert_eq!(pixels[320], 0xff00_0033);
}

#[test]
fn color_15_bit_unpacking_invariant() {
    let sprites = vec![0x21u8; 256];
    let tiles = vec![0x43u8; 128];
    let assets = assets(&sprites, &tiles);
    let mut video = Video::new(cfg(0, 1, 32, 224, true));
    for color_word in [0u16, 0xffff, 0x1234, 0xfedc, 0x8421, 0x7bde] {
        let mut graphics = vec![0u8; 0x40000];
        let mut palette = vec![0u8; 0x8000];
        let control = vec![0u8; 0x20];
        let mut pixels = vec![0u32; 320 * 224];
        set_word(&mut graphics, LINE_LATCH_TABLE + 32 * 2, 12);
        set_word(&mut graphics, LINE_MODE_TABLE + 32 * 2, 0x2000);
        set_word(&mut graphics, LINE_BACKGROUND_TABLE + 32 * 2, 0);
        palette[2] = (color_word >> 8) as u8;
        palette[3] = color_word as u8;
        video.render_frame(&assets, &palette, &graphics, &control, &mut pixels);
        let expected_r =
            ((u32::from(color_word) >> 12) & 0xf) << 4 | ((u32::from(color_word) >> 3) & 1) << 3;
        let expected_g =
            ((u32::from(color_word) >> 8) & 0xf) << 4 | ((u32::from(color_word) >> 2) & 1) << 3;
        let expected_b =
            ((u32::from(color_word) >> 4) & 0xf) << 4 | ((u32::from(color_word) >> 1) & 1) << 3;
        let expected = 0xff00_0000 | (expected_r << 16) | (expected_g << 8) | expected_b;
        assert_eq!(pixels[0], expected, "color word {color_word:#06x}");
    }
}
