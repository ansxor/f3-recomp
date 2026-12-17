use f3rt_video::game::indexed_compositor::{
    IndexedLayout, IndexedOutput, IndexedPalette, IndexedScratch, IndexedTiles, RowExecution,
    TileRowTable,
};
use f3rt_video::game::lines::GameLines;
use f3rt_video::game::tiles::{FullResolutionAltMaps, GameTiles};
use f3rt_video::game::{SceneClip, SceneLayer, SceneSnapshot, VideoRam};
use f3rt_video::{PixelFormat, SpriteList, VideoConfig};
use proptest::prelude::*;
use proptest::test_runner::TestCaseResult;

#[derive(Clone, Copy, Debug)]
enum Edit {
    Decode(u8),
    Fill(u32),
    Write(usize, u32),
    Keep,
}

fn edit() -> impl Strategy<Value = Edit> {
    let cell = prop_oneof![
        Just(0),
        Just(1),
        Just(0xff00),
        any::<u32>(),
        any::<u32>().prop_map(|n| n & 0xffff_0000),
    ];
    prop_oneof![
        2 => (0u8..=1).prop_map(Edit::Decode),
        3 => cell.clone().prop_map(Edit::Fill),
        4 => (0..64usize, cell).prop_map(|(i, value)| Edit::Write(i, value)),
        1 => Just(Edit::Keep),
    ]
}

fn vram(byte: u8) -> VideoRam<'static> {
    static GRAPHICS: [[u8; 0x40000]; 2] = [[0; 0x40000], [1; 0x40000]];
    VideoRam::new(&GRAPHICS[byte as usize], &[0; 32], 0)
}

fn pixel_format() -> impl Strategy<Value = PixelFormat> {
    prop_oneof![Just(PixelFormat::Argb8888), Just(PixelFormat::Rgba8888)]
}

#[derive(Debug)]
struct Frame {
    edit: Edit,
    border: u32,
    scroll: i16,
    clip: Option<(i16, i16, bool)>,
    weight: u8,
    palette_15bit: bool,
    format: PixelFormat,
    color: u32,
}

fn frame() -> impl Strategy<Value = Frame> {
    (
        edit(),
        prop_oneof![Just(0), Just(160), 1u32..160],
        0i16..512,
        prop::option::of((-114i16..526, -114i16..526, any::<bool>())),
        prop_oneof![Just(8), 1u8..8],
        any::<bool>(),
        pixel_format(),
        0u32..=0xff_ffff,
    )
        .prop_map(
            |(edit, border, scroll, clip, weight, palette_15bit, format, color)| Frame {
                edit,
                border,
                scroll,
                clip,
                weight,
                palette_15bit,
                format,
                color,
            },
        )
}

fn packed_color(raw: u32, format: PixelFormat, palette_15bit: bool, weight: u8) -> u32 {
    let [_, r, g, b] = raw.to_be_bytes();
    let rgb = if palette_15bit {
        [
            (g & 0xf0) | (b & 8),
            (g << 4) | ((b & 4) << 1),
            (b & 0xf0) | ((b & 2) << 2),
        ]
    } else {
        [r, g, b]
    };
    let [r, g, b] = rgb.map(|v| (u16::from(v) * u16::from(weight) / 8) as u8);
    u32::from_be_bytes(match format {
        PixelFormat::Argb8888 => [255, r, g, b],
        PixelFormat::Rgba8888 => [r, g, b, 255],
    })
}

