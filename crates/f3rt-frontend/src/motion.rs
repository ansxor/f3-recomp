//! `tools/commands/motion.cpp`: strict-native seeded temporal GPU motion proof.

use std::ffi::{CStr, CString};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use f3rt_machine::Machine;
use f3rt_machine::crc32::crc32_update;
use f3rt_machine::machine::{FRAME_PIXELS, PIXEL_CLOCK};
use f3rt_video::config::{GameVideoOptions, Geometry, VideoScaleMode};
use f3rt_video::game::{SceneRow, SceneSnapshot};
use f3rt_video::gpu::{
    GpuSurface, GpuTexture, GpuVideo, GpuVideoConfig, InterpolationFields,
    MotionInterpolationStats, PresentRequest, PresentTiming, RenderRequest, VideoInterpolation,
};
use sdl3_sys::error::SDL_GetError;
use sdl3_sys::events::{
    SDL_EVENT_DISPLAY_CURRENT_MODE_CHANGED, SDL_EVENT_KEY_DOWN, SDL_EVENT_QUIT,
    SDL_EVENT_WINDOW_DISPLAY_CHANGED, SDL_Event, SDL_PollEvent,
};
use sdl3_sys::init::{SDL_INIT_VIDEO, SDL_Init, SDL_Quit};
use sdl3_sys::scancode::SDL_SCANCODE_ESCAPE;
use sdl3_sys::video::{SDL_CreateWindow, SDL_DestroyWindow, SDL_Window, SDL_WindowFlags};

macro_rules! require {
    ($cond:expr, $($arg:tt)*) => {
        if !$cond {
            return Err(format!($($arg)*));
        }
    };
}

/// The host facilities `motion` needs from a specific build. The C++ tool linked the recompiled
/// game program, its generated sprite-group table and its runner helpers; this trait keeps the
/// proof self-contained until those are ported in-tree.
pub trait MotionHost {
    fn create_strict_machine(
        &self,
        rom_dir: &Path,
        set: &str,
        game_video: bool,
    ) -> Result<Machine, String>;
    fn install_sprite_groups(&self, machine: &mut Machine);
    fn apply_gameplay_word(&self, machine: &mut Machine, word: u16);
    fn default_set(&self) -> &str;
    fn default_rom_dir(&self) -> &str;
}

#[derive(Debug, Default, PartialEq)]
pub struct Options {
    pub rom_dir: PathBuf,
    pub dump_dir: PathBuf,
    pub frames: u64,
    pub seed: u64,
    pub every: u64,
    pub demo: bool,
    pub sprites: bool,
    pub demo_seconds: u32,
    pub video: GameVideoOptions,
    pub interp: VideoInterpolation,
    pub json_output: bool,
    pub set: String,
}

#[derive(Debug, PartialEq)]
pub enum Parsed {
    Run(Options),
    Help,
}

fn number(s: &str) -> Result<u64, String> {
    let trimmed = s.trim_start_matches(|c: char| c.is_ascii_whitespace());
    require!(
        !trimmed.is_empty() && !trimmed.starts_with('-'),
        "Expected unsigned integer: {s}"
    );
    let digits = trimmed.strip_prefix('+').unwrap_or(trimmed);
    require!(!digits.is_empty(), "Expected unsigned integer: {s}");
    let (radix, digits) = if let Some(hex) = digits
        .strip_prefix("0x")
        .or_else(|| digits.strip_prefix("0X"))
    {
        (16, hex)
    } else if digits.len() > 1 && digits.starts_with('0') {
        (8, &digits[1..])
    } else {
        (10, digits)
    };
    u64::from_str_radix(digits, radix).map_err(|_| format!("Invalid integer: {s}"))
}

pub fn parse_args(args: &[String], host: &dyn MotionHost) -> Result<Parsed, String> {
    let mut o = Options {
        rom_dir: PathBuf::from(host.default_rom_dir()),
        frames: 4000,
        seed: 12345,
        every: 1,
        sprites: true,
        demo_seconds: 30,
        video: GameVideoOptions::default(),
        interp: VideoInterpolation::Off,
        set: host.default_set().to_owned(),
        ..Options::default()
    };
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        let value = |i: &mut usize| -> Result<String, String> {
            *i += 1;
            args.get(*i)
                .cloned()
                .ok_or_else(|| format!("Missing value for {arg}"))
        };
        match arg.as_str() {
            "--rom-dir" => o.rom_dir = PathBuf::from(value(&mut i)?),
            "--dump-dir" => o.dump_dir = PathBuf::from(value(&mut i)?),
            "--frames" => o.frames = number(&value(&mut i)?)?,
            "--seed" => o.seed = number(&value(&mut i)?)?,
            "--every" => o.every = number(&value(&mut i)?)?,
            "--demo" => o.demo = true,
            "--set" => o.set = value(&mut i)?,
            "--demo-seconds" => {
                let n = number(&value(&mut i)?)?;
                require!(n != 0 && n <= 3600, "Demo seconds must be 1..3600");
                o.demo_seconds = n as u32;
            }
            "--scale" => {
                let n = number(&value(&mut i)?)?;
                require!(
                    n != 0 && n <= u64::from(GameVideoOptions::MAX_GPU_SCALE),
                    "Scale must be 1..8"
                );
                o.video.scale = n as u32;
            }
            "--interp" => {
                let v = value(&mut i)?;
                o.interp = match v.as_str() {
                    "off" => VideoInterpolation::Off,
                    "linear" => VideoInterpolation::Linear,
                    "fit" => VideoInterpolation::Fit,
                    _ => return Err("Interpolation must be off, linear or fit".to_owned()),
                };
            }
            "--sprite-groups" => {
                let v = value(&mut i)?;
                require!(v == "on" || v == "off", "Sprite groups must be on or off");
                o.sprites = v == "on";
            }
            "--json" => o.json_output = true,
            "--help" | "-h" => return Ok(Parsed::Help),
            other => return Err(format!("Unknown argument: {other}")),
        }
        i += 1;
    }
    require!(
        !o.rom_dir.as_os_str().is_empty() && o.frames != 0 && o.every != 0,
        "ROM directory and positive frames/every required"
    );
    Ok(Parsed::Run(o))
}

const HELP: &str = "Strict-native seeded temporal GPU motion proof\n\
--rom-dir DIR --frames N (4000) --seed N (12345) --scale N (1..8)\n\
--every N (1) --dump-dir DIR --interp off|linear|fit --sprite-groups on|off (on) --json\n\
--demo --demo-seconds N (30): one-window LEFT native / RIGHT motion comparison;\n\
warms up --frames emulated frames, then pans a frozen ROM playfield render-only.\n\
Short proof runs without visible paired ROM motion intentionally fail.\n";

fn advance(m: &mut Machine) -> Result<(), String> {
    let ok = m.run_frame()?;
    require!(
        ok && m.cpu.halted == 0,
        "Strict-native failure at frame {}",
        m.frame
    );
    Ok(())
}

