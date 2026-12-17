use f3rt_fdp::{GraphicsAssets, Video, VideoConfig, VideoLine};
use f3rt_video::game::{SceneLayer, SceneRow};
use sha2::{Digest, Sha256};

fn put(bytes: &mut [u8], offset: usize, value: usize) {
    bytes[offset..offset + 2].copy_from_slice(&(value as u16).to_be_bytes());
}

fn populate_maps(graphics: &mut [u8], flipped: bool) {
    for map in 0..8 {
        for cell in 0..1024 {
            let base = 0x10000 + map * 0x1000 + cell * 4;
            put(graphics, base, cell * 37 + map * 91);
            put(graphics, base + 2, (cell + map * 3) % 5);
        }
    }
    for cell in 0..4096 {
        put(graphics, 0x1c000 + cell * 2, cell * 13 + 7);
    }
    graphics[0x20000..0x21000].fill(0xff);
    for y in 0..256 {
        let mut latch = |section: usize, sub: usize, value| {
            put(
                graphics,
                0x24800 + section * 0x1000 + sub * 0x200 + y * 2,
                value,
            );
        };
        latch(
            0,
            2,
            (usize::from(flipped) << 10) | ((y * 3 + 17) & 511) | ((y & 3) << 12),
        );
        latch(0, 3, ((y & 3) << 13) | ((y * 5) & 511));
        latch(2, 0, 0x6000 | ((y & 3) << 9) | ((y % 4) << 6));
        latch(2, 1, y * 0x1234 + 0x4321);
        latch(2, 2, 0x6000 | (y % 9) | ((y & 3) << 4) | ((y & 3) << 8));
        latch(2, 3, (y * 7 + 3) % 32);
        latch(3, 0, y * 5);
        latch(
            3,
            1,
            0x2000 | (y % 4) | (((y / 4) & 3) << 14) | ((y & 1) << 12),
        );
        latch(3, 2, ((y * 11) & 1023) | ((y & 3) << 12));
        latch(
            3,
            3,
            ((y * 3) & 15) | (((y + 1) & 15) << 4) | (((y + 2) & 15) << 8) | (((y + 3) & 15) << 12),
        );
        for i in 0..4 {
            latch(1, i, y * 17 + i * 0x41);
            latch(4, i, ((y * 5 + i * 3) & 255) | (((y + i) & 127) << 8));
            latch(5, i, (y + i) % 16);
            latch(6, i, y * 19 + i * 23);
            latch(
                7,
                i,
                0x2000 | (i + 1) | ((y & 3) << 4) | ((y & 1) << 12) | ((y & 3) << 14),
            );
        }
    }
}

fn active_sprites(flipped: bool) -> Vec<u8> {
    let mut ram = vec![0; 0x10000];
    if flipped {
        put(&mut ram, 6, 0x8000);
        put(&mut ram, 10, 0x2002);
    }
    let first = usize::from(flipped);
    for i in 0..24 {
        let base = (first + i) * 16;
        put(&mut ram, base, 1 + i % 5);
        put(&mut ram, base + 2, ((i % 3) << 8) | ((i * 7) & 255));
        put(&mut ram, base + 4, 46 + (i * 13) % 300);
        put(&mut ram, base + 6, 24 + (i * 9) % 200);
        put(
            &mut ram,
            base + 8,
            ((i % 4) << 6) | 0x0800 | ((i * 11) & 255),
        );
    }
    let end = first + 24;
    put(&mut ram, end * 16 + 12, 0x8000 | end);
    ram
}

fn layer(hash: &mut Sha256, layer: &SceneLayer) {
    hash.update([
        layer.priority,
        layer.blend_mode,
        layer.clip_enabled,
        layer.clip_inverted,
        layer.clip_inverse as u8,
        layer.enabled as u8,
        layer.blend_select as u8,
        layer.mosaic as u8,
    ]);
}