fn check_text(source_y: usize, flipped: bool, frames: &[Frame]) -> TestCaseResult {
    let video = VideoConfig {
        visible_height: 1,
        ..VideoConfig::default()
    };
    let mut scene = SceneSnapshot::new(&video);
    scene.fallback = false;
    scene.flipped = flipped;
    let y = if flipped { 511 - source_y } else { source_y };
    let start = y / 8 * 64;
    let mut scratch = IndexedScratch::new();
    let tiles = TileRowTable::default();
    for (i, color) in scene.colors.iter_mut().enumerate() {
        *color = (i as u32).wrapping_mul(0x007b_5d39) & 0xff_ffff;
    }
    let mut pixels = [0u32; 643];
    for (step, frame) in frames.iter().enumerate() {
        match frame.edit {
            Edit::Decode(byte) => scene.text.decode(&vram(byte)),
            Edit::Fill(word) => scene.text.map_mut()[start..start + 64].fill(word as u16),
            Edit::Write(i, word) => scene.text.map_mut()[start + i] = word as u16,
            Edit::Keep => (),
        }
        if step == 0 || matches!(frame.edit, Edit::Decode(_)) {
            let (rows, _) = scene.text.glyphs_mut().as_chunks_mut::<4>();
            for (i, row) in rows.iter_mut().enumerate() {
                let pens = (0..8).fold(0u32, |v, x| {
                    v | ((((i / 8 + x + 3 * (i % 8)) % 16) as u32) << (4 * x))
                });
                *row = pens.to_be_bytes();
            }
        }
        let row = &mut scene.rows[video.visible_y as usize];
        row.text = SceneLayer {
            enabled: true,
            priority: 1,
            clip_inverse: true,
            ..SceneLayer::default()
        };
        if let Some((a, b, invert)) = frame.clip {
            row.text.clip_enabled = 1;
            row.text.clip_inverted = 1;
            row.text.clip_inverse = invert;
            row.clips[0] = SceneClip {
                left: a.min(b),
                right: a.max(b),
            };
        }
        row.text_x = frame.scroll;
        row.text_y = source_y as i16;
        row.blend = [frame.weight, 0, 0, 0];
        row.background = 8191;
        row.palette_15bit = frame.palette_15bit;
        scene.colors[8191] = frame.color;
        let width = 320 + 2 * frame.border as usize;
        pixels.fill(0xdead_beef);
        scene
            .compose(
                IndexedOutput {
                    pixels: &mut pixels,
                    layout: IndexedLayout {
                        stride: width + 3,
                        format: frame.format,
                    },
                },
                frame.border,
                IndexedTiles {
                    playfield_rows: &tiles,
                    playfield_pixels: &[],
                    sprite_pixels: &[],
                },
                &mut scratch,
                SpriteList::Presented,
                RowExecution::default(),
            )
            .unwrap();
        let cells = &scene.text.map()[start..start + 64];
        let used = cells.iter().any(|w| w & 255 != 0);
        let background = packed_color(frame.color, frame.format, frame.palette_15bit, 8);
        for (x, &actual) in pixels[..width].iter().enumerate() {
            let native_x = x as i16 - frame.border as i16;
            let visible = frame.clip.is_none_or(|(a, b, invert)| {
                (a.min(b)..a.max(b)).contains(&(native_x + 46)) ^ invert
            });
            let u = (frame.scroll + native_x).rem_euclid(512) as usize;
            let u = if flipped { 511 - u } else { u };
            let cell = cells[u / 8] as usize;
            let tx = if cell & 0x100 != 0 { 7 - u % 8 } else { u % 8 };
            let ty = if cell & 0x8000 != 0 { 7 - y % 8 } else { y % 8 };
            let pen = ((cell & 255) + tx + 3 * ty) % 16;
            let expected = if used && visible && pen != 0 {
                packed_color(
                    scene.colors[(cell >> 9 & 63) * 16 + pen],
                    frame.format,
                    frame.palette_15bit,
                    frame.weight,
                )
            } else {
                background
            };
            prop_assert_eq!(
                actual,
                expected,
                "frame {}, x {}, cell {:#06x}",
                step,
                x,
                cell
            );
        }
        prop_assert_eq!(&pixels[width..width + 3], &[0xdead_beef; 3]);
    }
    Ok(())
}

fn palette_index() -> impl Strategy<Value = usize> {
    prop_oneof![
        4 => prop::sample::select(vec![0, 1, 62, 63, 64, 65, 8127, 8128, 8191]),
        1 => 0usize..8192,
    ]
}

