use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex};

use f3rt_fdp::Video;
use f3rt_machine::Machine;
use f3rt_machine::memory_map::{GRAPHICS_RAM_SIZE, PALETTE_RAM_SIZE};
use f3rt_video::config::NATIVE_WIDTH;
use f3rt_video::game::clip::clip_ranges;
use f3rt_video::game::indexed_compositor::{
    IndexedLayout, IndexedOutput, IndexedScratch, IndexedTiles, RowExecution, TileRowTable,
};
use f3rt_video::game::row_workers::compose_workers;
use f3rt_video::game::{SceneClip, SceneSnapshot, VideoStage};
use f3rt_video::{GameVideoOptions, GraphicsAssets, PixelFormat, SpriteList, VideoConfig};
use proptest::prelude::*;

const WIDTH: usize = NATIVE_WIDTH as usize;

fn clip((left, right): (i16, i16)) -> SceneClip {
    SceneClip { left, right }
}

#[test]
fn four_clip_windows_can_leave_five_ranges() {
    let windows = [(47, 49), (51, 53), (55, 57), (59, 61)].map(clip);
    assert_eq!(
        clip_ranges(&windows, 15, 15, false, 46, 66).as_slice(),
        windows
    );
    assert_eq!(
        clip_ranges(&windows, 15, 15, true, 46, 66).as_slice(),
        [(46, 47), (49, 51), (53, 55), (57, 59), (61, 66)].map(clip)
    );
    assert_eq!(
        clip_ranges(&windows, 15, 14, false, 46, 66).as_slice(),
        [(46, 47), (49, 66)].map(clip)
    );

    let windows = [(47, 51), (52, 55), (56, 60), (46, 63)].map(clip);
    assert_eq!(
        clip_ranges(&windows, 15, 7, false, 46, 66).as_slice(),
        [(47, 51), (52, 55), (56, 60), (63, 66)].map(clip)
    );
    let windows = [(49, 51), (52, 55), (56, 60), (47, 63)].map(clip);
    assert_eq!(
        clip_ranges(&windows, 15, 7, false, 46, 66).as_slice(),
        [(46, 47), (49, 51), (52, 55), (56, 60), (63, 66)].map(clip)
    );
}

#[test]
fn clip_windows_complement_the_union_of_selected_interiors_and_exteriors() {
    type Case<'a> = (u32, bool, &'a [(i16, i16)]);
    fn check(windows: [(i16, i16); 4], enabled: u32, cases: &[Case<'_>]) {
        let windows = windows.map(clip);
        for &(inside, invert, expected) in cases {
            assert!(
                clip_ranges(&windows, enabled, inside, invert, 46, 66)
                    .iter()
                    .map(|r| (r.left, r.right))
                    .eq(expected.iter().copied()),
                "windows={windows:?}, enabled={enabled:#x}, inside={inside:#x}, invert={invert}, expected={expected:?}"
            );
        }
    }
    check(
        [(50, 60), (0, 0), (0, 0), (0, 0)],
        1,
        &[
            (0, false, &[(46, 50), (60, 66)]),
            (0, true, &[(50, 60)]),
            (1, false, &[(50, 60)]),
            (1, true, &[(46, 50), (60, 66)]),
        ],
    );
    let disjoint = [(50, 53), (56, 60), (0, 0), (0, 0)];
    check(
        disjoint,
        3,
        &[
            (3, false, &[(50, 53), (56, 60)]),
            (3, true, &[(46, 50), (53, 56), (60, 66)]),
            (0, false, &[(46, 66)]),
            (0, true, &[]),
        ],
    );
    check(
        [(50, 57), (55, 60), (0, 0), (0, 0)],
        3,
        &[
            (3, false, &[(50, 60)]),
            (3, true, &[(46, 50), (60, 66)]),
            (0, false, &[(46, 55), (57, 66)]),
            (0, true, &[(55, 57)]),
        ],
    );
    for inside in 0..16 {
        check(
            disjoint,
            0,
            &[(inside, false, &[]), (inside, true, &[(46, 66)])],
        );
    }
    for first in [(55, 55), (55, 52)] {
        check(
            [first, (0, 0), (0, 0), (0, 0)],
            1,
            &[
                (0, false, &[(46, 66)]),
                (0, true, &[]),
                (1, false, &[]),
                (1, true, &[(46, 66)]),
            ],
        );
    }
}

