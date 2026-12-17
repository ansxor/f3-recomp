use std::path::PathBuf;

use f3rt_frontend::app::FrontendHost as _;
use f3rt_frontend::seeded_inputs::{ScheduleConfig, SeededScheduleInputSource};
use f3rt_machine::Machine;

use crate::frontend::FrontendHost;

#[cfg(feature = "gpu")]
use f3rt_video::config::{GameVideoOptions, Geometry, PixelFormat, SpriteList, VideoConfig};
#[cfg(feature = "gpu")]
use f3rt_video::game::SceneSnapshot;
#[cfg(feature = "gpu")]
use f3rt_video::game::indexed_compositor::{
    IndexedLayout, IndexedOutput, IndexedScratch, IndexedTiles, RowExecution, TileRowTable,
};
#[cfg(feature = "gpu")]
use f3rt_video::gpu::{
    GpuVideo, GpuVideoConfig, InterpolationFields, RenderRequest, VideoInterpolation,
};
#[cfg(feature = "gpu")]
use std::collections::HashMap;
#[cfg(feature = "gpu")]
use std::path::Path;

const INDEXED_FRAMES: u64 = 3600;
const LAZY_FRAMES: u64 = 1800;
const LAZY_SAMPLE_STRIDE: u64 = 5;
const SAVE_FRAME: u64 = 900;
const FUTURE_END_FRAME: u64 = 1200;
const FUTURE_SAMPLE_STRIDE: u64 = 7;
const BORDERS: [u32; 2] = [0, 40];

struct Observation {
    pixels: Vec<u32>,
    crc: u32,
}

fn observe(machine: &mut Machine) -> Observation {
    let pixels = machine.native_pixels().to_vec();
    let crc = machine.state_crc();
    Observation { pixels, crc }
}

pub(super) fn run(host: &FrontendHost, case: &str) -> Result<(), String> {
    match case {
        "indexed" => indexed_matches_gpu(host),
        "bench" => indexed_matches_gpu_on_bench_timeline(host),
        "lazy" => lazy_native_frame_matches_fdp_oracle(host),
        "save-load" => save_load_preserves_native_frame_and_future_frames(host),
        other => Err(format!("Unknown ROM video test: {other}")),
    }
}

fn skip(message: impl Into<String>) -> Result<(), String> {
    eprintln!("SKIP: {}", message.into());
    Ok(())
}