fn scene(hash: &mut Sha256, row: &SceneRow) {
    for pf in &row.playfields {
        layer(hash, &pf.layer);
        for value in [pf.source_x, pf.source_y, pf.x_step, pf.y_step] {
            hash.update(value.to_le_bytes());
        }
        hash.update([pf.y_fraction]);
        hash.update(pf.palette_add.to_le_bytes());
    }
    for sprite in &row.sprites {
        layer(hash, sprite);
    }
    layer(hash, &row.text);
    for clip in &row.clips {
        hash.update(clip.left.to_le_bytes());
        hash.update(clip.right.to_le_bytes());
    }
    hash.update(row.blend);
    hash.update(row.background.to_le_bytes());
    hash.update(row.text_x.to_le_bytes());
    hash.update(row.text_y.to_le_bytes());
    hash.update([row.mosaic_period, row.bitmap as u8]);
}

fn line(hash: &mut Sha256, line: VideoLine<'_>) {
    for pen in line.palette {
        hash.update(pen.to_le_bytes());
    }
    hash.update(line.flags);
}

// SHA-256 of the original C++ FDP's little-endian pixels, snapshot, restored pixels,
// packed scanlines, inspection lines and sprite plane for each synthetic board.
fn compare(config: VideoConfig, flipped: bool, expected: &str) {
    let mut seed: u32 = if flipped { 0x12345678 } else { 0x9e3779b9 };
    let mut random = |size| -> Vec<u8> {
        (0..size)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                seed as u8
            })
            .collect()
    };
    let palette = random(0x8000);
    let mut graphics = random(0x40000);
    let control = random(0x20);
    populate_maps(&mut graphics, flipped);
    let sprites = random(5 * 128);
    let tiles = random(3 * 128);
    let mut assets = GraphicsAssets::default();
    assert!(assets.load_roms(&sprites, &random(5 * 64), &tiles, &random(3 * 64)));
    let mut hash = Sha256::new();
    let mut video = Video::new(config);
    video.enable_scene_inspection(true);
    video.reset();
    video.set_active_spriteram(&assets, &active_sprites(flipped));
    let mut pixels = vec![0xdead_beef; 320 * config.visible_height as usize];
    video.render_frame(&assets, &palette, &graphics, &control, &mut pixels);
    for pixel in &pixels {
        hash.update(pixel.to_le_bytes());
    }
    let mut state = vec![0; video.state_size()];
    video.save_state(&assets, &mut state).unwrap();
    hash.update(&state);
    let mut restored = Video::new(config);
    restored.enable_scene_inspection(true);
    restored.load_state(&state).unwrap();
    pixels.fill(0);
    restored.render_frame(&assets, &palette, &graphics, &control, &mut pixels);
    for pixel in pixels {
        hash.update(pixel.to_le_bytes());
    }
    for y in 0..256 {
        scene(&mut hash, video.inspect_scene_row(y));
    }
    line(
        &mut hash,
        video.inspect_playfield_line(&assets, 0, 100, &graphics),
    );
    video.prepare_text_inspection(&graphics);
    line(&mut hash, video.inspect_text_line(100, &graphics));
    for pen in video.sprite_plane(&assets) {
        hash.update(pen.to_le_bytes());
    }
    assert_eq!(format!("{:x}", hash.finalize()), expected);
}

#[test]
fn default_geometry() {
    compare(
        VideoConfig::default(),
        false,
        "2982625f2898907171163fc2823d1d819223a94be58016d2e4ad8d360c17bf5f",
    );
}

#[test]
fn flipped_lag_two() {
    compare(
        VideoConfig {
            rotation: 90,
            sprite_lag: 2,
            visible_y: 31,
            visible_height: 224,
            ..Default::default()
        },
        true,
        "0633a741e1169418573e2f29e07461fa46a8d8535f893b22c5ea7ea5be2ea50c",
    );
}

#[test]
fn standard_layout() {
    compare(
        VideoConfig {
            sprite_lag: 0,
            visible_y: 0,
            visible_height: 256,
            extend: false,
            ..Default::default()
        },
        false,
        "d1009f8317ad0060376677f26aeb7bc5e123dd1aa2b77b0179a68fce89ff533e",
    );
}

#[test]
fn extended_alt_maps() {
    compare(
        VideoConfig {
            extended_alt_maps: true,
            ..Default::default()
        },
        false,
        "96eccfa253dbd37339f6709f6745e3a44ae3a33f8b61771de569bea352094fc9",
    );
}