fn state(m: &mut Machine) -> Result<Vec<u8>, String> {
    let mut s = vec![0u8; m.state_size()];
    m.save_state(&mut s)?;
    Ok(s)
}

fn hash(pixels: &[u32]) -> u32 {
    let mut crc = 0;
    for pixel in pixels {
        crc = crc32_update(crc, &pixel.to_le_bytes());
    }
    crc
}

fn adler32(data: &[u8]) -> u32 {
    const MOD: u32 = 65521;
    let (mut a, mut b) = (1u32, 0u32);
    for chunk in data.chunks(5552) {
        for &byte in chunk {
            a += u32::from(byte);
            b += a;
        }
        a %= MOD;
        b %= MOD;
    }
    (b << 16) | a
}

fn stored_deflate(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + data.len() / 65535 * 5 + 16);
    out.extend([0x78, 0x01]);
    let mut chunks = data.chunks(65535).peekable();
    if chunks.peek().is_none() {
        out.push(1);
        out.extend(0u16.to_le_bytes());
        out.extend(u16::MAX.to_le_bytes());
    }
    while let Some(chunk) = chunks.next() {
        let final_block = chunks.peek().is_none();
        out.push(u8::from(final_block));
        let len = chunk.len() as u16;
        out.extend(len.to_le_bytes());
        out.extend((!len).to_le_bytes());
        out.extend_from_slice(chunk);
    }
    out.extend(adler32(data).to_be_bytes());
    out
}

fn png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend((data.len() as u32).to_be_bytes());
    let start = out.len();
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let crc = crc32_update(0, &out[start..]);
    out.extend(crc.to_be_bytes());
}

/// `SDL_SavePNG` replacement: 8-bit RGBA, stored-deflate IDAT, no external crates.
pub fn encode_png(pixels: &[u32], width: u32, height: u32) -> Vec<u8> {
    const SIGNATURE: [u8; 8] = [137, 80, 78, 71, 13, 10, 26, 10];
    let stride = width as usize * 4;
    let mut raw = Vec::with_capacity((stride + 1) * height as usize);
    for row in pixels
        .chunks_exact(width.max(1) as usize)
        .take(height as usize)
    {
        raw.push(0);
        for &pixel in row {
            raw.extend([
                (pixel >> 16) as u8,
                (pixel >> 8) as u8,
                pixel as u8,
                (pixel >> 24) as u8,
            ]);
        }
    }
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend(width.to_be_bytes());
    ihdr.extend(height.to_be_bytes());
    ihdr.extend([8, 6, 0, 0, 0]);
    let mut out = Vec::with_capacity(raw.len() + raw.len() / 65535 * 5 + 64);
    out.extend(SIGNATURE);
    png_chunk(&mut out, b"IHDR", &ihdr);
    png_chunk(&mut out, b"IDAT", &stored_deflate(&raw));
    png_chunk(&mut out, b"IEND", &[]);
    out
}

fn png(
    path: &Path,
    pixels: &[u32],
    options: GameVideoOptions,
    geometry: &Geometry,
) -> Result<(), String> {
    let width = options.width(geometry);
    let height = options.height(geometry);
    require!(
        pixels.len() >= width as usize * height as usize,
        "Incomplete PNG pixel buffer"
    );
    fs::write(path, encode_png(pixels, width, height))
        .map_err(|e| format!("PNG write failed: {}: {e}", path.display()))
}

fn text_sampling(
    gpu: &mut GpuVideo,
    source: &SceneSnapshot,
    o: GameVideoOptions,
    geometry: &Geometry,
) -> Result<(), String> {
    if !o.scale.is_multiple_of(2) {
        return Ok(()); // Half-native-pixel translation is an integer output shift at even scales.
    }
    let mut a = source.clone();
    let text_map = source.text.map();
    let mut cell = 0u16;
    let mut found = false;
    for (i, &value) in text_map.iter().enumerate().take(4096) {
        cell = value;
        // Visible texel of this captured cell: opaque pen with a non-black palette color.
        let cell_x = (i % 64) as i32 * 8;
        let cell_y = (i / 64) as i32 * 8;
        let mut p = 0;
        while p < 64 && !found {
            let pixel = source
                .text
                .pixel(cell_x + p % 8, cell_y + p / 8, false, false);
            found =
                (pixel.flags & 0x10) != 0 && source.colors[usize::from(pixel.palette & 8191)] != 0;
            p += 1;
        }
        if found {
            break;
        }
    }
    require!(found, "Text pixel proof needs a visible captured ROM glyph");
    a.fallback = false;
    a.sprite_count = 0;
    a.colors[0] = 0;
    a.text.map_mut().fill(cell);
    a.rows = [SceneRow::default(); 256];
    for (offset, row) in a.rows[24..256].iter_mut().enumerate() {
        let y = 24 + offset;
        row.text_y = y as i16 - 24;
        row.blend = [8, 8, 8, 8];
        let layer = &mut row.text;
        layer.enabled = true;
        layer.blend_mode = 1;
        layer.priority = 7;
        layer.clip_enabled = 1;
        layer.clip_inverse = true;
        row.clips[0] = f3rt_video::game::SceneClip {
            left: 46,
            right: 366,
        };
    }
    let mut b;
    let width = o.width(geometry) as usize;
    let height = o.height(geometry) as usize;
    let mut before = vec![0u32; width * height];
    let mut after = vec![0u32; width * height];
    let mut middle = vec![0u32; width * height];
    gpu.render(
        &a,
        &mut before,
        &RenderRequest {
            layer_mask: 256,
            ..RenderRequest::default()
        },
    )?;
    for axis in 0..2u32 {
        b = a.clone();
        if axis == 0 {
            for row in &mut b.rows[24..256] {
                row.text_x += 1;
            }
        } else {
            for row in &mut b.rows[24..256] {
                row.text_y += 1;
            }
        }
        gpu.reset_motion();
        gpu.capture_motion(&a, 100)?;
        gpu.capture_motion(&b, 101)?;
        gpu.render(
            &b,
            &mut after,
            &RenderRequest {
                layer_mask: 256,
                ..RenderRequest::default()
            },
        )?;
        gpu.render(
            &b,
            &mut middle,
            &RenderRequest {
                layer_mask: 256,
                alpha: Some(0.5),
                ..RenderRequest::default()
            },
        )?;
        require!(
            gpu.last_motion().text_rows == 232 && middle != before && middle != after,
            "Text half-pixel motion must be visibly distinct from both endpoints"
        );
        let shift = (o.scale / 2) as usize;
        let y_shift = if axis != 0 { shift } else { 0 };
        let x_shift = if axis == 0 { shift } else { 0 };
        for y in 0..height - y_shift {
            for x in 0..width - x_shift {
                require!(
                    middle[y * width + x] == before[(y + y_shift) * width + x + x_shift],
                    "Fractional text sampling must translate ROM glyph pixels exactly"
                );
            }
        }
    }
    println!(
        "TEXT_SHADER horizontal_vertical_half_pixel=exact scale={}",
        o.scale
    );
    Ok(())
}