fn rom_directory(host: &FrontendHost) -> Option<PathBuf> {
    let default = host.default_rom_dir();
    if !default.is_empty() {
        return Some(PathBuf::from(default));
    }
    std::env::var_os("F3_ROM_DIR")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

fn run_machine_frame(machine: &mut Machine, frame: u64) -> Result<(), String> {
    match machine.run_frame() {
        Ok(true) => Ok(()),
        Ok(false) => Err(format!("frame {frame} did not complete")),
        Err(error) => Err(format!("frame {frame}: {error}")),
    }
}

fn seeded_schedule() -> SeededScheduleInputSource {
    SeededScheduleInputSource::new(
        1,
        ScheduleConfig {
            versus: false,
            ..ScheduleConfig::default()
        },
    )
}

fn install_game_sprites(machine: &mut Machine) {
    let table = f3rt_sprites::config::game_sprite_group_table();
    if table.writes.is_empty() {
        return;
    }
    let full_detail = f3rt_sprites::config::game_enhancements().full_detail_enabled();
    machine.install_sprite_tracker(table.writes, table.resets, full_detail);
}

fn indexed_matches_gpu(host: &FrontendHost) -> Result<(), String> {
    let Some(rom_dir) = rom_directory(host) else {
        return skip("F3_ROM_DIR not set; skipping ROM-backed indexed compositor check");
    };
    #[cfg(not(feature = "gpu"))]
    {
        let _ = rom_dir;
        return skip(
            "No GPU device for the reference render: indexed compositor comparison requires a build with F3RT_SDL=ON and F3RT_GPU=ON",
        );
    }
    #[cfg(feature = "gpu")]
    {
        run_indexed_matches_gpu(host, &rom_dir, host.default_set())
    }
}

fn indexed_matches_gpu_on_bench_timeline(host: &FrontendHost) -> Result<(), String> {
    let Some(rom_dir) = rom_directory(host) else {
        return skip("F3_ROM_DIR not set; skipping ROM-backed bench timeline check");
    };
    let set = host.default_set();
    if set != "landmakrj" {
        return skip(format!(
            "The bench timeline is Land Maker's (default set is {set:?})"
        ));
    }
    #[cfg(not(feature = "gpu"))]
    {
        let _ = rom_dir;
        return skip(
            "No GPU device for the reference render: bench timeline comparison requires a build with F3RT_SDL=ON and F3RT_GPU=ON",
        );
    }
    #[cfg(feature = "gpu")]
    {
        run_indexed_matches_gpu_on_bench_timeline(host, &rom_dir, set)
    }
}

fn lazy_native_frame_matches_fdp_oracle(host: &FrontendHost) -> Result<(), String> {
    let Some(rom_dir) = rom_directory(host) else {
        return skip("F3_ROM_DIR not set; skipping ROM-backed lazy native frame check");
    };
    let set = host.default_set();
    let mut game_frames: Vec<Vec<u32>> = Vec::new();
    let mut oracle_samples = 0usize;
    let mut mismatched_frames = 0usize;
    let mut first_mismatch: Option<(u64, usize, u32, u32)> = None;
    for game_video in [true, false] {
        let mut machine = match super::open_machine(host, &rom_dir, set, game_video) {
            Ok(machine) => machine,
            Err(error) => {
                return skip(format!(
                    "ROM-backed strict-native machine unavailable: {error}"
                ));
            }
        };
        if game_video {
            install_game_sprites(&mut machine);
        }
        let mut input = seeded_schedule();
        for index in 0..LAZY_FRAMES {
            input.apply(&mut machine, index);
            run_machine_frame(&mut machine, index)?;
            if index % LAZY_SAMPLE_STRIDE != 0 {
                continue;
            }
            let pixels = machine.native_pixels();
            if game_video {
                game_frames.push(pixels.to_vec());
                continue;
            }
            let Some(expected) = game_frames.get(oracle_samples) else {
                return Err(format!("game frame {} missing for oracle sample", index));
            };
            oracle_samples += 1;
            if pixels != expected.as_slice() {
                mismatched_frames += 1;
                if first_mismatch.is_none() {
                    let pixel = pixels
                        .iter()
                        .zip(expected.iter())
                        .position(|(actual, expected)| actual != expected)
                        .unwrap_or(0);
                    first_mismatch = Some((
                        index,
                        pixel,
                        pixels.get(pixel).copied().unwrap_or(0),
                        expected.get(pixel).copied().unwrap_or(0),
                    ));
                }
            }
        }
    }
    if oracle_samples != game_frames.len() {
        return Err(format!(
            "oracle captured {oracle_samples} frames, game captured {}",
            game_frames.len()
        ));
    }
    if let Some((frame, pixel, actual, expected)) = first_mismatch {
        return Err(format!(
            "native frame mismatch: {mismatched_frames} frames differ; first frame {frame} pixel {pixel} game=0x{actual:08x} oracle=0x{expected:08x}"
        ));
    }
    Ok(())
}

fn save_load_preserves_native_frame_and_future_frames(host: &FrontendHost) -> Result<(), String> {
    let Some(rom_dir) = rom_directory(host) else {
        return skip("F3_ROM_DIR not set; skipping ROM-backed save-load check");
    };
    let set = host.default_set();
    let (state, at_save, future) = {
        let mut original = match super::open_machine(host, &rom_dir, set, true) {
            Ok(machine) => machine,
            Err(error) => {
                return skip(format!(
                    "ROM-backed strict-native machine unavailable: {error}"
                ));
            }
        };
        let mut input = seeded_schedule();
        for index in 0..SAVE_FRAME {
            input.apply(&mut original, index);
            run_machine_frame(&mut original, index)?;
        }
        let mut state = vec![0u8; original.state_size()];
        original
            .save_state(&mut state)
            .map_err(|error| format!("save_state: {error}"))?;
        let at_save = observe(&mut original);
        let mut future = Vec::new();
        for index in SAVE_FRAME..FUTURE_END_FRAME {
            input.apply(&mut original, index);
            run_machine_frame(&mut original, index)?;
            if index % FUTURE_SAMPLE_STRIDE == 0 {
                future.push(observe(&mut original));
            }
        }
        (state, at_save, future)
    };
    let mut restored = match super::open_machine(host, &rom_dir, set, true) {
        Ok(machine) => machine,
        Err(error) => {
            return Err(format!(
                "ROM-backed strict-native machine unavailable: {error}"
            ));
        }
    };
    restored
        .load_state(&state)
        .map_err(|error| format!("load_state: {error}"))?;
    let mut failures = Vec::new();
    {
        let pixels = restored.native_pixels();
        if pixels != at_save.pixels.as_slice() {
            let pixel = pixels
                .iter()
                .zip(at_save.pixels.iter())
                .position(|(actual, expected)| actual != expected)
                .unwrap_or(0);
            failures.push(format!(
                "restored native frame differs at pixel {pixel}: got 0x{:08x}, expected 0x{:08x}",
                pixels.get(pixel).copied().unwrap_or(0),
                at_save.pixels.get(pixel).copied().unwrap_or(0)
            ));
        }
    }
    let crc = restored.state_crc();
    if crc != at_save.crc {
        failures.push(format!(
            "restored state crc 0x{crc:08x} differs from saved 0x{:08x}",
            at_save.crc
        ));
    }
    let mut input = seeded_schedule();
    for index in 0..SAVE_FRAME {
        let _ = input.step(index);
    }
    let mut next = 0usize;
    for index in SAVE_FRAME..FUTURE_END_FRAME {
        input.apply(&mut restored, index);
        run_machine_frame(&mut restored, index)?;
        if index % FUTURE_SAMPLE_STRIDE != 0 {
            continue;
        }
        let Some(expected) = future.get(next) else {
            return Err(format!("missing future observation for frame {index}"));
        };
        let now = observe(&mut restored);
        if now.pixels != expected.pixels {
            let pixel = now
                .pixels
                .iter()
                .zip(expected.pixels.iter())
                .position(|(actual, expected)| actual != expected)
                .unwrap_or(0);
            failures.push(format!(
                "frame {index} pixels differ at pixel {pixel}: got 0x{:08x}, expected 0x{:08x}",
                now.pixels.get(pixel).copied().unwrap_or(0),
                expected.pixels.get(pixel).copied().unwrap_or(0)
            ));
        }
        if now.crc != expected.crc {
            failures.push(format!(
                "frame {index} state crc 0x{:08x} differs from saved 0x{:08x}",
                now.crc, expected.crc
            ));
        }
        next += 1;
    }
    if next != future.len() {
        failures.push(format!(
            "observed {next} future frames, expected {}",
            future.len()
        ));
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(format!("save/load mismatch: {}", failures.join("; ")))
    }
}

#[cfg(feature = "gpu")]
const LANDMAKR_INIT_EEPROM: [u8; 128] = [
    0x54, 0x41, 0x49, 0x54, 0x4f, 0x01, 0x00, 0x07, 0xa2, 0x06, 0xe0, 0x01, 0x11, 0x11, 0x30, 0x20,
    0x00, 0x00, 0x02, 0x01, 0x88, 0x88, 0x88, 0x88, 0x18, 0x00, 0x00, 0x00, 0x00, 0x00, 0x25, 0x1a,
    0x00, 0x00, 0xc3, 0x50, 0x05, 0x00, 0x54, 0x53, 0x55, 0x00, 0x00, 0x00, 0x00, 0x00, 0x9c, 0x40,
    0x04, 0x00, 0x54, 0x45, 0x52, 0x00, 0x00, 0x00, 0x00, 0x00, 0x75, 0x30, 0x03, 0x00, 0x54, 0x4d,
    0x52, 0x00, 0x00, 0x00, 0x00, 0x00, 0x4e, 0x20, 0x02, 0x00, 0x48, 0x41, 0x53, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x27, 0x10, 0x01, 0x00, 0x4e, 0x4f, 0x42, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff,
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x85, 0xac,
];

#[cfg(feature = "gpu")]
struct BenchWindow {
    name: &'static str,
    first: u32,
    last: u32,
    stride: u32,
}

#[cfg(feature = "gpu")]
const BENCH_WINDOWS: [BenchWindow; 6] = [
    BenchWindow {
        name: "portrait cross-fade",
        first: 1323,
        last: 1471,
        stride: 1,
    },
    BenchWindow {
        name: "attract to tutorial",
        first: 4844,
        last: 5045,
        stride: 1,
    },
    BenchWindow {
        name: "map and VS screens",
        first: 14001,
        last: 14036,
        stride: 1,
    },
    BenchWindow {
        name: "gameplay priority ties",
        first: 15399,
        last: 15403,
        stride: 1,
    },
    BenchWindow {
        name: "gameplay sprite layers",
        first: 16993,
        last: 17000,
        stride: 1,
    },
    BenchWindow {
        name: "dense gameplay",
        first: 17144,
        last: 17150,
        stride: 1,
    },
];

#[cfg(feature = "gpu")]
const BENCH_FRAMES: u32 = 18580;
#[cfg(feature = "gpu")]
const BENCH_BACKGROUND_STRIDE: u32 = 37;

#[cfg(feature = "gpu")]
struct IndexedComparison {
    mismatches: usize,
    first_pixel: usize,
}

#[cfg(feature = "gpu")]
struct GpuReferenceSet {
    geometry: Geometry,
    gpus: HashMap<u32, GpuVideo>,
    failed: bool,
    failure: String,
}

#[cfg(feature = "gpu")]
impl GpuReferenceSet {
    fn new(video: &VideoConfig) -> Self {
        Self {
            geometry: Geometry::from_video(video),
            gpus: HashMap::new(),
            failed: false,
            failure: String::new(),
        }
    }

    fn ensure_gpu(
        &mut self,
        border: u32,
        playfield_tiles: &[u8],
        sprite_tiles: &[u8],
    ) -> Result<(), String> {
        if self.failed {
            return Err(self.failure.clone());
        }
        if self.gpus.contains_key(&border) {
            return Ok(());
        }
        let geometry = self.geometry;
        let created = (|| -> Result<GpuVideo, String> {
            gpu_init_video()?;
            let config = GpuVideoConfig {
                options: GameVideoOptions { scale: 1, border },
                geometry,
                linear: false,
                vsync: false,
                interpolation: VideoInterpolation::Off,
                fields: InterpolationFields::None,
                rotation: 0,
            };
            // SAFETY: SDL video is initialized on this thread, window 0 is offscreen, and SDL
            // stays initialized for the lifetime of the process.
            unsafe { GpuVideo::new(0, config, playfield_tiles, sprite_tiles, None) }
        })();
        match created {
            Ok(gpu) => {
                self.gpus.insert(border, gpu);
                Ok(())
            }
            Err(error) => {
                self.failed = true;
                self.failure = error.clone();
                Err(error)
            }
        }
    }

    fn render_into(
        &mut self,
        scene: &SceneSnapshot,
        border: u32,
        output: &mut [u32],
        playfield_tiles: &[u8],
        sprite_tiles: &[u8],
    ) -> Result<(), String> {
        if let Err(error) = self.ensure_gpu(border, playfield_tiles, sprite_tiles) {
            return Err(format!("GPU reference unavailable: {error}"));
        }
        self.gpus
            .get_mut(&border)
            .expect("ensured GPU reference")
            .render(scene, output, &RenderRequest::default())
            .map_err(|error| format!("GPU reference render failed: {error}"))
    }
}

#[cfg(feature = "gpu")]
fn gpu_init_video() -> Result<(), String> {
    use sdl3_sys::{error::SDL_GetError, init::*};

    // SAFETY: the test thread initializes SDL once before constructing GPU renderers and keeps
    // the subsystem initialized until process exit.
    let ready = unsafe { SDL_WasInit(SDL_INIT_VIDEO).0 != 0 || SDL_InitSubSystem(SDL_INIT_VIDEO) };
    if ready {
        return Ok(());
    }
    // SAFETY: SDL returns a NUL-terminated thread-local error string.
    Err(unsafe { std::ffi::CStr::from_ptr(SDL_GetError()) }
        .to_string_lossy()
        .into_owned())
}

#[cfg(feature = "gpu")]
struct IndexedHarness {
    geometry: Geometry,
    gpu: GpuReferenceSet,
    tile_rows: TileRowTable,
    scratch: IndexedScratch,
    expected: Vec<u32>,
    output: Vec<u32>,
}

#[cfg(feature = "gpu")]
impl IndexedHarness {
    fn new(video: &VideoConfig, assets: &f3rt_video::GraphicsAssets) -> Self {
        Self {
            geometry: Geometry::from_video(video),
            gpu: GpuReferenceSet::new(video),
            tile_rows: TileRowTable::new(assets.playfield_tiles()),
            scratch: IndexedScratch::new(),
            expected: Vec::new(),
            output: Vec::new(),
        }
    }

    fn ensure_available(&mut self, assets: &f3rt_video::GraphicsAssets) -> Result<(), String> {
        self.gpu
            .ensure_gpu(0, assets.playfield_tiles(), assets.sprite_tiles())
    }

    fn compare(
        &mut self,
        scene: &SceneSnapshot,
        assets: &f3rt_video::GraphicsAssets,
        border: u32,
    ) -> Result<IndexedComparison, String> {
        let Self {
            geometry,
            gpu,
            tile_rows,
            scratch,
            expected,
            output,
        } = self;
        let geometry = *geometry;
        let options = GameVideoOptions { scale: 1, border };
        let width = options.width(&geometry) as usize;
        let pixel_count = width * options.height(&geometry) as usize;
        expected.resize(pixel_count, 0);
        output.resize(pixel_count, 0);
        gpu.render_into(
            scene,
            border,
            expected,
            assets.playfield_tiles(),
            assets.sprite_tiles(),
        )?;
        scene.compose(
            IndexedOutput {
                pixels: output.as_mut_slice(),
                layout: IndexedLayout {
                    stride: width,
                    format: PixelFormat::Argb8888,
                },
            },
            border,
            IndexedTiles {
                playfield_rows: tile_rows,
                playfield_pixels: assets.playfield_tiles(),
                sprite_pixels: assets.sprite_tiles(),
            },
            scratch,
            SpriteList::Presented,
            RowExecution::default(),
        )?;
        let mut result = IndexedComparison {
            mismatches: 0,
            first_pixel: usize::MAX,
        };
        for index in 0..pixel_count {
            if output[index] != expected[index] {
                if result.first_pixel == usize::MAX {
                    result.first_pixel = index;
                }
                result.mismatches += 1;
            }
        }
        scene.compose(
            IndexedOutput {
                pixels: output.as_mut_slice(),
                layout: IndexedLayout {
                    stride: width,
                    format: PixelFormat::Rgba8888,
                },
            },
            border,
            IndexedTiles {
                playfield_rows: tile_rows,
                playfield_pixels: assets.playfield_tiles(),
                sprite_pixels: assets.sprite_tiles(),
            },
            scratch,
            SpriteList::Presented,
            RowExecution::default(),
        )?;
        for index in 0..pixel_count {
            if output[index] != PixelFormat::Rgba8888.to_pixel_format(expected[index]) {
                if result.first_pixel == usize::MAX {
                    result.first_pixel = index;
                }
                result.mismatches += 1;
            }
        }
        Ok(result)
    }
}

#[cfg(feature = "gpu")]
fn run_indexed_matches_gpu(host: &FrontendHost, rom_dir: &Path, set: &str) -> Result<(), String> {
    let mut frames = 0usize;
    let mut mismatches = 0usize;
    let mut first_failure: Option<String> = None;
    for play in [false, true] {
        let mut machine = match super::open_machine(host, rom_dir, set, true) {
            Ok(machine) => machine,
            Err(error) => {
                return skip(format!("Strict-native machine unavailable: {error}"));
            }
        };
        install_game_sprites(&mut machine);
        let mut harness = IndexedHarness::new(&machine.roms.video, &machine.graphics_assets);
        if let Err(error) = harness.ensure_available(&machine.graphics_assets) {
            return skip(format!("No GPU device for the reference render: {error}"));
        }
        let mut schedule = seeded_schedule();
        for index in 0..INDEXED_FRAMES {
            if play {
                schedule.apply(&mut machine, index);
            } else {
                f3rt_input::apply_local_inputs(&mut machine, &[0u16; 4]);
            }
            run_machine_frame(&mut machine, index)?;
            if index < 600 || index % 30 != 0 {
                continue;
            }
            let captured = machine
                .game_video
                .as_ref()
                .ok_or_else(|| "Game video is not installed".to_owned())?
                .scene_snapshot();
            if captured.fallback {
                return Err(format!("frame {index} must be a native scanout"));
            }
            for border in BORDERS {
                let result = harness
                    .compare(captured, &machine.graphics_assets, border)
                    .map_err(|error| format!("frame {index} border {border}: {error}"))?;
                frames += 1;
                mismatches += result.mismatches;
                if result.mismatches != 0 && first_failure.is_none() {
                    first_failure = Some(format!(
                        "frame {index} border {border} first pixel {} ({} mismatches)",
                        result.first_pixel, result.mismatches
                    ));
                }
            }
        }
    }
    println!("indexed compositor: frames={frames} mismatches={mismatches}");
    if let Some(failure) = first_failure {
        return Err(format!(
            "indexed compositor: {failure}; total mismatches {mismatches}"
        ));
    }
    Ok(())
}

#[cfg(feature = "gpu")]
fn timeline_script_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tools/tests/data/landmakrj-timeline.txt")
}