#[test]
fn second_sprite_bank_has_its_own_high_planes() {
    let mut sprites = vec![0; 0x80_0000];
    let mut high = vec![0; 0x40_0000];
    sprites[0x40_0000] = 0x65;
    high[0x20_0000] = 3;
    let mut assets = GraphicsAssets::default();
    assert!(assets.load_roms(&sprites, &high, &[0; 128], &[]));
    let bank = 32_768 * 256;
    assert_eq!(&assets.sprite_tiles()[bank..bank + 2], &[0x35, 6]);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(100))]

    #[test]
    fn fdp_scanout_unpacks_fda_color_word(color_word in any::<u16>()) {
        const Y: usize = 32;
        let mut video = Video::new(VideoConfig {
            visible_y: Y as u32,
            visible_height: 1,
            ..VideoConfig::default()
        });
        let mut assets = GraphicsAssets::default();
        assert!(assets.load_roms(&[0x21; 256], &[], &[0x43; 128], &[]));
        let mut graphics = vec![0; GRAPHICS_RAM_SIZE];
        let mut palette = vec![0; PALETTE_RAM_SIZE];
        let latch = 0x20400 + 2 * Y;
        let mode = 0x26400 + 2 * Y;
        graphics[latch..latch + 2].copy_from_slice(&12u16.to_be_bytes());
        graphics[mode..mode + 2].copy_from_slice(&0x2000u16.to_be_bytes());
        palette[2..4].copy_from_slice(&color_word.to_be_bytes());
        let mut pixels = [0; WIDTH];
        video.render_frame(&assets, &palette, &graphics, &[0; 0x20], &mut pixels);

        let channel = |nibble_shift: u32, low_bit: u32| {
            (((color_word >> nibble_shift) & 0xf) * 16
                + ((color_word >> low_bit) & 1) * 8) as u8
        };
        let expected = u32::from_be_bytes([255, channel(12, 3), channel(8, 2), channel(4, 1)]);
        prop_assert_eq!(pixels[0], expected, "palette word {:#06x}", color_word);
    }
}

#[test]
fn snapshot_distinguishes_sprite_count_and_weight_from_geometry() {
    let mut scene = SceneSnapshot::new(&VideoConfig::default());
    scene.sprite_count = 1;
    assert!(!scene.presents_enhanced_sprites());

    scene.fallback = false;
    scene.canonical_sprite_count = 1;
    assert!(!scene.presents_enhanced_sprites());

    scene.sprite_count = 2;
    assert!(scene.presents_enhanced_sprites());
    assert!(std::ptr::eq(
        scene.sprite_list_for(SpriteList::Presented),
        &scene.sprites[..2]
    ));
    assert!(std::ptr::eq(
        scene.sprite_list_for(SpriteList::Canonical),
        &scene.canonical_sprites[..1]
    ));

    scene.sprite_count = 1;
    scene.sprites[0].blend_weight = 0.5;
    assert_eq!(scene.sprites[0], scene.canonical_sprites[0]);
    assert!(scene.presents_enhanced_sprites());
}

fn argb_output(pixels: &mut [u32], stride: usize) -> IndexedOutput<'_> {
    IndexedOutput {
        pixels,
        layout: IndexedLayout {
            stride,
            format: PixelFormat::Argb8888,
        },
    }
}

fn indexed_tiles<'a>(rows: &'a TileRowTable, assets: &'a GraphicsAssets) -> IndexedTiles<'a> {
    IndexedTiles {
        playfield_rows: rows,
        playfield_pixels: assets.playfield_tiles(),
        sprite_pixels: assets.sprite_tiles(),
    }
}

#[test]
fn fallback_composition_preserves_native_rows_and_fills_border() {
    let mut scene = SceneSnapshot::new(&VideoConfig::default());
    let geometry = scene.geometry();
    let native: Vec<_> = (0..geometry.native_pixels())
        .map(|i| 0xff00_0000 | i)
        .collect();
    scene.fallback = false;
    scene.capture_fallback(&native);
    assert!(scene.fallback);
    let assets = GraphicsAssets::default();
    let tile_rows = TileRowTable::new(assets.playfield_tiles());
    let mut scratch = IndexedScratch::new();
    for border in [0, 40] {
        let options = GameVideoOptions { scale: 1, border };
        let width = options.width(&geometry) as usize;
        let height = options.height(&geometry) as usize;
        let mut serial = vec![1; width * height];
        let mut parallel = vec![2; width * height];
        for (output, workers) in [
            (&mut serial, None),
            (&mut parallel, Some(compose_workers())),
        ] {
            scene
                .compose(
                    argb_output(output, width),
                    border,
                    indexed_tiles(&tile_rows, &assets),
                    &mut scratch,
                    SpriteList::Presented,
                    RowExecution {
                        workers,
                        window: None,
                    },
                )
                .unwrap();
        }
        assert!(
            serial == parallel,
            "composition differed for border={border}"
        );
        for (y, (row, expected)) in serial
            .chunks_exact(width)
            .zip(native.as_chunks::<WIDTH>().0)
            .enumerate()
        {
            let (left, rest) = row.split_at(border as usize);
            let (image, right) = rest.split_at(WIDTH);
            assert_eq!(image, expected, "border={border}, row={y}");
            assert!(
                left.iter().chain(right).all(|&p| p == 0xff00_0000),
                "border={border}, row={y}"
            );
        }
    }
}