fn sdl_error() -> String {
    // SAFETY: SDL_GetError returns a NUL-terminated static string.
    unsafe { CStr::from_ptr(SDL_GetError()) }
        .to_string_lossy()
        .into_owned()
}

struct SdlLifetime;

impl SdlLifetime {
    fn new() -> Result<Self, String> {
        // SAFETY: both calls are the documented SDL lifecycle entry points on the main thread.
        let ok = unsafe { SDL_Init(SDL_INIT_VIDEO) };
        require!(ok, "{}", sdl_error());
        Ok(Self)
    }
}

impl Drop for SdlLifetime {
    fn drop(&mut self) {
        // SAFETY: balances `SDL_Init` from `new`.
        unsafe { SDL_Quit() };
    }
}

struct ScopedWindow(*mut SDL_Window);

impl ScopedWindow {
    fn new(title: &str, width: i32, height: i32) -> Result<Self, String> {
        let title = CString::new(title).map_err(|_| "Window title contains NUL".to_owned())?;
        // SAFETY: the title is NUL-terminated and flags 0 is a plain resizable-less window.
        let value = unsafe { SDL_CreateWindow(title.as_ptr(), width, height, SDL_WindowFlags(0)) };
        require!(!value.is_null(), "{}", sdl_error());
        Ok(Self(value))
    }

    fn handle(&self) -> *mut SDL_Window {
        self.0
    }
}

impl Drop for ScopedWindow {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: created by `SDL_CreateWindow` in `new` and not destroyed elsewhere.
            unsafe { SDL_DestroyWindow(self.0) };
        }
    }
}

fn scene_snapshot(m: &Machine) -> Result<&SceneSnapshot, String> {
    m.game_video
        .as_ref()
        .map(|video| video.scene_snapshot())
        .ok_or_else(|| "Game video is not installed".to_owned())
}

fn pan(scene: &mut SceneSnapshot, base: &SceneSnapshot, step: u64) {
    let phase = (step % 128) as i32;
    let x = if phase <= 64 {
        -64 + phase * 2
    } else {
        192 - phase * 2
    };
    for y in 24..256 {
        for pf in 0..4 {
            scene.rows[y].playfields[pf].source_x = base.rows[y].playfields[pf].source_x - x * 256;
        }
    }
}

fn sleep_until(next_frame: Instant, next_present: Instant) {
    let target = next_frame.min(next_present);
    let now = Instant::now();
    if target > now {
        std::thread::sleep(target - now);
    }
}

fn gpu_config(
    options: GameVideoOptions,
    geometry: Geometry,
    vsync: bool,
    interpolation: VideoInterpolation,
) -> GpuVideoConfig {
    GpuVideoConfig {
        options,
        geometry,
        linear: false,
        vsync,
        interpolation,
        fields: InterpolationFields::Geometry,
        rotation: 0,
    }
}