#[cfg(feature = "gpu")]
fn apply_script(script: &mut f3rt_input::InputScript, machine: &mut Machine, index: u64) {
    let frame = index + 1;
    let words = script.words(frame);
    f3rt_input::apply_local_inputs(machine, &words);
    script.poke(machine, frame);
}

#[cfg(feature = "gpu")]
fn run_indexed_matches_gpu_on_bench_timeline(
    host: &FrontendHost,
    rom_dir: &Path,
    set: &str,
) -> Result<(), String> {
    let mut machine = match super::open_machine(host, rom_dir, set, true) {
        Ok(machine) => machine,
        Err(error) => return skip(format!("Strict-native machine unavailable: {error}")),
    };
    install_game_sprites(&mut machine);
    let mut harness = IndexedHarness::new(&machine.roms.video, &machine.graphics_assets);
    if let Err(error) = harness.ensure_available(&machine.graphics_assets) {
        return skip(format!("No GPU device for the reference render: {error}"));
    }
    let eeprom_path =
        std::env::temp_dir().join(format!("f3rt-bench-timeline-{}.eeprom", std::process::id()));
    if let Err(error) = std::fs::write(&eeprom_path, &LANDMAKR_INIT_EEPROM[..]) {
        let _ = std::fs::remove_file(&eeprom_path);
        return Err(format!(
            "Cannot write bench EEPROM {}: {error}",
            eeprom_path.display()
        ));
    }
    let loaded = machine.load_eeprom(&eeprom_path);
    let _ = std::fs::remove_file(&eeprom_path);
    loaded.map_err(|error| format!("Cannot load bench EEPROM: {error}"))?;
    let script_path = timeline_script_path();
    let script_text = script_path.to_string_lossy();
    let mut input = f3rt_input::InputScript::load(script_text.as_ref())
        .map_err(|error| format!("Bench timeline input script: {error}"))?;
    let mut frames = [0usize; BENCH_WINDOWS.len() + 1];
    let mut mismatches = [0usize; BENCH_WINDOWS.len() + 1];
    let mut first_failure: Option<String> = None;
    for index in 0..BENCH_FRAMES {
        apply_script(&mut input, &mut machine, u64::from(index));
        run_machine_frame(&mut machine, u64::from(index))?;
        let frame = index + 1;
        let mut slot = BENCH_WINDOWS.len();
        let mut sampled = frame % BENCH_BACKGROUND_STRIDE == 0 && frame >= 479;
        for (window_index, window) in BENCH_WINDOWS.iter().enumerate() {
            if frame >= window.first
                && frame <= window.last
                && (frame - window.first) % window.stride == 0
            {
                slot = window_index;
                sampled = true;
            }
        }
        if !sampled {
            continue;
        }
        let captured = machine
            .game_video
            .as_ref()
            .ok_or_else(|| "Game video is not installed".to_owned())?
            .scene_snapshot();
        if captured.fallback {
            return Err(format!("frame {frame} must be a native scanout"));
        }
        for border in BORDERS {
            let result = harness
                .compare(captured, &machine.graphics_assets, border)
                .map_err(|error| format!("frame {frame} border {border}: {error}"))?;
            frames[slot] += 1;
            mismatches[slot] += result.mismatches;
            if result.mismatches != 0 && first_failure.is_none() {
                first_failure = Some(format!(
                    "frame {frame} border {border} first pixel {} ({} mismatches)",
                    result.first_pixel, result.mismatches
                ));
            }
        }
    }
    let mut failures = Vec::new();
    for slot in 0..=BENCH_WINDOWS.len() {
        let name = if slot < BENCH_WINDOWS.len() {
            BENCH_WINDOWS[slot].name
        } else {
            "background"
        };
        println!(
            "bench timeline {name:<24} frames={} mismatches={}",
            frames[slot], mismatches[slot]
        );
        if frames[slot] == 0 {
            failures.push(format!("bench timeline {name}: no sampled frames"));
        }
    }
    let total_mismatches: usize = mismatches.iter().sum();
    if total_mismatches != 0 {
        let detail = first_failure.unwrap_or_else(|| "mismatch detail unavailable".to_owned());
        failures.push(format!(
            "bench timeline: {total_mismatches} mismatches; {detail}"
        ));
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(failures.join("; "))
    }
}