#[test]
fn alternate_offsets_follow_edits_and_resets_with_the_same_rom() {
    let video = VideoConfig {
        extended_alt_maps: true,
        full_resolution_alt_maps: true,
        ..VideoConfig::default()
    };
    let mut tiles = GameTiles::new(&video);
    let mut maps = FullResolutionAltMaps::new(&video);
    let mut rom = [1; 3 * 256];
    rom[2 * 256..].fill(2);
    let last = tiles.cells_per_map() - 1;
    for _ in 0..2 {
        maps.update(&tiles, &rom);
        assert_eq!(maps.offset(2, 31, 31), -1);
        for (tile, expected) in [(1, 0), (2, -1), (1, 0)] {
            tiles.cells_mut(4)[last] = tile;
            maps.update(&tiles, &rom);
            assert_eq!(maps.offset(2, 31, 31), expected);
        }
        maps.reset();
        maps.update(&tiles, &rom);
        assert_eq!(maps.offset(2, 31, 31), 0);
        tiles.reset();
        maps.update(&tiles, &rom);
        assert_eq!(maps.offset(2, 31, 31), -1);
    }
}

proptest! {
    #[test]
    fn incremental_palette_matches_current_words_and_wrap_guard(
        frames in prop::collection::vec((palette_index(), 0u32..=0xff_ffff, pixel_format(), any::<bool>()), 1..16),
    ) {
        let mut cache = IndexedPalette::new();
        let mut raw = [0u32; 8192];
        cache.build(&raw, frames[0].2, true);
        for (step, &(index, color, format, need_15bit)) in frames.iter().enumerate() {
            raw[index] = color;
            cache.build(&raw, format, need_15bit);
            for &(i, _, _, _) in &frames[..=step] {
                prop_assert_eq!(cache.colors[i], packed_color(raw[i], format, false, 8), "frame {}, entry {}", step, i);
                if need_15bit {
                    prop_assert_eq!(cache.colors15[i], packed_color(raw[i], format, true, 8), "frame {}, entry {}", step, i);
                }
            }
            for (i, &word) in raw[..64].iter().enumerate() {
                prop_assert_eq!(cache.colors[8192 + i], packed_color(word, format, false, 8));
                if need_15bit {
                    prop_assert_eq!(cache.colors15[8192 + i], packed_color(word, format, true, 8));
                }
            }
        }
        let format = frames.last().unwrap().2;
        cache.build(&raw, format, true);
        for i in 0..8256 {
            prop_assert_eq!(cache.colors15[i], packed_color(raw[i % 8192], format, true, 8), "entry {}", i);
        }
    }

    #[test]
    fn indexed_text_matches_scalar_scanout(
        source_y in 0usize..512,
        flipped in any::<bool>(),
        frames in prop::collection::vec(frame(), 1..9),
    ) {
        check_text(source_y, flipped, &frames)?;
    }

    #[test]
    fn playfield_culls_match_current_map(
        extend in any::<bool>(),
        flipped in any::<bool>(),
        layer in 0usize..4,
        scanline in 0usize..256,
        edits in prop::collection::vec(edit(), 1..24),
    ) {
        let video = VideoConfig { extend, ..VideoConfig::default() };
        let mut tiles = GameTiles::new(&video);
        let mut maps = FullResolutionAltMaps::new(&video);
        let mut lines = GameLines::new(&video);
        lines.prepare(flipped);
        let source_y = lines.row(scanline).playfields[layer].source_y as usize;
        let y = if flipped { 511 - source_y } else { source_y };
        let columns = tiles.columns();
        let start = y / 16 * columns;
        for (step, edit) in edits.into_iter().enumerate() {
            match edit {
                Edit::Decode(byte) => tiles.decode(&vram(byte)),
                Edit::Fill(word) => tiles.cells_mut(layer)[start..start + columns].fill(word),
                Edit::Write(i, word) => tiles.cells_mut(layer)[start + i % columns] = word,
                Edit::Keep => (),
            }
            lines.resolve_scene(flipped, &tiles, &mut maps, &[]);
            let empty = tiles.cells(layer)[start..start + columns].iter().all(|word| word & 0xffff == 0);
            prop_assert_eq!(lines.row(scanline).playfields[layer].empty_row, empty, "edit {}", step);
        }
    }
}