fn comparison(o: &Options, host: &dyn MotionHost) -> Result<(), String> {
    let mut m = host.create_strict_machine(&o.rom_dir, &o.set, true)?;
    let mut schedule = SeededSchedule::new(
        o.seed,
        ScheduleConfig {
            versus: false,
            ..ScheduleConfig::default()
        },
    );
    while m.frame < o.frames {
        let word = schedule.step(m.frame)[0];
        host.apply_gameplay_word(&mut m, word);
        advance(&mut m)?;
    }
    let base = scene_snapshot(&m)?.clone();
    require!(
        !base.fallback,
        "Cannot demonstrate motion on a fallback frame"
    );
    let before = state(&mut m)?;
    let pixels = m.native_pixels().to_vec();
    let geometry = Geometry::from_video(&m.roms.video);
    let window = ScopedWindow::new(
        "GPU temporal motion proof (LEFT: native / RIGHT: motion)",
        o.video.width(&geometry) as i32 * 2,
        o.video.height(&geometry) as i32,
    )?;
    // SAFETY: SDL video is initialized and the window outlives the renderer.
    let mut gpu = unsafe {
        GpuVideo::new(
            window.handle() as usize,
            gpu_config(o.video, geometry, true, o.interp),
            m.graphics_assets.playfield_tiles(),
            m.graphics_assets.sprite_tiles(),
        )
    }?;
    gpu.set_scale_mode(VideoScaleMode::Auto);
    let mut left_pane = GpuTexture::empty();
    let mut left_stale;
    let mut scene = base.clone();

    if !o.dump_dir.as_os_str().is_empty() {
        fs::create_dir_all(&o.dump_dir)
            .map_err(|e| format!("Cannot create dump directory: {e}"))?;
        let width = o.video.width(&geometry) as usize;
        let height = o.video.height(&geometry) as usize;
        let mut native = vec![0u32; width * height];
        let mut midpoint = vec![0u32; width * height];
        pan(&mut scene, &base, 7);
        gpu.capture_motion(&scene, 7)?;
        pan(&mut scene, &base, 8);
        gpu.capture_motion(&scene, 8)?;
        gpu.render(&scene, &mut native, &RenderRequest::default())?;
        gpu.render(
            &scene,
            &mut midpoint,
            &RenderRequest {
                alpha: Some(0.5),
                ..RenderRequest::default()
            },
        )?;
        require!(
            native != midpoint,
            "Frozen ROM PF pan produced no visible interpolated pixels"
        );
        png(
            &o.dump_dir.join("demo-native.png"),
            &native,
            o.video,
            &geometry,
        )?;
        png(
            &o.dump_dir.join("demo-interpolated.png"),
            &midpoint,
            o.video,
            &geometry,
        )?;
        let mut both = vec![0u32; native.len() * 2];
        for y in 0..height {
            both[y * width * 2..y * width * 2 + width]
                .copy_from_slice(&native[y * width..y * width + width]);
            both[y * width * 2 + width..y * width * 2 + width * 2]
                .copy_from_slice(&midpoint[y * width..y * width + width]);
        }
        png(
            &o.dump_dir.join("demo-side-by-side.png"),
            &both,
            GameVideoOptions {
                scale: o.video.scale,
                border: o.video.border,
            },
            &geometry,
        )
        .map_err(|_| "Comparison PNG write failed".to_owned())?;
        println!(
            "DEMO-IMAGE left=canonical right=alpha0.5 native_crc=0x{:x} interpolated_crc=0x{:x}",
            hash(&native),
            hash(&midpoint)
        );
    }
    gpu.reset_motion();
    pan(&mut scene, &base, 0);
    gpu.capture_motion(&scene, 0)?;
    left_stale = true;
    let period =
        Duration::from_nanos((1e9 * f64::from(FRAME_PIXELS) / f64::from(PIXEL_CLOCK)) as u64);
    let begin = Instant::now();
    let mut frame_start = begin;
    let mut next_frame = begin + period;
    let mut report_start = begin;
    let mut next_present = begin;
    let display_hz = gpu.display_hz();
    let mut present_period = if display_hz > 0.0 {
        Duration::from_nanos((1e9 / display_hz) as u64)
    } else {
        period
    };
    let mut step = 0u64;
    let mut submitted = 0u64;
    let mut interpolated = 0u64;
    let mut moving = 0u64;
    let mut window_submitted = 0u64;
    let mut window_interpolated = 0u64;
    let mut window_moving = 0u64;
    let mut min_alpha = 1.0f32;
    let mut max_alpha = 0.0f32;
    let mut quit = false;
    let mut capture_pending = !o.dump_dir.as_os_str().is_empty();
    let capture_file = capture_pending.then(|| {
        o.dump_dir
            .join("demo-window.png")
            .to_string_lossy()
            .into_owned()
    });
    println!(
        "DEMO warmup_frame={} seed={} driver={} left=native right=motion diagnostic_render_only_pf_pan=2px/native seconds={}",
        m.frame,
        o.seed,
        gpu.driver_name(),
        o.demo_seconds
    );
    while !quit && begin.elapsed() < Duration::from_secs(u64::from(o.demo_seconds)) {
        let mut event = SDL_Event { r#type: 0 };
        // SAFETY: `event` is a live writable SDL_Event; SDL_PollEvent fills it.
        while unsafe { SDL_PollEvent(&mut event) } {
            // SAFETY: every SDL event starts with its Uint32 type.
            let event_type = unsafe { event.r#type };
            if event_type == SDL_EVENT_QUIT.0
                || (event_type == SDL_EVENT_KEY_DOWN.0
                    // SAFETY: key events carry a valid SDL_KeyboardEvent.
                    && unsafe { event.key.scancode } == SDL_SCANCODE_ESCAPE)
            {
                quit = true;
            }
            if event_type == SDL_EVENT_WINDOW_DISPLAY_CHANGED.0
                || event_type == SDL_EVENT_DISPLAY_CURRENT_MODE_CHANGED.0
            {
                let hz = gpu.display_hz();
                present_period = if hz > 0.0 {
                    Duration::from_nanos((1e9 / hz) as u64)
                } else {
                    period
                };
                next_present = Instant::now();
            }
        }
        if quit {
            break;
        }
        let display_paced = gpu.pace_motion();
        let now = Instant::now();
        while now >= next_frame {
            step += 1;
            pan(&mut scene, &base, step);
            gpu.capture_motion(&scene, step)?;
            left_stale = true;
            frame_start = next_frame;
            next_frame += period;
        }
        if !display_paced && now < next_present {
            sleep_until(next_frame, next_present);
            continue;
        }
        let capture = capture_pending && step >= 16;
        if left_stale {
            gpu.capture_surface(&scene, &mut left_pane)?;
            left_stale = false;
        }
        let request = PresentRequest {
            wait: true,
            timing: PresentTiming::Live {
                elapsed_ns: (Instant::now() - frame_start).as_nanos() as i64,
                period_ns: period.as_nanos() as i64,
            },
            left_pane: GpuSurface {
                texture: left_pane.texture_handle(),
                width: left_pane.width(),
                height: left_pane.height(),
            },
            capture_path: capture.then(|| {
                capture_file
                    .as_deref()
                    .expect("capture path exists while capture is pending")
            }),
        };
        // SAFETY: the left pane belongs to this renderer and stays alive through presentation.
        unsafe { gpu.present(&scene, &request)? };
        let stats = *gpu.last_motion();
        if gpu.last_presented() {
            if capture {
                capture_pending = false;
            }
            submitted += 1;
            window_submitted += 1;
            let between = stats.paired && stats.alpha > 0.0 && stats.alpha < 1.0;
            let changed = stats.moving_playfield_rows != 0;
            let applied = stats.playfield_rows != 0;
            moving += u64::from(between && changed);
            window_moving += u64::from(between && changed);
            interpolated += u64::from(between && applied);
            window_interpolated += u64::from(between && applied);
            if stats.paired {
                min_alpha = min_alpha.min(stats.alpha);
                max_alpha = max_alpha.max(stats.alpha);
            }
        }
        if report_start.elapsed() >= Duration::from_secs(2) {
            let end = Instant::now();
            let seconds = (end - report_start).as_secs_f64();
            println!(
                "DEMO display_hz={} requested_display_hz={} display_callback_hz={} scanout_hz=unknown drawable_submissions_s={:.1} interpolated_pct={:.1} moving_interpolated_pct={:.1}",
                gpu.display_hz(),
                gpu.requested_display_hz(),
                gpu.display_callback_hz(),
                window_submitted as f64 / seconds,
                if window_submitted != 0 {
                    100.0 * window_interpolated as f64 / window_submitted as f64
                } else {
                    0.0
                },
                if window_moving != 0 {
                    100.0 * window_interpolated as f64 / window_moving as f64
                } else {
                    0.0
                }
            );
            report_start = end;
            window_submitted = 0;
            window_interpolated = 0;
            window_moving = 0;
        }
        if !display_paced {
            next_present += present_period;
            let end = Instant::now();
            if next_present <= end {
                next_present = end + present_period;
            }
            sleep_until(next_frame, next_present);
        }
    }
    require!(
        before == state(&mut m)? && pixels.as_slice() == m.native_pixels(),
        "Live comparison changed frozen machine/native state"
    );
    println!(
        "DEMO-SUCCESS render_native_steps={} drawable_submissions={} interpolated_submissions={} moving_inbetweens={} alpha={}:{} frozen_state_native=exact emulated_frame={}",
        step, submitted, interpolated, moving, min_alpha, max_alpha, m.frame
    );
    Ok(())
}

fn crc_byte(crc: &mut u32, byte: u8) {
    *crc ^= u32::from(byte);
    for _ in 0..8 {
        *crc = (*crc >> 1) ^ if *crc & 1 != 0 { 0xedb8_8320 } else { 0 };
    }
}

fn drain_audio_samples(m: &mut Machine) -> Vec<i16> {
    let mut block = [0i16; 8192];
    let mut result = Vec::new();
    loop {
        let frames = block.len() / 2;
        let count = m.audio_render(&mut block, frames);
        if count == 0 {
            break;
        }
        result.extend_from_slice(&block[..count * 2]);
    }
    result
}

fn snap(
    gpu: &mut GpuVideo,
    scene: &SceneSnapshot,
    label: &str,
    canonical: &mut [u32],
    out: &mut [u32],
) -> Result<(), String> {
    gpu.render(scene, canonical, &RenderRequest::default())?;
    gpu.render(
        scene,
        out,
        &RenderRequest {
            alpha: Some(0.5),
            ..RenderRequest::default()
        },
    )?;
    require!(
        out == canonical && !gpu.last_motion().paired,
        "{label} must snap to canonical"
    );
    Ok(())
}

#[derive(Clone, Copy, Debug)]
struct ScheduleConfig {
    versus: bool,
    p1_coin_frame: u32,
    p1_coin_duration: u32,
    p2_coin_frame: u32,
    p2_coin_duration: u32,
    start_begin: u32,
    start_end: u32,
    start_period: u32,
    start_pulse_len: u32,
    p2_start_offset: u32,
    mashing_begin: u32,
    mashing_period: u32,
}

impl Default for ScheduleConfig {
    fn default() -> Self {
        Self {
            versus: true,
            p1_coin_frame: 700,
            p1_coin_duration: 20,
            p2_coin_frame: 740,
            p2_coin_duration: 20,
            start_begin: 800,
            start_end: 2400,
            start_period: 90,
            start_pulse_len: 5,
            p2_start_offset: 45,
            mashing_begin: 1200,
            mashing_period: 6,
        }
    }
}

/// `runner::SeededScheduleInputSource`: the seeded LCG gameplay schedule used by the tool.
struct SeededSchedule {
    seed: u64,
    config: ScheduleConfig,
    current_frame: u64,
    rng1: u64,
    rng2: u64,
    p1_keys: [bool; 7],
    p2_keys: [bool; 7],
    current_words: [u16; 2],
}

impl SeededSchedule {
    fn new(seed: u64, config: ScheduleConfig) -> Self {
        let mut schedule = Self {
            seed,
            config,
            current_frame: 0,
            rng1: 0,
            rng2: 0,
            p1_keys: [false; 7],
            p2_keys: [false; 7],
            current_words: [0; 2],
        };
        schedule.reset();
        schedule
    }

    fn reset(&mut self) {
        self.current_frame = 0;
        self.rng1 = self.seed;
        self.rng2 = self.seed ^ 0x9e37_79b9_7f4a_7c15;
        self.p1_keys.fill(false);
        self.p2_keys.fill(false);
        self.current_words = [0; 2];
    }

    fn advance_internal(&mut self, f: u64) {
        let c = self.config;
        let p1_coin = f >= u64::from(c.p1_coin_frame)
            && f < u64::from(c.p1_coin_frame) + u64::from(c.p1_coin_duration);
        let p2_coin = c.versus
            && f >= u64::from(c.p2_coin_frame)
            && f < u64::from(c.p2_coin_frame) + u64::from(c.p2_coin_duration);

        let mut p1_start = false;
        if f >= u64::from(c.start_begin) && f < u64::from(c.start_end) {
            let phase = (f % u64::from(c.start_period)) as u32;
            p1_start = phase < c.start_pulse_len;
        }

        let mut p2_start = false;
        if c.versus && f >= u64::from(c.start_begin) && f < u64::from(c.start_end) {
            let phase = (f % u64::from(c.start_period)) as u32;
            p2_start = phase >= c.p2_start_offset && phase < c.p2_start_offset + c.start_pulse_len;
        }

        if f >= u64::from(c.mashing_begin) && f.is_multiple_of(u64::from(c.mashing_period)) {
            self.rng1 = self
                .rng1
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let k1 = ((self.rng1 >> 33) % 7) as usize;
            self.p1_keys[k1] = (self.rng1 >> 20) & 1 != 0;

            if c.versus {
                self.rng2 = self
                    .rng2
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                let k2 = ((self.rng2 >> 33) % 7) as usize;
                self.p2_keys[k2] = (self.rng2 >> 20) & 1 != 0;
            }
        }

        let mut w1 = (if p1_coin { 0x100 } else { 0 }) | (if p1_start { 0x80 } else { 0 });
        for (i, &pressed) in self.p1_keys.iter().enumerate() {
            if pressed {
                w1 |= 1 << i;
            }
        }

        let mut w2 = (if p2_coin { 0x100 } else { 0 }) | (if p2_start { 0x80 } else { 0 });
        if c.versus {
            for (i, &pressed) in self.p2_keys.iter().enumerate() {
                if pressed {
                    w2 |= 1 << i;
                }
            }
        }

        self.current_words = [w1, w2];
    }

    fn step(&mut self, f: u64) -> [u16; 2] {
        if f < self.current_frame {
            self.reset();
        }
        while self.current_frame < f {
            self.advance_internal(self.current_frame);
            self.current_frame += 1;
        }
        self.advance_internal(f);
        self.current_frame = f + 1;
        self.current_words
    }
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

fn run(o: &Options, host: &dyn MotionHost) -> Result<(), String> {
    if o.demo {
        return comparison(o, host);
    }
    let mut ref_pixel_crcs = Vec::with_capacity(o.frames as usize);
    let mut ref_states: Vec<Vec<u8>> = Vec::new();
    {
        let mut reference = host.create_strict_machine(&o.rom_dir, &o.set, true)?;
        let mut ref_schedule = SeededSchedule::new(
            o.seed,
            ScheduleConfig {
                versus: false,
                ..ScheduleConfig::default()
            },
        );
        while reference.frame < o.frames {
            let word = ref_schedule.step(reference.frame)[0];
            host.apply_gameplay_word(&mut reference, word);
            advance(&mut reference)?;
            drain_audio_samples(&mut reference);
            ref_pixel_crcs.push(hash(reference.native_pixels()));
            if (reference.frame - 1) % o.every == 0 || reference.frame == o.frames {
                ref_states.push(state(&mut reference)?);
            }
        }
    }

    let mut m = host.create_strict_machine(&o.rom_dir, &o.set, true)?;
    if o.sprites {
        host.install_sprite_groups(&mut m);
    }
    let video = m.roms.video;
    let geometry = Geometry::from_video(&video);
    // SAFETY: SDL video is initialized above; window 0 renders offscreen only.
    let mut gpu = unsafe {
        GpuVideo::new(
            0,
            gpu_config(o.video, geometry, false, o.interp),
            m.graphics_assets.playfield_tiles(),
            m.graphics_assets.sprite_tiles(),
        )
    }?;
    if !o.dump_dir.as_os_str().is_empty() {
        fs::create_dir_all(&o.dump_dir)
            .map_err(|e| format!("Cannot create dump directory: {e}"))?;
    }
    let width = o.video.width(&geometry) as usize;
    let height = o.video.height(&geometry) as usize;
    let mut canonical = vec![0u32; width * height];
    let mut out = vec![0u32; width * height];
    let mut repeat = vec![0u32; width * height];
    let mut schedule = SeededSchedule::new(
        o.seed,
        ScheduleConfig {
            versus: false,
            ..ScheduleConfig::default()
        },
    );
    let mut samples = 0u64;
    let mut paired = 0u64;
    let mut visible = 0u64;
    let mut eligible = 0u64;
    let mut supported = 0u64;
    let mut fallback = 0u64;
    let mut audio_samples = 0u64;
    let mut sprite_draws = 0u64;
    let mut playfield_draws = 0u64;
    let mut text_draws = 0u64;
    let mut moving_samples = 0u64;
    let mut accepted_moving_samples = 0u64;
    let mut visible_moving_samples = 0u64;
    let mut census = MotionInterpolationStats::default();
    let mut audio_crc = 0xffff_ffffu32;
    let mut dumped = false;
    let mut replay_pre = Vec::new();
    let mut replay_post = Vec::new();
    let mut replay_audio: Vec<i16> = Vec::new();
    let mut replay_pixels: Vec<u32> = Vec::new();
    let mut half_visible = 0u64;
    let mut ref_state_idx = 0usize;
    if !o.json_output {
        println!(
            "driver={} seed={} scale={}",
            gpu.driver_name(),
            o.seed,
            o.video.scale
        );
    }
    while m.frame < o.frames {
        let word = schedule.step(m.frame)[0];
        host.apply_gameplay_word(&mut m, word);
        if m.frame + 1 == o.frames {
            replay_pre = state(&mut m)?;
        }
        advance(&mut m)?;
        let frame = m.frame;
        {
            let scene = scene_snapshot(&m)?;
            if scene.fallback {
                fallback += 1;
            } else {
                supported += 1;
            }
            gpu.capture_motion(scene, frame)?;
        }
        let sound = drain_audio_samples(&mut m);
        audio_samples += sound.len() as u64;
        for &sample in &sound {
            for shift in [0u32, 8u32] {
                crc_byte(&mut audio_crc, (sample as u16 >> shift) as u8);
            }
        }
        require!(
            hash(m.native_pixels()) == ref_pixel_crcs[(frame - 1) as usize],
            "Native pixel parity frame {}",
            frame
        );
        if (frame - 1) % o.every != 0 && frame != o.frames {
            continue;
        }
        samples += 1;
        let before = state(&mut m)?;
        let pixels = m.native_pixels().to_vec();
        require!(
            before == ref_states[ref_state_idx],
            "Seeded canonical state parity frame {}",
            frame
        );
        ref_state_idx += 1;
        let mut frame_visible = false;
        {
            let scene = scene_snapshot(&m)?;
            gpu.render(scene, &mut canonical, &RenderRequest::default())?;
            gpu.render(
                scene,
                &mut repeat,
                &RenderRequest {
                    layer_mask: !0u32,
                    ..RenderRequest::default()
                },
            )?;
            require!(
                repeat == canonical,
                "Caller layer-mask high bits must not enable motion sampling"
            );
            gpu.render(
                scene,
                &mut out,
                &RenderRequest {
                    alpha: Some(1.0),
                    ..RenderRequest::default()
                },
            )?;
            require!(out == canonical, "Alpha1 != canonical GPU frame {}", frame);
            gpu.render(
                scene,
                &mut out,
                &RenderRequest {
                    alpha: Some(f32::NAN),
                    ..RenderRequest::default()
                },
            )?;
            require!(
                out == canonical,
                "Nonfinite GPU alpha must snap to canonical"
            );
            const PHASES: [f32; 9] = [
                0.0,
                1.0 / 12.0,
                0.25,
                5.0 / 12.0,
                0.5,
                2.0 / 3.0,
                0.75,
                5.0 / 6.0,
                1.0,
            ];
            for &alpha in &PHASES {
                gpu.render(
                    scene,
                    &mut out,
                    &RenderRequest {
                        alpha: Some(alpha),
                        ..RenderRequest::default()
                    },
                )?;
                let stats = *gpu.last_motion();
                eligible += u64::from(stats.sprites + stats.playfield_rows + stats.text_rows);
                sprite_draws += u64::from(stats.sprites);
                playfield_draws += u64::from(stats.playfield_rows);
                text_draws += u64::from(stats.text_rows);
                if alpha == 0.5 && stats.paired {
                    paired += 1;
                }
                if alpha == 0.5 && stats.paired {
                    let moving = stats.moving_sprites != 0
                        || stats.moving_playfield_rows != 0
                        || stats.moving_text_rows != 0;
                    moving_samples += u64::from(moving);
                    accepted_moving_samples += u64::from(
                        moving
                            && (stats.sprites != 0
                                || stats.playfield_rows != 0
                                || stats.text_rows != 0),
                    );
                    visible_moving_samples += u64::from(moving && out != canonical);
                    census.sprites += stats.sprites;
                    census.moving_sprites += stats.moving_sprites;
                    census.moving_playfield_rows += stats.moving_playfield_rows;
                    census.moving_text_rows += stats.moving_text_rows;
                    census.sprite_group_rejections += stats.sprite_group_rejections;
                    census.sprite_count_rejections += stats.sprite_count_rejections;
                    census.sprite_transform_rejections += stats.sprite_transform_rejections;
                    census.sprite_jump_rejections += stats.sprite_jump_rejections;
                    census.row_control_rejections += stats.row_control_rejections;
                    census.row_transform_rejections += stats.row_transform_rejections;
                    census.row_jump_rejections += stats.row_jump_rejections;
                }
                gpu.render(
                    scene,
                    &mut repeat,
                    &RenderRequest {
                        alpha: Some(alpha),
                        ..RenderRequest::default()
                    },
                )?;
                require!(out == repeat, "Repeated frozen motion draw changed pixels");
                if alpha > 0.0 && alpha < 1.0 && out != canonical {
                    require!(
                        stats.paired && stats.sprites + stats.playfield_rows + stats.text_rows > 0,
                        "Visible motion without eligible paired geometry"
                    );
                    frame_visible = true;
                    if alpha == 0.5 {
                        half_visible += 1;
                    }
                }
                if !dumped && frame_visible && !o.dump_dir.as_os_str().is_empty() {
                    for (p, &phase) in PHASES.iter().enumerate() {
                        gpu.render(
                            scene,
                            &mut repeat,
                            &RenderRequest {
                                alpha: Some(phase),
                                ..RenderRequest::default()
                            },
                        )?;
                        png(
                            &o.dump_dir.join(format!("frame_{frame}_phase_{p}.png")),
                            &repeat,
                            o.video,
                            &geometry,
                        )?;
                        if !o.json_output {
                            println!(
                                "IMAGE frame={} alpha={} crc=0x{:x}",
                                frame,
                                phase,
                                hash(&repeat)
                            );
                        }
                    }
                    png(
                        &o.dump_dir.join(format!("frame_{frame}_canonical.png")),
                        &canonical,
                        o.video,
                        &geometry,
                    )?;
                    dumped = true;
                    png(
                        &o.dump_dir.join(format!("frame_{frame}_native.png")),
                        &pixels,
                        GameVideoOptions::default(),
                        &geometry,
                    )?;
                }
            }
        }
        visible += u64::from(frame_visible);
        let after = state(&mut m)?;
        require!(
            before == after && pixels.as_slice() == m.native_pixels(),
            "GPU presentations mutated serialized state/native pixels"
        );
        if frame == o.frames {
            replay_post = after;
            replay_audio = sound;
            replay_pixels = pixels;
        }
    }
    if !o.dump_dir.as_os_str().is_empty() {
        let final_frame = m.frame;
        {
            let final_scene = scene_snapshot(&m)?;
            for phase in 0..3u32 {
                gpu.render(
                    final_scene,
                    &mut out,
                    &RenderRequest {
                        alpha: Some(phase as f32 / 2.0),
                        ..RenderRequest::default()
                    },
                )?;
                png(
                    &o.dump_dir
                        .join(format!("final_{final_frame}_phase_{phase}.png")),
                    &out,
                    o.video,
                    &geometry,
                )?;
            }
        }
        png(
            &o.dump_dir.join(format!("final_{final_frame}_native.png")),
            m.native_pixels(),
            GameVideoOptions::default(),
            &geometry,
        )?;
    }
    require!(
        paired != 0 && visible != 0 && half_visible != 0 && eligible != 0,
        "No visible paired ROM midpoint motion; use a longer seeded gameplay run"
    );
    {
        let scene = scene_snapshot(&m)?;
        text_sampling(&mut gpu, scene, o.video, &geometry)?;
        gpu.reset_motion();
        gpu.capture_motion(scene, m.frame)?;
        snap(&mut gpu, scene, "reset", &mut canonical, &mut out)?;
        gpu.capture_motion(scene, m.frame + 2)?;
        snap(&mut gpu, scene, "gap", &mut canonical, &mut out)?;
        gpu.capture_motion(scene, m.frame + 2)?;
        snap(&mut gpu, scene, "duplicate frame", &mut canonical, &mut out)?;
        gpu.capture_motion(scene, m.frame - 1)?;
        snap(&mut gpu, scene, "identity", &mut canonical, &mut out)?;
        let mut fallback_scene = scene.clone();
        fallback_scene.fallback = true;
        gpu.capture_motion(&fallback_scene, m.frame)?;
        gpu.capture_motion(scene, m.frame + 1)?;
        snap(
            &mut gpu,
            scene,
            "fallback recovery",
            &mut canonical,
            &mut out,
        )?;
    }
    m.load_state(&replay_pre)?;
    gpu.reset_motion();
    advance(&mut m)?;
    require!(
        drain_audio_samples(&mut m) == replay_audio,
        "State-load replay audio mismatch"
    );
    require!(
        state(&mut m)? == replay_post && replay_pixels.as_slice() == m.native_pixels(),
        "State-load replay canonical state/native pixels mismatch"
    );
    {
        let scene = scene_snapshot(&m)?;
        gpu.capture_motion(scene, m.frame)?;
        snap(
            &mut gpu,
            scene,
            "state-load replay",
            &mut canonical,
            &mut out,
        )?;
    }

    let frame_now = m.frame;
    let native_blocks = m.native_blocks;
    let native_crc = hash(m.native_pixels());
    let state_crc = m.state_crc();
    if o.json_output {
        println!(
            "{{\"status\":\"SUCCESS\",\"frames\":{},\"seed\":{},\"samples\":{},\"supported\":{},\"fallback\":{},\"paired\":{},\"visible_intermediate_frames\":{},\"visible_midpoint_frames\":{},\"eligible_geometry_draws\":{},\"audio_crc\":\"0x{:x}\",\"native_crc\":\"0x{:x}\",\"state_crc\":\"0x{:x}\"}}",
            frame_now,
            o.seed,
            samples,
            supported,
            fallback,
            paired,
            visible,
            half_visible,
            eligible,
            audio_crc ^ 0xffff_ffff,
            native_crc,
            state_crc
        );
    } else {
        println!(
            "SUCCESS frames={} seed={} samples={} supported={} fallback={} paired={} visible_intermediate_frames={} visible_midpoint_frames={} eligible_geometry_draws={} sprite_geometry_draws={} playfield_row_draws={} text_row_draws={} moving_samples={} accepted_moving_samples={} visible_moving_samples={} sprite_groups={} sampled_accepted_sprites={} sampled_moving_sprites={} sampled_moving_pf_rows={} sampled_moving_text_rows={} sprite_group_rejections={} sprite_count_subset={} sprite_transform_rejections={} sprite_jump_rejections={} row_control_rejections={} row_transform_rejections={} row_jump_rejections={} synthetic_phase_grids=halves,twelfths alpha1=exact repeated_draws=exact state_audio_replay=exact reset_gap_duplicate_fallback=snap replay=exact native_blocks={} audio_samples={} audio_crc=0x{:x} native_crc=0x{:x} state_crc=0x{:x}",
            frame_now,
            o.seed,
            samples,
            supported,
            fallback,
            paired,
            visible,
            half_visible,
            eligible,
            sprite_draws,
            playfield_draws,
            text_draws,
            moving_samples,
            accepted_moving_samples,
            visible_moving_samples,
            if o.sprites { "on" } else { "off" },
            census.sprites,
            census.moving_sprites,
            census.moving_playfield_rows,
            census.moving_text_rows,
            census.sprite_group_rejections,
            census.sprite_count_rejections,
            census.sprite_transform_rejections,
            census.sprite_jump_rejections,
            census.row_control_rejections,
            census.row_transform_rejections,
            census.row_jump_rejections,
            native_blocks,
            audio_samples,
            audio_crc ^ 0xffff_ffff,
            native_crc,
            state_crc
        );
    }
    Ok(())
}

/// Entry point for `motion` (the C++ `cmd_motion`). Returns the process exit code.
pub fn cmd_motion(args: &[String], host: &dyn MotionHost) -> i32 {
    let json_flag = args.iter().any(|arg| arg == "--json");
    let outcome = (|| -> Result<(), String> {
        match parse_args(args, host)? {
            Parsed::Help => {
                print!("{HELP}");
                Ok(())
            }
            Parsed::Run(o) => {
                let _sdl = SdlLifetime::new()?;
                run(&o, host)
            }
        }
    })();
    if let Err(error) = outcome {
        eprintln!("MOTION REGRESSION ERROR: {error}");
        if json_flag {
            println!(
                "{{\"status\":\"FAILURE\",\"error\":\"{}\"}}",
                json_escape(&error)
            );
        }
        return 1;
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestHost;

    impl MotionHost for TestHost {
        fn create_strict_machine(
            &self,
            _rom_dir: &Path,
            _set: &str,
            _game_video: bool,
        ) -> Result<Machine, String> {
            Err("test host".to_owned())
        }

        fn install_sprite_groups(&self, _machine: &mut Machine) {}

        fn apply_gameplay_word(&self, _machine: &mut Machine, _word: u16) {}

        fn default_set(&self) -> &str {
            "testset"
        }

        fn default_rom_dir(&self) -> &str {
            "/roms"
        }
    }

    fn parse(args: &[&str]) -> Result<Parsed, String> {
        let args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
        parse_args(&args, &TestHost)
    }

    fn options(args: &[&str]) -> Options {
        match parse(args).expect("valid arguments") {
            Parsed::Run(options) => options,
            Parsed::Help => panic!("expected Run"),
        }
    }

    #[test]
    fn defaults_come_from_the_host() {
        let o = options(&[]);
        assert_eq!(o.rom_dir, PathBuf::from("/roms"));
        assert_eq!(o.set, "testset");
        assert_eq!(o.frames, 4000);
        assert_eq!(o.seed, 12345);
        assert_eq!(o.every, 1);
        assert!(o.sprites);
        assert!(!o.demo);
        assert!(!o.json_output);
        assert_eq!(o.demo_seconds, 30);
        assert_eq!(o.video, GameVideoOptions::default());
        assert_eq!(o.interp, VideoInterpolation::Off);
    }

    #[test]
    fn parses_every_option() {
        let o = options(&[
            "--rom-dir",
            "/other",
            "--dump-dir",
            "/dumps",
            "--frames",
            "12",
            "--seed",
            "0x10",
            "--every",
            "2",
            "--scale",
            "4",
            "--interp",
            "fit",
            "--sprite-groups",
            "off",
            "--json",
            "--demo",
            "--demo-seconds",
            "7",
            "--set",
            "otherset",
        ]);
        assert_eq!(o.rom_dir, PathBuf::from("/other"));
        assert_eq!(o.dump_dir, PathBuf::from("/dumps"));
        assert_eq!(o.frames, 12);
        assert_eq!(o.seed, 16);
        assert_eq!(o.every, 2);
        assert_eq!(o.video.scale, 4);
        assert_eq!(o.interp, VideoInterpolation::Fit);
        assert!(!o.sprites);
        assert!(o.json_output);
        assert!(o.demo);
        assert_eq!(o.demo_seconds, 7);
        assert_eq!(o.set, "otherset");
    }

    #[test]
    fn parses_interpolation_modes() {
        assert_eq!(
            options(&["--interp", "linear"]).interp,
            VideoInterpolation::Linear
        );
        assert_eq!(
            options(&["--interp", "off"]).interp,
            VideoInterpolation::Off
        );
    }

    #[test]
    fn help_is_recognised_in_both_spellings() {
        assert_eq!(parse(&["--help"]), Ok(Parsed::Help));
        assert_eq!(parse(&["-h"]), Ok(Parsed::Help));
    }

    #[test]
    fn rejects_invalid_arguments() {
        assert!(parse(&["--bogus"]).is_err());
        assert!(parse(&["--frames"]).is_err());
        assert!(parse(&["--frames", "-1"]).is_err());
        assert!(parse(&["--frames", "0"]).is_err());
        assert!(parse(&["--every", "0"]).is_err());
        assert!(parse(&["--scale", "0"]).is_err());
        assert!(parse(&["--scale", "9"]).is_err());
        assert!(parse(&["--interp", "cubic"]).is_err());
        assert!(parse(&["--sprite-groups", "yes"]).is_err());
        assert!(parse(&["--demo-seconds", "0"]).is_err());
        assert!(parse(&["--demo-seconds", "3601"]).is_err());
        assert!(parse(&["--frames", "12x"]).is_err());
    }

    fn parse_png(png: &[u8]) -> (u32, u32, Vec<(String, Vec<u8>)>) {
        assert_eq!(&png[..8], &[137, 80, 78, 71, 13, 10, 26, 10]);
        let mut chunks = Vec::new();
        let mut offset = 8;
        while offset < png.len() {
            let len = u32::from_be_bytes(png[offset..offset + 4].try_into().unwrap()) as usize;
            let kind = String::from_utf8(png[offset + 4..offset + 8].to_vec()).unwrap();
            let data = png[offset + 8..offset + 8 + len].to_vec();
            let crc =
                u32::from_be_bytes(png[offset + 8 + len..offset + 12 + len].try_into().unwrap());
            assert_eq!(crc32_update(0, &png[offset + 4..offset + 8 + len]), crc);
            chunks.push((kind, data));
            offset += 12 + len;
        }
        assert_eq!(chunks.last().map(|c| c.0.as_str()), Some("IEND"));
        let ihdr = &chunks[0].1;
        assert_eq!(&chunks[0].0, "IHDR");
        (
            u32::from_be_bytes(ihdr[0..4].try_into().unwrap()),
            u32::from_be_bytes(ihdr[4..8].try_into().unwrap()),
            chunks,
        )
    }

    #[test]
    fn png_encoding_has_valid_header_and_chunk_crcs() {
        // 0xAARRGGBB texels: red, green, blue, opaque white in a 2x2 image.
        let pixels = [0xffff_0000u32, 0xff00_ff00, 0xff00_00ff, 0xffff_ffff];
        let png = encode_png(&pixels, 2, 2);
        let (width, height, chunks) = parse_png(&png);
        assert_eq!((width, height), (2, 2));
        assert_eq!(chunks[0].1, [0, 0, 0, 2, 0, 0, 0, 2, 8, 6, 0, 0, 0]);
        let idat = &chunks[1].1;
        assert_eq!(&chunks[1].0, "IDAT");
        assert_eq!(&idat[..2], &[0x78, 0x01]);
        assert_eq!(
            u32::from_be_bytes(idat[idat.len() - 4..].try_into().unwrap()),
            {
                let mut raw = Vec::new();
                for row in pixels.chunks_exact(2) {
                    raw.push(0);
                    for &pixel in row {
                        raw.extend([
                            (pixel >> 16) as u8,
                            (pixel >> 8) as u8,
                            pixel as u8,
                            (pixel >> 24) as u8,
                        ]);
                    }
                }
                adler32(&raw)
            }
        );
        let expected_raw = {
            let mut raw = vec![0];
            for &pixel in &pixels[..2] {
                raw.extend([
                    (pixel >> 16) as u8,
                    (pixel >> 8) as u8,
                    pixel as u8,
                    (pixel >> 24) as u8,
                ]);
            }
            raw.push(0);
            for &pixel in &pixels[2..] {
                raw.extend([
                    (pixel >> 16) as u8,
                    (pixel >> 8) as u8,
                    pixel as u8,
                    (pixel >> 24) as u8,
                ]);
            }
            raw
        };
        // Stored deflate: 0x78 0x01, final block header, LEN/NLEN, payload, Adler-32.
        let block = &idat[2..];
        assert_eq!(block[0], 1);
        assert_eq!(
            u16::from_le_bytes(block[1..3].try_into().unwrap()) as usize,
            expected_raw.len()
        );
        assert_eq!(&block[5..5 + expected_raw.len()], expected_raw.as_slice());
    }

    #[test]
    fn png_encoding_handles_empty_images() {
        let png = encode_png(&[], 0, 0);
        let (width, height, chunks) = parse_png(&png);
        assert_eq!((width, height), (0, 0));
        assert_eq!(&chunks[1].0, "IDAT");
        // One empty stored block plus the Adler-32 of no bytes.
        assert_eq!(chunks[1].1, [0x78, 0x01, 1, 0, 0, 0xff, 0xff, 0, 0, 0, 1]);
    }
}