#[test]
fn snapshot_rejects_a_frame_buffer_one_pixel_short() {
    let scene = SceneSnapshot::new(&VideoConfig::default());
    let assets = GraphicsAssets::default();
    let tile_rows = TileRowTable::new(assets.playfield_tiles());
    let mut output = vec![0; scene.geometry().native_pixels() as usize - 1];
    assert!(
        scene
            .compose(
                argb_output(&mut output, WIDTH),
                0,
                indexed_tiles(&tile_rows, &assets),
                &mut IndexedScratch::new(),
                SpriteList::Presented,
                RowExecution::default(),
            )
            .is_err()
    );
}

fn with_video_machine(test: fn(&mut Machine)) {
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(move || {
            let mut machine = super::test_machine();
            let config = machine.roms.video;
            machine.install_game_video(config, None);
            machine.cpu.stopped = 1;
            test(&mut machine);
        })
        .unwrap()
        .join()
        .unwrap();
}

fn advance_to_vblank(machine: &mut Machine) {
    let frame = machine.frame;
    for _ in 0..8 {
        machine.idle();
        machine.boundary();
        if machine.frame != frame {
            assert_eq!(machine.frame, frame + 1);
            return;
        }
    }
    panic!("idle CPU did not reach the next vblank");
}

fn assert_probe_panic(f: impl FnOnce()) {
    let error = catch_unwind(AssertUnwindSafe(f)).expect_err("probe did not abort scanout");
    assert_eq!(error.downcast_ref::<&str>(), Some(&"probe boom"));
}

#[test]
fn vblank_probe_observes_stages_and_panics_propagate() {
    with_video_machine(|machine| {
        let stages = Arc::new(Mutex::new(Vec::new()));
        let recording = Arc::clone(&stages);
        machine.video_probe = Some(Box::new(move |stage| recording.lock().unwrap().push(stage)));
        advance_to_vblank(machine);
        {
            let mut stages = stages.lock().unwrap();
            assert_eq!(
                stages.as_slice(),
                &[
                    VideoStage::Decode,
                    VideoStage::Scene,
                    VideoStage::Capture,
                    VideoStage::Latch,
                    VideoStage::Idle,
                ]
            );
            stages.clear();
        }
        machine.video_probe = None;
        advance_to_vblank(machine);
        assert!(stages.lock().unwrap().is_empty());

        machine.video_probe = Some(Box::new(|stage| {
            if stage == VideoStage::Scene {
                panic!("probe boom");
            }
        }));
        assert_probe_panic(|| machine.render_frame_now());
        assert_probe_panic(|| advance_to_vblank(machine));
    });
}

#[test]
fn external_snapshot_composes_the_capture_and_scopes_its_target() {
    with_video_machine(|machine| {
        let config = machine.roms.video;
        let mut composed = vec![0; WIDTH * config.visible_height as usize];
        let tile_rows = TileRowTable::new(machine.graphics_assets.playfield_tiles());
        let mut scratch = IndexedScratch::new();
        {
            let mut slot = SceneSnapshot::new(&config);
            assert!(slot.fallback);
            for (color, expected) in [(0xf008u16, 0xff7c_0000), (0x0f04, 0xff00_7c00)] {
                machine.palette[2..4].copy_from_slice(&color.to_be_bytes());
                assert!(machine.run_frame_into(Some(&mut slot)).unwrap());
                slot.compose(
                    argb_output(&mut composed, WIDTH),
                    0,
                    indexed_tiles(&tile_rows, &machine.graphics_assets),
                    &mut scratch,
                    SpriteList::Presented,
                    RowExecution::default(),
                )
                .unwrap();
                assert_eq!(composed[0], expected);
                assert!(!slot.fallback);
            }
            assert!(
                machine
                    .game_video
                    .as_ref()
                    .unwrap()
                    .scene_snapshot()
                    .fallback
            );
        }

        machine.palette[2..4].copy_from_slice(&0x00f2u16.to_be_bytes());
        assert!(machine.run_frame_into(None).unwrap());
        assert!(
            !machine
                .game_video
                .as_ref()
                .unwrap()
                .scene_snapshot()
                .fallback
        );
        assert_eq!(machine.native_pixels()[0], 0xff00_007c);
    });
}

#[test]
fn replacing_game_video_clears_the_prior_probe_and_keeps_capture_active() {
    with_video_machine(|machine| {
        let config = machine.roms.video;
        machine.video_probe = Some(Box::new(|stage| {
            panic!("replaced probe called at {stage:?}")
        }));
        machine.install_game_video(config, None);
        machine.palette[2..4].copy_from_slice(&0x00f2u16.to_be_bytes());
        advance_to_vblank(machine);
        assert!(
            !machine
                .game_video
                .as_ref()
                .unwrap()
                .scene_snapshot()
                .fallback
        );
        assert_eq!(machine.native_pixels()[0], 0xff00_007c);
    });
}
