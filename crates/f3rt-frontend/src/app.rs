//! Frontend driver. The host supplies generated game data and the independent video oracle.

#[cfg(feature = "sdl")]
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU16, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use f3rt_machine::machine::{FRAME_PIXELS, PIXEL_CLOCK};
use f3rt_machine::{Machine, MachineConfig};
#[cfg(feature = "sdl")]
use f3rt_video::Geometry;
#[cfg(all(feature = "sdl", feature = "gpu"))]
use f3rt_video::SpriteList;
use f3rt_video::game::SceneSnapshot;
use f3rt_video::gpu::InterpolationFields;
#[cfg(all(feature = "sdl", feature = "gpu"))]
use f3rt_video::gpu::VideoInterpolation;
#[cfg(all(feature = "sdl", feature = "gpu"))]
use f3rt_video::gpu::{GpuVideoConfig, Postprocess, PresentRequest, PresentTiming, RenderRequest};
#[cfg(all(feature = "sdl", feature = "gpu"))]
use f3rt_video::scale::video_scale_for_window;
use f3rt_video::{GameVideoOptions, VideoScaleMode};

use crate::audio_pacer::{AudioPacer, AudioPacerConfig};
use crate::capture_io::WavWriter;
use crate::fast_boot::{FastBootRequest, GameBoot, run_fast_boot};
#[cfg(all(feature = "sdl", feature = "gpu"))]
use crate::frame_slots::SLOT_COUNT;
use crate::frame_slots::{FrameSlots, FrameSnapshot, FrameWriter};
use crate::input::{LOCAL_PLAYER_COUNT, LocalInputWord, apply_local_inputs};
use crate::input_script::InputScript;
use crate::settings::FrontendSettings;
#[cfg(feature = "sdl")]
use crate::settings::InputMapper;

#[cfg(feature = "sdl")]
use crate::imgui_sdl3::Target as UiTarget;
#[cfg(feature = "sdl")]
use crate::sdl::{AudioStream, Gamepads, SdlSession, WindowSize};
#[cfg(feature = "sdl")]
use crate::settings::sdl::scancode;
#[cfg(feature = "sdl")]
use crate::ui::{FrontendUi, UiActionKind, UiState};

/// A loaded ROM set plus the generated host's preference directory.
pub struct LoadedRomSet {
    pub config: MachineConfig,
    pub pref_dir: String,
}

/// Differential oracle bridge (`f3rt::OracleVerifier` in C++). Wave 3 supplies the real one.
pub trait FrontendOracle {
    fn step(&mut self, m: &mut Machine);
    fn oracle_pixels(&self) -> &[u32];
    fn compare_layers(
        &mut self,
        m: &mut Machine,
        frame: u64,
        layer_mask: u32,
    ) -> Result<(), String>;
    fn compare_composite(
        &mut self,
        snapshot: &SceneSnapshot,
        m: &Machine,
        frame: u64,
    ) -> Result<(), String>;
    fn report(&self) -> String;
    fn reset(&mut self);
}

/// Generated/C++ data the frontend needs, with no frontend logic on the host side.
pub trait FrontendHost: Send + Sync {
    fn default_set(&self) -> &str;
    fn default_rom_dir(&self) -> &str;
    fn build_identity(&self) -> &str;
    fn load_roms(&self, rom_dir: &Path, set: &str) -> Result<LoadedRomSet, String>;
    fn register_generated(&self, m: &mut Machine) -> Result<(), String>;
    fn install_game_video(
        &self,
        m: &mut Machine,
        enhancement_overrides: &[String],
        gpu_backend: bool,
    ) -> Result<(), String>;
    fn install_sprite_tracker(
        &self,
        m: &mut Machine,
        enhancement_overrides: &[String],
        gpu_backend: bool,
    );
    fn game_boot(&self) -> Option<GameBoot<'_>>;
    fn create_oracle(&self, m: &Machine) -> Option<Box<dyn FrontendOracle + Send + '_>>;
    /// One line per registered enhancement; the host owns the generated registry.
    fn list_enhancements(&self) -> String {
        "No game enhancements are registered by this host.\n".to_owned()
    }
    /// Opens the optional block-profile/entry-watch/indirect-log session for `m`'s ROMs.
    fn profile_configure(
        &self,
        m: &Machine,
        profile_out: &Path,
        watch_log: &Path,
        watch_entries: &[u32],
        indirect_log: &Path,
    ) -> Result<(), String> {
        let _ = (m, profile_out, watch_log, watch_entries, indirect_log);
        Ok(())
    }
    fn profile_tick(&self) {}
    /// Called once after each emulated frame completed.
    fn profile_frame(&self, frame: u64) {
        let _ = frame;
    }
    fn profile_flush(&self) {}
}

// Preference bits: a CLI flag that was given explicitly wins over the saved config.
const PREF_SCALE: u32 = 1 << 2;
const PREF_BORDER: u32 = 1 << 3;
const PREF_FILTER: u32 = 1 << 4;
const PREF_INTERPOLATION: u32 = 1 << 5;
const PREF_FIELDS: u32 = 1 << 6;
const PREF_VOLUME: u32 = 1 << 8;
const PREF_POSTPROCESS: u32 = 1 << 13;
const PREF_USER_SHADER: u32 = 1 << 14;
const PREF_FAST_BOOT: u32 = 1 << 16;
const PREF_BOOT_CACHE: u32 = 1 << 17;
const PREF_MOTION_INTERP: u32 = 1 << 18;

const MAX_AUDIO_QUEUE_MS: u32 = 50;
const MAX_CATCHUP_MS: u64 = 50;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BackendChoice {
    #[default]
    Auto,
    Cpu,
    Gpu,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VideoBackend {
    Cpu,
    Gpu,
}

/// Parsed command line, before config-file merging.
#[derive(Clone, Debug, Default)]
pub struct Options {
    pub rom_dir: PathBuf,
    pub set: String,
    pub enhancements: Vec<String>,
    pub list_enhancements: bool,
    pub frames: u64,
    pub dump_dir: PathBuf,
    pub dump_start: u64,
    pub dump_every: u64,
    pub eeprom: PathBuf,
    pub fast_boot: bool,
    pub boot_cache: bool,
    pub wav: PathBuf,
    pub profile_out: PathBuf,
    pub inputs: PathBuf,
    pub watch_log: PathBuf,
    pub watch_entries: Vec<u32>,
    pub indirect_log: PathBuf,
    pub config: PathBuf,
    pub volume: f32,
    pub surface: PathBuf,
    pub compare_gpu: bool,
    pub video_diff_layers: u32,
    pub video: GameVideoOptions,
    pub video_scale: String,
    pub video_filter: String,
    pub video_interp: String,
    pub video_interp_fields: String,
    pub video_backend: BackendChoice,
    pub postprocess: String,
    pub user_shader: String,
    pub headless: bool,
    pub sound: bool,
    pub throttle: bool,
    pub motion_interp: bool,
    pub screenshot_frames: Vec<u64>,
    pub open_f1_frame: u64,
    pub chat_open_frame: u64,
    pub chat_close_frame: u64,
    pub chat_send_frames: Vec<(u64, String)>,
    pub preferences: u32,
}

#[derive(Clone, Debug)]
pub enum Parsed {
    Run(Box<Options>),
    Help,
}

fn value<'a>(args: &'a [String], index: &mut usize, arg: &str) -> Result<&'a str, String> {
    *index += 1;
    args.get(*index)
        .map(String::as_str)
        .ok_or_else(|| format!("Missing value for {arg}"))
}

fn number(arg: &str, text: &str) -> Result<u64, String> {
    text.parse::<u64>()
        .map_err(|_| format!("Invalid value for {arg}: {text}"))
}

fn on_off(arg: &str, text: &str) -> Result<bool, String> {
    match text {
        "on" => Ok(true),
        "off" => Ok(false),
        _ => Err(format!("{arg} must be on or off")),
    }
}

fn list_u64(arg: &str, text: &str) -> Result<Vec<u64>, String> {
    text.split(',')
        .map(|part| number(arg, part))
        .collect::<Result<Vec<_>, _>>()
}

fn list_hex(text: &str) -> Result<Vec<u32>, String> {
    text.split(',')
        .map(|part| {
            u32::from_str_radix(part, 16)
                .map_err(|_| format!("Invalid hex value for --watch-entries: {part}"))
        })
        .collect()
}

fn parse_backend(text: &str) -> Result<BackendChoice, String> {
    match text {
        "auto" => Ok(BackendChoice::Auto),
        "cpu" => Ok(BackendChoice::Cpu),
        "gpu" => Ok(BackendChoice::Gpu),
        _ => Err("--video-backend must be auto, cpu or gpu".to_owned()),
    }
}

pub fn parse_args(host: &dyn FrontendHost, args: &[String]) -> Result<Parsed, String> {
    let mut options = Options {
        rom_dir: PathBuf::from(host.default_rom_dir()),
        set: host.default_set().to_owned(),
        dump_start: 1,
        dump_every: 1,
        volume: 1.0,
        video: GameVideoOptions::default(),
        video_scale: "1".to_owned(),
        video_filter: "nearest".to_owned(),
        video_interp: "off".to_owned(),
        video_interp_fields: "geometry".to_owned(),
        video_backend: BackendChoice::Auto,
        postprocess: "off".to_owned(),
        sound: true,
        throttle: true,
        fast_boot: true,
        ..Options::default()
    };
    let mut index = 0;
    while index < args.len() {
        let arg = args[index].clone();
        if arg.starts_with("--netplay-") {
            return Err(
                "Netplay is intentionally disabled in this build; no --netplay-* options are available"
                    .to_owned(),
            );
        }
        match arg.as_str() {
            "--rom-dir" => options.rom_dir = PathBuf::from(value(args, &mut index, &arg)?),
            "--set" => options.set = value(args, &mut index, &arg)?.to_owned(),
            "--enhance" => options
                .enhancements
                .push(value(args, &mut index, &arg)?.to_owned()),
            "--list-enhancements" => options.list_enhancements = true,
            "--frames" => options.frames = number(&arg, value(args, &mut index, &arg)?)?,
            "--dump-dir" => options.dump_dir = PathBuf::from(value(args, &mut index, &arg)?),
            "--dump-start" => options.dump_start = number(&arg, value(args, &mut index, &arg)?)?,
            "--dump-every" => options.dump_every = number(&arg, value(args, &mut index, &arg)?)?,
            "--eeprom" => options.eeprom = PathBuf::from(value(args, &mut index, &arg)?),
            "--fast-boot" => {
                let text = value(args, &mut index, &arg)?.to_owned();
                options.fast_boot = on_off(&arg, &text)?;
                options.preferences |= PREF_FAST_BOOT;
            }
            "--boot-cache" => {
                let text = value(args, &mut index, &arg)?.to_owned();
                options.boot_cache = on_off(&arg, &text)?;
                options.preferences |= PREF_BOOT_CACHE;
            }
            "--wav" => options.wav = PathBuf::from(value(args, &mut index, &arg)?),
            "--profile-out" => options.profile_out = PathBuf::from(value(args, &mut index, &arg)?),
            "--inputs" => options.inputs = PathBuf::from(value(args, &mut index, &arg)?),
            "--watch-log" => options.watch_log = PathBuf::from(value(args, &mut index, &arg)?),
            "--indirect-log" => {
                options.indirect_log = PathBuf::from(value(args, &mut index, &arg)?)
            }
            "--watch-entries" => {
                let text = value(args, &mut index, &arg)?;
                options.watch_entries = list_hex(text)?;
            }
            "--config" => options.config = PathBuf::from(value(args, &mut index, &arg)?),
            "--volume" => {
                let text = value(args, &mut index, &arg)?.to_owned();
                let percent = text
                    .parse::<f32>()
                    .map_err(|_| "--volume must be 0..100".to_owned())?;
                let volume = percent / 100.0;
                if !volume.is_finite() || !(0.0..=1.0).contains(&volume) {
                    return Err("--volume must be 0..100".to_owned());
                }
                options.volume = volume;
                options.preferences |= PREF_VOLUME;
            }
            "--surface" => options.surface = PathBuf::from(value(args, &mut index, &arg)?),
            "--compare-gpu" => options.compare_gpu = true,
            "--video-diff" => options.compare_gpu = true,
            "--video-diff-layers" => {
                let text = value(args, &mut index, &arg)?.to_owned();
                options.video_diff_layers = text
                    .strip_prefix("0x")
                    .or_else(|| text.strip_prefix("0X"))
                    .map_or_else(|| text.parse::<u32>(), |hex| u32::from_str_radix(hex, 16))
                    .map_err(|_| format!("Invalid value for --video-diff-layers: {text}"))?;
            }
            "--video-backend" => {
                options.video_backend = parse_backend(value(args, &mut index, &arg)?)?;
            }
            "--video-scale" => {
                options.video_scale = value(args, &mut index, &arg)?.to_owned();
                options.preferences |= PREF_SCALE;
            }
            "--video-border" => {
                let text = value(args, &mut index, &arg)?.to_owned();
                let border = number(&arg, &text)?;
                if border > u64::from(GameVideoOptions::MAX_BORDER) {
                    return Err("--video-border must be 0..160".to_owned());
                }
                options.video.border = border as u32;
                options.preferences |= PREF_BORDER;
            }
            "--video-filter" => {
                options.video_filter = value(args, &mut index, &arg)?.to_owned();
                options.preferences |= PREF_FILTER;
            }
            "--video-interp" => {
                options.video_interp = value(args, &mut index, &arg)?.to_owned();
                options.preferences |= PREF_INTERPOLATION;
            }
            "--video-interp-fields" => {
                options.video_interp_fields = value(args, &mut index, &arg)?.to_owned();
                options.preferences |= PREF_FIELDS;
            }
            "--motion-interp" => {
                options.motion_interp = true;
                options.preferences |= PREF_MOTION_INTERP;
            }
            "--postprocess" => {
                options.postprocess = value(args, &mut index, &arg)?.to_owned();
                options.preferences |= PREF_POSTPROCESS;
            }
            "--user-shader" => {
                options.user_shader = value(args, &mut index, &arg)?.to_owned();
                options.preferences |= PREF_USER_SHADER;
            }
            "--headless" => options.headless = true,
            "--no-audio" => options.sound = false,
            "--unthrottled" => options.throttle = false,
            "--screenshot-frame" => {
                let text = value(args, &mut index, &arg)?;
                options.screenshot_frames = list_u64(&arg, text)?;
            }
            "--open-f1-frame" => {
                options.open_f1_frame = number(&arg, value(args, &mut index, &arg)?)?;
            }
            "--chat-open-frame" => {
                options.chat_open_frame = number(&arg, value(args, &mut index, &arg)?)?;
            }
            "--chat-close-frame" => {
                options.chat_close_frame = number(&arg, value(args, &mut index, &arg)?)?;
            }
            "--chat-send-frame" => {
                let text = value(args, &mut index, &arg)?.to_owned();
                if let Some((frame, message)) = text.split_once(':') {
                    options
                        .chat_send_frames
                        .push((number(&arg, frame)?, message.to_owned()));
                }
            }
            "--help" => return Ok(Parsed::Help),
            _ => return Err(format!("Unknown argument: {arg}")),
        }
        index += 1;
    }
    Ok(Parsed::Run(Box::new(options)))
}

/// Parsed scale number (`1..=4`, `auto`, `auto-integer`).
pub fn parse_scale(
    scale: &str,
    mode: &mut VideoScaleMode,
    options: &mut GameVideoOptions,
) -> Result<(), String> {
    if scale == "auto" || scale == "auto-integer" {
        *mode = if scale == "auto" {
            VideoScaleMode::Auto
        } else {
            VideoScaleMode::AutoInteger
        };
        options.scale = 1;
        return Ok(());
    }
    let numeric = scale
        .parse::<u32>()
        .map_err(|_| "Video scale must be 1..4, auto or auto-integer".to_owned())?;
    if numeric == 0 || numeric > GameVideoOptions::MAX_SCALE {
        return Err("Video scale must be 1..4, auto or auto-integer".to_owned());
    }
    options.scale = numeric;
    *mode = VideoScaleMode::Fixed;
    Ok(())
}

#[cfg(all(feature = "sdl", feature = "gpu"))]
fn parse_interpolation_mode(mode: &str) -> VideoInterpolation {
    match mode {
        "fit" => VideoInterpolation::Fit,
        "linear" => VideoInterpolation::Linear,
        _ => VideoInterpolation::Off,
    }
}

fn parse_interpolation_fields(value: &str) -> Option<InterpolationFields> {
    match value {
        "none" => Some(InterpolationFields::None),
        "geometry" => Some(InterpolationFields::Geometry),
        "palette" => Some(InterpolationFields::Palette),
        "geometry,palette" | "palette,geometry" => Some(InterpolationFields::All),
        _ => None,
    }
}

#[cfg(feature = "sdl")]
fn interpolation_fields_name(fields: InterpolationFields) -> &'static str {
    match fields {
        InterpolationFields::None => "none",
        InterpolationFields::Geometry => "geometry",
        InterpolationFields::Palette => "palette",
        InterpolationFields::All => "geometry,palette",
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct AudioStats {
    frames: u64,
    peak: i32,
    nonzero: u64,
}

struct Launch {
    settings: FrontendSettings,
    config_dir: Option<PathBuf>,
    #[cfg(feature = "sdl")]
    backend: VideoBackend,
    #[cfg(feature = "gpu")]
    scale_mode: VideoScaleMode,
    #[cfg(feature = "sdl")]
    interpolation_fields: InterpolationFields,
    #[cfg(feature = "sdl")]
    settings_error: String,
    #[cfg(feature = "sdl")]
    config_path: PathBuf,
}

struct Setup<'a> {
    machine: Machine,
    oracle: Option<Box<dyn FrontendOracle + Send + 'a>>,
}

fn help_text() -> String {
    let mut out = String::new();
    out.push_str(
        "f3rt [--rom-dir DIR] [--set SET] [--frames N] [--headless] [--no-audio]\n\
         \x20 [--unthrottled] [--eeprom FILE] [--wav FILE] [--surface BMP]\n\
         \x20 [--fast-boot on|off] [--boot-cache on|off] (host-only boot shortcut; default fast boot on, cache off)\n\
         \x20 [--dump-dir DIR --dump-start N --dump-every N]\n\
         \x20 [--config FILE] [--volume 0..100] (user preferences load first; CLI overrides)\n\
         \x20 [--profile-out FILE] (instrumented build: merged entry counts, atomic flush every 30s and at exit)\n\
         \x20 [--inputs FILE] (host-only script: buttons OR'd with live input, main-RAM pokes; disables fast boot)\n\
         \x20 [--watch-entries HEX,HEX --watch-log FILE] (instrumented build with --profile-out)\n\
         \x20 [--indirect-log FILE] (instrumented build with --profile-out)\n\
         \x20 [--compare-gpu] (developer-only: reads back each GPU frame and compares it to the FDP frame; needs a window, scale 1, border 0)\n\
         \x20 [--video-backend auto|cpu|gpu] [--video-scale 1..4|auto|auto-integer] [--video-border 0..160] [--video-filter nearest|linear]\n\
         \x20 [--enhance NAME=on|off] [--list-enhancements]\n\
         \x20 [--video-interp off|linear|fit] (opt-in GPU line sampling; default off)\n\
         \x20 [--video-interp-fields none|geometry|palette|geometry,palette] (default geometry)\n\
         \x20 [--motion-interp] (experimental GPU temporal motion; default off, one-frame positional latency)\n\
         \x20 [--postprocess off|crt|user] [--user-shader FILE.metal|FILE.spv] (GPU only, default off)\n\
         \x20 GPU presentation defaults: scale 1, border 0, nearest.\n\
         \x20 Auto scales follow window pixels (GPU only); auto-integer uses nearest filtering.\n\
         Arrows: move/dial; Z/X/C: buttons 1/2/3; A/S/D: buttons 4/5/6.\n\
         1/2/3/4: local player start; 5/6/7/8: coin; F3: service; F2: test.\n\
         Players 3/4 and buttons 4/5/6 are offline only; other P3/P4 controls default to unbound.\n\
         F1: menu (pauses solo); F12: screenshot; Escape: close menu or quit.\n\
         F11 or Alt+Enter: toggle fullscreen. Menu includes persisted keyboard/gamepad remapping.\n\
         Netplay is intentionally disabled in this build.\n",
    );
    out
}

/// One emulation command from the presenter thread.
#[cfg(feature = "sdl")]
enum Command {
    Pause,
    Resume,
    Save(PathBuf),
    Load(PathBuf),
    #[cfg(feature = "gpu")]
    SetScale(u32),
}

#[cfg(feature = "sdl")]
struct Reply {
    message: String,
    loaded: bool,
}

#[derive(Default)]
struct LinkState {
    #[cfg(feature = "sdl")]
    commands: Vec<Command>,
    #[cfg(feature = "sdl")]
    replies: Vec<Reply>,
    stop: bool,
    done: bool,
}

/// Hand-off between the emulation thread (writer of every machine access) and the presenter.
struct Link {
    state: Mutex<LinkState>,
    cv: Condvar,
    frames: FrameSlots,
    frames_published: AtomicU64,
    frame: AtomicU64,
    executed: AtomicU64,
    input: [AtomicU16; LOCAL_PLAYER_COUNT],
    deadline: Mutex<Option<Instant>>,
}

impl Link {
    #[cfg(feature = "sdl")]
    fn new() -> Link {
        Link {
            state: Mutex::new(LinkState::default()),
            cv: Condvar::new(),
            frames: FrameSlots::new(),
            frames_published: AtomicU64::new(0),
            frame: AtomicU64::new(0),
            executed: AtomicU64::new(0),
            input: std::array::from_fn(|_| AtomicU16::new(0)),
            deadline: Mutex::new(None),
        }
    }

    #[cfg(feature = "sdl")]
    fn post(&self, command: Command) {
        self.state.lock().expect("link lock").commands.push(command);
        self.cv.notify_all();
    }

    #[cfg(feature = "sdl")]
    fn reply(&self, message: String, loaded: bool) {
        self.state
            .lock()
            .expect("link lock")
            .replies
            .push(Reply { message, loaded });
        self.cv.notify_all();
    }

    #[cfg(feature = "sdl")]
    fn take_commands(&self) -> Vec<Command> {
        std::mem::take(&mut self.state.lock().expect("link lock").commands)
    }

    #[cfg(feature = "sdl")]
    fn take_replies(&self) -> Vec<Reply> {
        std::mem::take(&mut self.state.lock().expect("link lock").replies)
    }

    #[cfg(feature = "sdl")]
    fn request_stop(&self) {
        self.state.lock().expect("link lock").stop = true;
        self.cv.notify_all();
    }

    fn finish(&self) {
        self.state.lock().expect("link lock").done = true;
        self.cv.notify_all();
    }

    #[cfg(feature = "sdl")]
    fn finished(&self) -> bool {
        self.state.lock().expect("link lock").done
    }

    fn stopped(&self) -> bool {
        self.state.lock().expect("link lock").stop
    }

    fn publish_notify(&self, frame_boundary: bool, wait_for_reader: bool) {
        if frame_boundary {
            self.frames_published.fetch_add(1, Ordering::Relaxed);
        }
        let mut state = self.state.lock().expect("link lock");
        self.cv.notify_all();
        if wait_for_reader {
            while !state.stop && self.frames.unseen() {
                state = self.cv.wait(state).expect("link lock");
            }
        }
    }

    #[cfg(feature = "sdl")]
    fn notify_reader(&self) {
        let _state = self.state.lock().expect("link lock");
        self.cv.notify_all();
    }

    #[cfg(feature = "gpu")]
    fn restate(&self, scale: u32) {
        self.frames.restate(scale);
        self.cv.notify_all();
    }

    /// Wakes for a new frame, a reply, stop/done, or shortly before the next frame deadline.
    #[cfg(feature = "sdl")]
    fn wait_for_work(&self, timeout: Duration) {
        const INPUT_MARGIN: Duration = Duration::from_millis(2);
        let now = Instant::now();
        let mut until = now + timeout;
        if let Some(deadline) = *self.deadline.lock().expect("deadline lock") {
            let sample = deadline.checked_sub(INPUT_MARGIN).unwrap_or(deadline);
            if sample > now && sample < until {
                until = sample;
            }
        }
        let state = self.state.lock().expect("link lock");
        let wait = until
            .saturating_duration_since(now)
            .max(Duration::from_nanos(1));
        let _guard = self.cv.wait_timeout_while(state, wait, |state| {
            !(state.done || self.frames.unseen() || !state.replies.is_empty())
        });
    }
}

#[cfg(feature = "sdl")]
struct StopEmulation<'a>(&'a Link);

#[cfg(feature = "sdl")]
impl Drop for StopEmulation<'_> {
    fn drop(&mut self) {
        self.0.request_stop();
    }
}

struct FinishEmulation<'a>(Option<&'a Link>);

impl Drop for FinishEmulation<'_> {
    fn drop(&mut self) {
        if let Some(link) = self.0 {
            link.finish();
        }
    }
}

fn fill_snapshot(
    writer: &mut FrameWriter<'_>,
    machine: &mut Machine,
    epoch: u64,
    scale: u32,
    scheduled: Instant,
) {
    let frame = machine.frame;
    let cpu = writer.scene().is_none();
    let slot: &mut FrameSnapshot = writer.slot();
    slot.frame = frame;
    slot.epoch = epoch;
    slot.scale = scale;
    slot.start = Some(scheduled);
    if cpu {
        let pixels = machine.native_pixels();
        slot.pixels.clear();
        slot.pixels.extend_from_slice(pixels);
    }
}

fn crc32_pixels(pixels: &[u32]) -> u32 {
    let mut bytes = Vec::with_capacity(pixels.len() * 4);
    for pixel in pixels {
        bytes.extend_from_slice(&pixel.to_le_bytes());
    }
    f3rt_machine::crc32::crc32(&bytes)
}

/// Emulation side of the driver. Owned by one thread (the main thread when headless).
struct Emulator<'a> {
    host: &'a dyn FrontendHost,
    options: &'a Options,
    link: Option<&'a Link>,
    machine: Machine,
    oracle: Option<Box<dyn FrontendOracle + Send + 'a>>,
    input_script: Option<InputScript>,
    wav: Option<WavWriter>,
    #[cfg(feature = "sdl")]
    audio: Option<&'a AudioStream<'a>>,
    pacer: AudioPacer,
    stats: Arc<Mutex<AudioStats>>,
    samples: Vec<i16>,
    #[cfg(feature = "sdl")]
    snapshot_options: GameVideoOptions,
    frames: u64,
    executed: u64,
    epoch: u64,
    emu_scale: u32,
    menu_paused: bool,
    halted: bool,
    headless: bool,
    pace: bool,
    frame_time: Duration,
    next_frame: Instant,
    clock_resyncs: u64,
    compare_gpu: bool,
    video_diff_layers: u32,
    gpu_fdp_frames: u64,
    motion_totals: Option<MotionTotals>,
}

#[derive(Clone, Copy, Debug, Default)]
struct MotionTotals {
    native_frames: u64,
    presentations: u64,
    intermediates: u64,
    history_resets: u64,
    min_alpha: f32,
    max_alpha: f32,
    elapsed: f64,
}

impl<'a> Emulator<'a> {
    fn run(mut self) -> (Self, Option<String>) {
        let _finish = FinishEmulation(self.link);
        let result = self.run_inner();
        (self, result.err())
    }

    fn run_inner(&mut self) -> Result<(), String> {
        let mut was_halted = false;
        while !self.finished() {
            self.host.profile_tick();
            #[cfg(feature = "sdl")]
            if let Some(link) = self.link {
                for command in link.take_commands() {
                    self.apply(command);
                }
            }
            self.halted = self.menu_paused;
            if was_halted && !self.halted {
                self.epoch += 1;
                self.next_frame = Instant::now();
            }
            was_halted = self.halted;
            let stepped = if self.halted {
                false
            } else {
                self.step_local()?
            };
            if !stepped {
                self.idle();
            }
        }
        Ok(())
    }

    fn finished(&self) -> bool {
        if self.link.is_some_and(Link::stopped) {
            return true;
        }
        self.frames != 0 && self.executed >= self.frames
    }

    fn begin_unpublished(&self) -> Option<FrameWriter<'a>> {
        self.link.map(|link| link.frames.begin())
    }

    fn verify_frame(&mut self, captured: Option<&SceneSnapshot>) -> Result<(), String> {
        let Some(oracle) = self.oracle.as_mut() else {
            return Ok(());
        };
        oracle.step(&mut self.machine);
        let frame = self.machine.frame;
        let snapshot = match captured {
            Some(scene) => scene,
            None => self
                .machine
                .game_video
                .as_ref()
                .map(|video| video.scene_snapshot())
                .ok_or_else(|| "Game video is not installed".to_owned())?,
        };
        oracle.compare_composite(snapshot, &self.machine, frame)?;
        if self.video_diff_layers != 0 {
            oracle.compare_layers(&mut self.machine, frame, self.video_diff_layers)?;
        }
        Ok(())
    }

    fn step_local(&mut self) -> Result<bool, String> {
        if self.pace && Instant::now() < self.next_frame {
            return Ok(false);
        }
        let mut local: [LocalInputWord; LOCAL_PLAYER_COUNT] = [0; LOCAL_PLAYER_COUNT];
        if !self.headless
            && let Some(link) = self.link
        {
            for (player, word) in local.iter_mut().enumerate() {
                *word = link.input[player].load(Ordering::Relaxed);
            }
        }
        if let Some(script) = self.input_script.as_mut() {
            let scripted = script.words(self.machine.frame + 1);
            for (word, scripted) in local.iter_mut().zip(scripted) {
                *word |= scripted;
            }
        }
        let mut writer = self.begin_unpublished();
        let scheduled = if self.pace {
            self.next_frame
        } else {
            Instant::now()
        };
        apply_local_inputs(&mut self.machine, &local);
        if let Some(script) = self.input_script.as_ref() {
            let next_frame = self.machine.frame + 1;
            script.poke(&mut self.machine, next_frame);
        }
        let target = writer.as_mut().and_then(FrameWriter::scene_mut);
        if !self.machine.run_frame_into(target)? {
            return Err(format!("CPU halted at {}", self.machine.cpu.pc));
        }
        self.host.profile_frame(self.machine.frame);
        self.verify_frame(writer.as_ref().and_then(|w| w.scene()))?;
        self.finish_frame(writer, scheduled)?;
        Ok(true)
    }

    fn finish_frame(
        &mut self,
        writer: Option<FrameWriter<'_>>,
        scheduled: Instant,
    ) -> Result<(), String> {
        self.executed += 1;
        if let Some(link) = self.link {
            link.frame.store(self.machine.frame, Ordering::Relaxed);
            link.executed.store(self.executed, Ordering::Relaxed);
        }
        if let Some(mut writer) = writer {
            if self.pace
                && let Some(link) = self.link
            {
                *link.deadline.lock().expect("deadline lock") =
                    Some(self.next_frame + self.frame_time);
            }
            fill_snapshot(
                &mut writer,
                &mut self.machine,
                self.epoch,
                self.emu_scale,
                scheduled,
            );
            if let Some(oracle) = self.oracle.as_ref()
                && let Some(scene) = writer.scene_mut()
            {
                let pixels = oracle.oracle_pixels();
                let count = scene.native_pixels.len().min(pixels.len());
                scene.native_pixels[..count].copy_from_slice(&pixels[..count]);
            }
            writer.publish();
            if let Some(link) = self.link {
                link.publish_notify(true, self.compare_gpu);
            }
        }
        if !self.options.dump_dir.as_os_str().is_empty()
            && self.machine.frame >= self.options.dump_start
            && (self.machine.frame - self.options.dump_start)
                .is_multiple_of(self.options.dump_every)
        {
            crate::capture_io::dump_machine(&mut self.machine, &self.options.dump_dir)?;
        }
        self.drain_ready()?;
        if self.pace {
            self.next_frame += self.frame_time;
            let now = Instant::now();
            if now.saturating_duration_since(self.next_frame)
                > Duration::from_millis(MAX_CATCHUP_MS)
            {
                self.next_frame = now;
                self.clock_resyncs += 1;
                self.epoch += 1;
            }
        }
        Ok(())
    }

    #[cfg(feature = "sdl")]
    fn publish_jump(&mut self, writer: Option<FrameWriter<'_>>) {
        self.epoch += 1;
        self.next_frame = Instant::now();
        let Some(mut writer) = writer else {
            return;
        };
        if let Some(link) = self.link {
            link.frame.store(self.machine.frame, Ordering::Relaxed);
            *link.deadline.lock().expect("deadline lock") = Some(self.next_frame);
        }
        fill_snapshot(
            &mut writer,
            &mut self.machine,
            self.epoch,
            self.emu_scale,
            self.next_frame,
        );
        writer.publish();
        if let Some(link) = self.link {
            link.publish_notify(false, self.compare_gpu);
        }
    }

    #[cfg(feature = "sdl")]
    fn apply(&mut self, command: Command) {
        if let Err(error) = self.apply_inner(command)
            && let Some(link) = self.link
        {
            link.reply(error, false);
        }
    }

    #[cfg(feature = "sdl")]
    fn apply_inner(&mut self, command: Command) -> Result<(), String> {
        match command {
            Command::Pause => self.menu_paused = true,
            Command::Resume => self.menu_paused = false,
            #[cfg(feature = "gpu")]
            Command::SetScale(scale) => {
                self.emu_scale = scale;
                if self.menu_paused
                    && let Some(link) = self.link
                {
                    link.restate(scale);
                }
            }
            Command::Save(path) => {
                crate::state::state_slot(
                    &mut self.machine,
                    &path,
                    self.snapshot_options.scale,
                    self.snapshot_options.border,
                    true,
                )?;
                if let Some(link) = self.link {
                    link.reply(format!("Saved {}", path.display()), false);
                }
            }
            Command::Load(path) => {
                let mut writer = self.begin_unpublished();
                crate::state::load_slot_into(
                    &mut self.machine,
                    &path,
                    self.snapshot_options.scale,
                    self.snapshot_options.border,
                    writer.as_mut().and_then(FrameWriter::scene_mut),
                )?;
                if let Some(oracle) = self.oracle.as_mut() {
                    oracle.reset();
                }
                self.clear_audio()?;
                self.publish_jump(writer);
                if let Some(link) = self.link {
                    link.reply(format!("Loaded {}", path.display()), true);
                }
            }
        }
        Ok(())
    }

    fn idle(&mut self) {
        let Some(link) = self.link else {
            return;
        };
        let now = Instant::now();
        *link.deadline.lock().expect("deadline lock") =
            if self.pace && !self.halted && self.next_frame > now {
                Some(self.next_frame)
            } else {
                None
            };
        let state = link.state.lock().expect("link lock");
        let ready = |state: &LinkState| {
            #[cfg(feature = "sdl")]
            if !state.commands.is_empty() {
                return true;
            }
            state.stop
        };
        if self.pace && !self.halted && now < self.next_frame {
            let wait = (self.next_frame - now).max(Duration::from_nanos(1));
            let _guard = link
                .cv
                .wait_timeout_while(state, wait, |state| !ready(state));
        } else {
            let _guard = link.cv.wait_while(state, |state| !ready(state));
        }
    }

    fn handle_audio_chunk(&mut self, count: usize) -> Result<(), String> {
        let data = &self.samples[..count * 2];
        {
            let mut stats = self.stats.lock().expect("audio stats lock");
            stats.frames += count as u64;
            for &sample in data {
                stats.peak = stats.peak.max(i32::from(sample).abs());
                stats.nonzero += u64::from(sample != 0);
            }
        }
        if let Some(wav) = self.wav.as_mut() {
            wav.append(data)?;
        }
        #[cfg(feature = "sdl")]
        if let Some(stream) = self.audio {
            let action = self.pacer.before_push(stream.queued_frames()?, count);
            if action.drop_backlog {
                stream.clear()?;
            }
            stream.lead_silence(action.lead_silence_frames)?;
            stream.put(data)?;
            let ratio = self.pacer.after_push(stream.queued_frames()?);
            if self.options.throttle {
                stream.set_ratio(ratio as f32)?;
            }
        }
        Ok(())
    }

    fn drain_ready(&mut self) -> Result<(), String> {
        loop {
            let half = self.samples.len() / 2;
            let count = self.machine.audio_render_ready(&mut self.samples, half);
            if count == 0 {
                return Ok(());
            }
            self.handle_audio_chunk(count)?;
        }
    }

    fn drain_final(&mut self) {
        loop {
            let half = self.samples.len() / 2;
            let count = self.machine.audio_render(&mut self.samples, half);
            if count == 0 {
                break;
            }
            let _ = self.handle_audio_chunk(count);
        }
    }

    #[cfg(feature = "sdl")]
    fn clear_audio(&mut self) -> Result<(), String> {
        if let Some(stream) = self.audio {
            stream.clear()?;
        }
        self.pacer.reset();
        Ok(())
    }

    fn finalize(mut self) -> Result<(), String> {
        self.drain_final();
        if let Some(mut wav) = self.wav.take() {
            wav.finish()?;
        }
        if !self.options.eeprom.as_os_str().is_empty() {
            self.machine.save_eeprom(&self.options.eeprom)?;
        }
        if let Some(video) = self.machine.game_video.as_ref() {
            let mut report = String::new();
            video.report(&mut report);
            print!("{report}");
        }
        let sprites = self.machine.sprite_summary();
        if !sprites.is_empty() {
            print!("{sprites}");
        }
        self.host.profile_flush();
        let stats = *self.stats.lock().expect("audio stats lock");
        let pixels = self.machine.native_pixels();
        let frame_crc = crc32_pixels(pixels);
        let audio_stats = self.machine.audio_performance_stats();
        let state_crc = self.machine.state_crc();
        println!(
            "set={} frames={} pc=0x{:x} frame_crc=0x{:x} steps={} native_blocks={} audio_frames={} audio_peak={} nonzero_samples={}",
            self.options.set,
            self.machine.frame,
            self.machine.cpu.pc,
            frame_crc,
            self.machine.cpu.steps,
            self.machine.native_blocks,
            stats.frames,
            stats.peak,
            stats.nonzero,
        );
        if let Some(oracle) = self.oracle.as_ref() {
            print!("{}", oracle.report());
        }
        if self.options.compare_gpu {
            println!(
                "GPU-VS-FDP frames={} pixel_mismatches=0",
                self.gpu_fdp_frames
            );
        }
        if let Some(totals) = self.motion_totals {
            let percent = if totals.presentations != 0 {
                100.0 * totals.intermediates as f64 / totals.presentations as f64
            } else {
                0.0
            };
            println!(
                "MOTION-TOTAL native_frames={} drawable_submissions={} interpolated_submissions={} history_resets={} interpolated_pct={:.1} alpha_min={:.1} alpha_max={:.1} elapsed_seconds={:.3}",
                totals.native_frames,
                totals.presentations,
                totals.intermediates,
                totals.history_resets,
                percent,
                totals.min_alpha,
                totals.max_alpha,
                totals.elapsed,
            );
        }
        println!(
            "hle_commands={} hle_rendered_frames={} hle_voices_started={} hle_voices_active={}",
            audio_stats.commands,
            audio_stats.rendered_frames,
            audio_stats.voices_started,
            audio_stats.voices_active,
        );
        let pacing = *self.pacer.stats();
        if pacing.queue_samples != 0 {
            let rate = f64::from(self.machine.audio_sample_rate());
            eprintln!(
                "f3rt: pacing clock_resyncs={} audio_queue_drops={} queued_ms mean={:.3} max={:.3}",
                self.clock_resyncs,
                pacing.drops,
                1000.0 * pacing.queue_sum as f64 / pacing.queue_samples as f64 / rate,
                1000.0 * pacing.queue_max as f64 / rate,
            );
        }
        println!("FINAL state_crc=0x{state_crc:08x}");
        Ok(())
    }
}

struct FastBootContext<'a> {
    host: &'a dyn FrontendHost,
    options: &'a Options,
    settings: &'a FrontendSettings,
    config_dir: Option<&'a Path>,
    headless: bool,
}

fn fast_boot_active(options: &Options, settings: &FrontendSettings, headless: bool) -> bool {
    let explicit = options.preferences & PREF_FAST_BOOT != 0 && options.fast_boot;
    ((!headless && settings.fast_boot) || explicit)
        && !options.compare_gpu
        && options.wav.as_os_str().is_empty()
        && options.dump_dir.as_os_str().is_empty()
        && options.profile_out.as_os_str().is_empty()
        && options.inputs.as_os_str().is_empty()
}

fn run_fast_boot_if_active(
    context: FastBootContext<'_>,
    machine: &mut Machine,
    stats: &Arc<Mutex<AudioStats>>,
    cancelled: Option<crate::fast_boot::CancelCheck<'_>>,
) -> Result<Option<(u64, bool)>, String> {
    let FastBootContext {
        host,
        options,
        settings,
        config_dir,
        headless,
    } = context;
    let Some(boot) = host.game_boot() else {
        return Ok(None);
    };
    if !fast_boot_active(options, settings, headless) {
        return Ok(None);
    }
    let mut request = FastBootRequest {
        snapshot: options.video,
        frame_budget: options.frames,
        ..FastBootRequest::default()
    };
    if let Some(directory) = config_dir {
        if options.eeprom.as_os_str().is_empty() && machine.roms.factory_eeprom.is_empty() {
            request.eeprom_init = directory
                .join("eeprom")
                .join(format!("{}-init.bin", options.set));
        }
        if settings.boot_cache && options.eeprom.as_os_str().is_empty() {
            request.boot_cache = directory
                .join("boot")
                .join(format!("{}.state", options.set));
        }
    }
    let shared = Arc::clone(stats);
    request.audio = Some(Box::new(move |chunk: &[i16]| {
        let mut stats = shared.lock().expect("audio stats lock");
        stats.frames += chunk.len() as u64 / 2;
        for &sample in chunk {
            stats.peak = stats.peak.max(i32::from(sample).abs());
            stats.nonzero += u64::from(sample != 0);
        }
    }));
    request.cancelled = cancelled;
    let result = run_fast_boot(machine, &boot, request)?;
    println!(
        "fast_boot frames={} ms={:.3} source={} eeprom={}",
        result.frames, result.ms, result.source, result.eeprom
    );
    Ok(Some((machine.frame, result.cache_loaded)))
}

fn run_headless(
    host: &dyn FrontendHost,
    options: &Options,
    launch: Launch,
    setup: Setup<'_>,
) -> Result<(), String> {
    let Setup {
        mut machine,
        oracle,
        ..
    } = setup;
    let audio_rate = machine.audio_sample_rate();
    let stats = Arc::new(Mutex::new(AudioStats::default()));
    let wav = if options.wav.as_os_str().is_empty() {
        None
    } else {
        Some(WavWriter::new(&options.wav, audio_rate)?)
    };
    let mut input_script = if options.inputs.as_os_str().is_empty() {
        None
    } else {
        Some(InputScript::load(&options.inputs.to_string_lossy())?)
    };
    let (executed, _cache_loaded) = run_fast_boot_if_active(
        FastBootContext {
            host,
            options,
            settings: &launch.settings,
            config_dir: launch.config_dir.as_deref(),
            headless: true,
        },
        &mut machine,
        &stats,
        None,
    )?
    .unwrap_or((0, false));
    let frame_time =
        Duration::from_nanos(1_000_000_000u64 * u64::from(FRAME_PIXELS) / u64::from(PIXEL_CLOCK));
    let emulator = Emulator {
        host,
        options,
        link: None,
        machine,
        oracle,
        input_script: input_script.take(),
        wav,
        #[cfg(feature = "sdl")]
        audio: None,
        pacer: AudioPacer::new(AudioPacerConfig {
            rate: audio_rate,
            target_frames: 0,
            max_queue_ms: MAX_AUDIO_QUEUE_MS,
            throttle: options.throttle,
        }),
        stats,
        samples: vec![0; 8192],
        #[cfg(feature = "sdl")]
        snapshot_options: options.video,
        frames: options.frames,
        executed,
        epoch: 0,
        emu_scale: options.video.scale,
        menu_paused: false,
        halted: false,
        headless: true,
        pace: false,
        frame_time,
        next_frame: Instant::now(),
        clock_resyncs: 0,
        compare_gpu: options.compare_gpu,
        video_diff_layers: options.video_diff_layers,
        gpu_fdp_frames: 0,
        motion_totals: None,
    };
    let (emulator, error) = emulator.run();
    if let Some(error) = error {
        return Err(error);
    }
    emulator.finalize()
}

#[cfg(feature = "gpu")]
struct MotionReadout {
    begin: Instant,
    native: u64,
    submissions: u64,
    intermediate: u64,
    moving_inbetween: u64,
    moving_intermediate: u64,
    sampled_pairs: u64,
    moving_pairs: u64,
    resets: u64,
    census: f3rt_video::gpu::MotionInterpolationStats,
    min_alpha: f32,
    max_alpha: f32,
}

#[cfg(all(feature = "sdl", feature = "gpu"))]
impl MotionReadout {
    fn new() -> MotionReadout {
        MotionReadout {
            begin: Instant::now(),
            native: 0,
            submissions: 0,
            intermediate: 0,
            moving_inbetween: 0,
            moving_intermediate: 0,
            sampled_pairs: 0,
            moving_pairs: 0,
            resets: 0,
            census: f3rt_video::gpu::MotionInterpolationStats::default(),
            min_alpha: 1.0,
            max_alpha: 0.0,
        }
    }

    fn observe(&mut self, stats: &f3rt_video::gpu::MotionInterpolationStats, new_pair: bool) {
        self.submissions += 1;
        let moving = stats.moving_sprites > 0
            || stats.moving_playfield_rows > 0
            || stats.moving_text_rows > 0;
        let accepted = stats.sprites > 0 || stats.playfield_rows > 0 || stats.text_rows > 0;
        let between = stats.paired && stats.alpha > 0.0 && stats.alpha < 1.0;
        if between && accepted {
            self.intermediate += 1;
        }
        if between && moving {
            self.moving_inbetween += 1;
        }
        if between && moving && accepted {
            self.moving_intermediate += 1;
        }
        if stats.paired {
            self.min_alpha = self.min_alpha.min(stats.alpha);
            self.max_alpha = self.max_alpha.max(stats.alpha);
        }
        if !new_pair {
            return;
        }
        self.sampled_pairs += 1;
        if moving {
            self.moving_pairs += 1;
        }
        let census = &mut self.census;
        census.sprites += stats.sprites;
        census.playfield_rows += stats.playfield_rows;
        census.text_rows += stats.text_rows;
        census.moving_sprites += stats.moving_sprites;
        census.moving_playfield_rows += stats.moving_playfield_rows;
        census.moving_text_rows += stats.moving_text_rows;
        census.rejected_sprites += stats.rejected_sprites;
        census.rejected_rows += stats.rejected_rows;
        census.sprite_count_rejections += stats.sprite_count_rejections;
        census.sprite_group_rejections += stats.sprite_group_rejections;
        census.sprite_transform_rejections += stats.sprite_transform_rejections;
        census.sprite_jump_rejections += stats.sprite_jump_rejections;
        census.row_control_rejections += stats.row_control_rejections;
        census.row_transform_rejections += stats.row_transform_rejections;
        census.row_jump_rejections += stats.row_jump_rejections;
    }

    fn report(&mut self, gpu: &f3rt_video::gpu::GpuVideo) {
        let seconds = self.begin.elapsed().as_secs_f64().max(f64::MIN_POSITIVE);
        let percent = |n: u64, d: u64| {
            if d == 0 {
                0.0
            } else {
                100.0 * n as f64 / d as f64
            }
        };
        println!(
            "MOTION display_hz={:.1} requested_display_hz={:.1} display_callback_hz={:.1} scanout_hz=unknown drawable_submissions_s={:.1} native_s={:.1} interpolated_pct={:.1} moving_interpolated_pct={:.1} moving_inbetweens={} sampled_native_pairs={} moving_native_pairs={} history_resets={} alpha={:.1}:{:.1}",
            gpu.display_hz(),
            gpu.requested_display_hz(),
            gpu.display_callback_hz(),
            self.submissions as f64 / seconds,
            self.native as f64 / seconds,
            percent(self.intermediate, self.submissions),
            percent(self.moving_intermediate, self.moving_inbetween),
            self.moving_inbetween,
            self.sampled_pairs,
            self.moving_pairs,
            self.resets,
            self.min_alpha,
            self.max_alpha,
        );
        let census = &self.census;
        println!(
            "MOTION-CANDIDATES moving_sprites={} moving_pf_rows={} moving_text_rows={} accepted_sprites={} accepted_pf_rows={} accepted_text_rows={} rejected_sprites={} sprite_group={} sprite_count_subset={} sprite_transform={} sprite_jump={} rejected_rows={} row_control={} row_transform={} row_jump={}",
            census.moving_sprites,
            census.moving_playfield_rows,
            census.moving_text_rows,
            census.sprites,
            census.playfield_rows,
            census.text_rows,
            census.rejected_sprites,
            census.sprite_group_rejections,
            census.sprite_count_rejections,
            census.sprite_transform_rejections,
            census.sprite_jump_rejections,
            census.rejected_rows,
            census.row_control_rejections,
            census.row_transform_rejections,
            census.row_jump_rejections,
        );
        *self = MotionReadout::new();
    }
}

#[cfg(feature = "sdl")]
fn run_windowed(
    host: &dyn FrontendHost,
    options: &Options,
    launch: Launch,
    setup: Setup<'_>,
) -> Result<(), String> {
    let Launch {
        mut settings,
        backend,
        #[cfg(feature = "gpu")]
        mut scale_mode,
        interpolation_fields,
        settings_error,
        config_path,
        config_dir,
    } = launch;
    let Setup {
        mut machine,
        oracle,
    } = setup;
    let geometry = Geometry::from_video(&machine.roms.video);
    let frame_width = options.video.width(&geometry);
    let frame_height = options.video.height(&geometry);
    let rotation = machine.roms.video.rotation;
    let portrait = matches!(rotation, 90 | 270);
    let (display_width, display_height) = if portrait {
        (frame_height, frame_width)
    } else {
        (frame_width, frame_height)
    };
    let video_options = options.video;
    #[cfg(feature = "gpu")]
    let mut video_options = video_options;
    #[cfg(feature = "gpu")]
    let mut automatic_scale = scale_mode != VideoScaleMode::Fixed;
    let frame_time =
        Duration::from_nanos(1_000_000_000u64 * u64::from(FRAME_PIXELS) / u64::from(PIXEL_CLOCK));
    let mut quit = false;
    let sdl = SdlSession::new(true, options.sound)?;
    let title = format!("f3rt — {}", options.set);
    let window;
    let cpu;
    let ui_target;
    #[cfg(feature = "gpu")]
    let mut gpu;

    if backend == VideoBackend::Gpu {
        #[cfg(not(feature = "gpu"))]
        return Err("--video-backend gpu requires a GPU-enabled build".to_owned());
        #[cfg(feature = "gpu")]
        {
            let height = if portrait { display_height * 3 } else { 696 };
            window = sdl.window(
                &title,
                WindowSize::new(display_width * 3, height),
                true,
                automatic_scale,
            )?;
            if automatic_scale {
                let size = window.pixel_size()?;
                video_options.scale = video_scale_for_window(
                    scale_mode,
                    size.width,
                    size.height,
                    video_options.border,
                    portrait,
                    &geometry,
                );
            }
            let config = GpuVideoConfig {
                options: video_options,
                geometry,
                linear: options.video_filter == "linear",
                vsync: options.throttle,
                interpolation: parse_interpolation_mode(&options.video_interp),
                fields: interpolation_fields,
                rotation,
            };
            let mut video = window.gpu(config, &machine.graphics_assets)?;
            video.set_scale_mode(scale_mode);
            if options.postprocess != "off" {
                let preset = if options.postprocess == "crt" {
                    Postprocess::Crt
                } else {
                    Postprocess::User
                };
                video.set_postprocess(preset, &options.user_shader)?;
            }
            ui_target = UiTarget::Gpu {
                window: window.clone(),
                device: video.device(),
            };
            gpu = Some(video);
            cpu = None;
        }
    } else {
        let renderer = sdl.renderer(
            &title,
            WindowSize::new(display_width * 3, display_height * 3),
            WindowSize::new(display_width, display_height),
        )?;
        let texture = renderer.create_texture(
            WindowSize::new(frame_width, frame_height),
            options.video_filter == "linear",
        )?;
        window = renderer.window().clone();
        ui_target = UiTarget::Cpu(renderer.clone());
        cpu = Some((renderer, texture));
        #[cfg(feature = "gpu")]
        {
            gpu = None;
        }
    }

    let audio = options
        .sound
        .then(|| sdl.playback(machine.audio_sample_rate(), settings.volume))
        .transpose()?;
    let audio_target_frames = if let Some(stream) = &audio {
        let rate = machine.audio_sample_rate();
        let period = stream.period_frames(rate)?;
        let emulated_frame = u64::from(rate) * u64::from(FRAME_PIXELS) / u64::from(PIXEL_CLOCK);
        (2 * period + emulated_frame) as usize
    } else {
        0
    };
    let size = window.pixel_size()?;
    let mut input = InputMapper::new(&settings);
    let mut ui = FrontendUi::new(ui_target, settings.clone());
    println!(
        "window_open video_driver={} renderer={} internal={}x{} pixels={}x{} scale={} filter={} interp={} interp_fields={}",
        sdl.driver(),
        if cpu.is_some() { "cpu" } else { "enhanced" },
        display_width,
        display_height,
        size.width,
        size.height,
        video_options.scale,
        options.video_filter,
        options.video_interp,
        interpolation_fields_name(interpolation_fields),
    );
    if options.motion_interp {
        let hz = window.display_mode().map_or(0.0, |mode| mode.refresh_rate);
        println!(
            "motion_interp=on display_hz={:.0} emulation_hz={:.3} temporal_pacing={}",
            hz,
            f64::from(PIXEL_CLOCK) / f64::from(FRAME_PIXELS),
            if options.throttle {
                "display"
            } else {
                "unthrottled-current"
            },
        );
    }
    let wav = if options.wav.as_os_str().is_empty() {
        None
    } else {
        Some(WavWriter::new(&options.wav, machine.audio_sample_rate())?)
    };
    let input_script = if options.inputs.as_os_str().is_empty() {
        None
    } else {
        Some(InputScript::load(&options.inputs.to_string_lossy())?)
    };
    let mut ui_state = UiState {
        active_postprocess: options.postprocess.clone(),
        set: options.set.clone(),
        message: settings_error,
        netplay_own_name: settings.netplay_name.clone(),
        ..UiState::default()
    };
    let stats = Arc::new(Mutex::new(AudioStats::default()));
    let mut gamepads = Gamepads::default();
    let boot = run_fast_boot_if_active(
        FastBootContext {
            host,
            options,
            settings: &settings,
            config_dir: config_dir.as_deref(),
            headless: false,
        },
        &mut machine,
        &stats,
        Some(Box::new(|| {
            while let Some(event) = sdl.poll() {
                if event.quit() {
                    quit = true;
                }
                if let Some(input_event) = gamepads.input(&sdl, &event) {
                    input.process_event(&input_event, true);
                }
            }
            quit
        })),
    )?;
    let executed = boot.map_or(0, |(frames, _)| frames);
    if boot.is_some_and(|(_, cache_loaded)| cache_loaded) {
        input.release();
        if let Some(stream) = audio.as_ref() {
            stream.clear()?;
        }
    }
    let pacer = AudioPacer::new(AudioPacerConfig {
        rate: machine.audio_sample_rate(),
        target_frames: audio_target_frames,
        max_queue_ms: MAX_AUDIO_QUEUE_MS,
        throttle: options.throttle,
    });
    let link = Link::new();
    link.frame.store(machine.frame, Ordering::Relaxed);
    #[cfg(feature = "gpu")]
    if gpu.is_some() {
        let video = machine.roms.video;
        let snapshots: [Box<SceneSnapshot>; SLOT_COUNT] =
            std::array::from_fn(|_| Box::new(SceneSnapshot::new(&video)));
        link.frames.attach_snapshots(snapshots);
    }
    #[cfg(feature = "gpu")]
    let mut gpu_fdp_frames = 0u64;
    std::thread::scope(|scope| -> Result<(), String> {
        let link_ref: &Link = &link;
        let emulator = Emulator {
            host,
            options,
            link: Some(link_ref),
            machine,
            oracle,
            input_script,
            wav,
            audio: audio.as_ref(),
            pacer,
            stats: Arc::clone(&stats),
            samples: vec![0; 8192],
            snapshot_options: options.video,
            frames: options.frames,
            executed,
            epoch: 0,
            emu_scale: video_options.scale,
            menu_paused: false,
            halted: false,
            headless: false,
            pace: options.throttle,
            frame_time,
            next_frame: Instant::now(),
            clock_resyncs: 0,
            compare_gpu: options.compare_gpu,
            video_diff_layers: options.video_diff_layers,
            gpu_fdp_frames: 0,
            motion_totals: None,
        };
        let handle = scope.spawn(move || emulator.run());
        let stop = StopEmulation(link_ref);
        let mut menu_sent = false;
        let mut menu_opened = false;
        let mut screenshot_pending = false;
        let mut surface_saved = false;
        let mut surface_valid = false;
        let mut screenshots_taken: HashSet<u64> = HashSet::new();
        let mut chat_opened = false;
        let mut chat_closed = false;
        #[cfg(feature = "gpu")]
        let mut gpu_fdp_readback: Vec<u32> = Vec::new();
        #[cfg(feature = "gpu")]
        let session_start = Instant::now();
        #[cfg(feature = "gpu")]
        let mut motion_presentation = gpu.is_some() && settings.motion_interp;
        #[cfg(feature = "gpu")]
        let mut motion_capture_pending = false;
        #[cfg(feature = "gpu")]
        let mut motion_present_period = if motion_presentation {
            let hz = gpu.as_ref().map_or(0.0, |gpu| gpu.display_hz());
            if hz > 0.0 {
                Duration::from_nanos((1e9 / hz) as u64)
            } else {
                frame_time
            }
        } else {
            frame_time
        };
        #[cfg(feature = "gpu")]
        let mut next_motion_present = Instant::now();
        #[cfg(feature = "gpu")]
        let mut seen_epoch = 0u64;
        #[cfg(feature = "gpu")]
        let mut native_counted = 0u64;
        #[cfg(feature = "gpu")]
        let mut gpu_scale = video_options.scale;
        #[cfg(feature = "gpu")]
        let mut motion_readout = MotionReadout::new();
        #[cfg(feature = "gpu")]
        let mut motion_presentations = 0u64;
        #[cfg(feature = "gpu")]
        let mut motion_intermediates = 0u64;
        #[cfg(feature = "gpu")]
        let mut motion_history_resets = 0u64;
        #[cfg(feature = "gpu")]
        let mut motion_min_alpha = 1.0f32;
        #[cfg(feature = "gpu")]
        let mut motion_max_alpha = 0.0f32;
        #[cfg(feature = "gpu")]
        let mut motion_pair_pending = false;
        #[cfg(feature = "gpu")]
        let mut scale_changes = 0u64;
        #[cfg(feature = "gpu")]
        let mut observed_size = size;
        #[cfg(feature = "gpu")]
        let mut scale_pending = false;
        #[cfg(feature = "gpu")]
        let mut scale_pending_since = Instant::now();
        #[cfg(feature = "gpu")]
        let mut scale_last_resize = Instant::now();

        let loop_result = (|| -> Result<(), String> {
            while !quit {
                let mut refresh = false;
                while let Some(event) = sdl.poll() {
                    if event.quit() {
                        quit = true;
                    }
                    let was_open = ui.open();
                    let consumed = ui.process_event(&event)?;
                    if let Some(input_event) = gamepads.input(&sdl, &event) {
                        input.process_event(&input_event, consumed || ui.open());
                    }
                    if was_open != ui.open() {
                        input.release();
                        refresh = true;
                    }
                    if let Some(key) = event.key_down()
                        && !key.repeat
                    {
                        if !consumed && key.scancode == scancode::ESCAPE {
                            quit = true;
                        }
                        if key.scancode == scancode::F11
                            || (key.scancode == scancode::RETURN && key.alt)
                        {
                            window.toggle_fullscreen()?;
                            input.release();
                            refresh = true;
                        }
                    }
                    refresh |= event.redraw();
                    #[cfg(feature = "gpu")]
                    if motion_presentation && event.display_changed() {
                        let hz = gpu.as_ref().map_or(0.0, |gpu| gpu.display_hz());
                        motion_present_period = if hz > 0.0 {
                            Duration::from_nanos((1e9 / hz) as u64)
                        } else {
                            frame_time
                        };
                        next_motion_present = Instant::now();
                    }
                }
                for reply in link_ref.take_replies() {
                    ui_state.message = reply.message;
                    if reply.loaded {
                        input.release();
                        refresh = true;
                    }
                }
                let emulated_frame = link_ref.frame.load(Ordering::Relaxed);
                if options.open_f1_frame != 0
                    && emulated_frame >= options.open_f1_frame
                    && !menu_opened
                {
                    menu_opened = true;
                    ui.set_open(true)?;
                }
                if options.chat_open_frame != 0
                    && !chat_opened
                    && emulated_frame >= options.chat_open_frame
                {
                    chat_opened = true;
                    ui.open_chat()?;
                }
                if options.chat_close_frame != 0
                    && !chat_closed
                    && emulated_frame >= options.chat_close_frame
                {
                    chat_closed = true;
                    ui.close_chat();
                }
                ui_state.netplay_own_name = settings.netplay_name.clone();
                ui_state.status = if ui.open() {
                    format!("Solo paused at frame {emulated_frame}")
                } else {
                    "Solo".to_owned()
                };
                ui.draw(&ui_state)?;
                if ui.open() != menu_sent {
                    menu_sent = ui.open();
                    input.release();
                    refresh = true;
                    link_ref.post(if menu_sent {
                        Command::Pause
                    } else {
                        Command::Resume
                    });
                }
                for action in ui.take_actions() {
                    let applied = (|| -> Result<(), String> {
                        match action.kind {
                            UiActionKind::Screenshot => screenshot_pending = true,
                            UiActionKind::SaveState | UiActionKind::LoadState => {
                                if config_path.as_os_str().is_empty() {
                                    return Err(
                                        "No user config path; supply --config FILE".to_owned()
                                    );
                                }
                                let base = config_dir
                                    .clone()
                                    .unwrap_or_else(|| std::env::current_dir().unwrap_or_default());
                                let path = base
                                    .join("states")
                                    .join(format!("{}-{}.f3state", options.set, action.slot));
                                link_ref.post(if action.kind == UiActionKind::SaveState {
                                    Command::Save(path)
                                } else {
                                    Command::Load(path)
                                });
                            }
                            UiActionKind::ApplySettings => {
                                settings.clone_from(ui.settings());
                                input.configure(&settings);
                                if let Some(stream) = audio.as_ref() {
                                    stream.set_gain(settings.volume)?;
                                }
                                #[cfg(feature = "gpu")]
                                if backend == VideoBackend::Gpu
                                    && let Some(gpu) = gpu.as_mut()
                                {
                                    let mut requested = video_options;
                                    parse_scale(
                                        &settings.video_scale,
                                        &mut scale_mode,
                                        &mut requested,
                                    )?;
                                    automatic_scale = scale_mode != VideoScaleMode::Fixed;
                                    if automatic_scale {
                                        let size = window.pixel_size()?;
                                        requested.scale = video_scale_for_window(
                                            scale_mode,
                                            size.width,
                                            size.height,
                                            video_options.border,
                                            portrait,
                                            &geometry,
                                        );
                                    }
                                    if requested.scale != video_options.scale {
                                        link_ref.post(Command::SetScale(requested.scale));
                                        video_options.scale = requested.scale;
                                        scale_changes += 1;
                                    }
                                    gpu.set_scale_mode(scale_mode);
                                    gpu.set_linear(settings.filter == "linear");
                                    let fields =
                                        parse_interpolation_fields(&settings.interpolation_fields)
                                            .ok_or_else(|| {
                                                "Invalid interpolation fields".to_owned()
                                            })?;
                                    gpu.set_interpolation(
                                        parse_interpolation_mode(&settings.interpolation),
                                        fields,
                                    )?;
                                    if settings.motion_interp != motion_presentation {
                                        motion_presentation = settings.motion_interp;
                                        let hz = if motion_presentation {
                                            gpu.display_hz()
                                        } else {
                                            0.0
                                        };
                                        motion_present_period = if hz > 0.0 {
                                            Duration::from_nanos((1e9 / hz) as u64)
                                        } else {
                                            frame_time
                                        };
                                        motion_pair_pending = false;
                                        next_motion_present = Instant::now();
                                        gpu.reset_motion();
                                        motion_history_resets += 1;
                                        motion_readout.resets += 1;
                                        motion_capture_pending = true;
                                    }
                                }
                                if let Some((_, texture)) = cpu.as_ref() {
                                    texture.set_filter(settings.filter == "linear")?;
                                }
                                refresh = true;
                            }
                            UiActionKind::ApplyPostprocess => {
                                #[cfg(not(feature = "gpu"))]
                                return Err(
                                    "Post-processing requires a GPU-enabled window".to_owned()
                                );
                                #[cfg(feature = "gpu")]
                                {
                                    let gpu = gpu.as_mut().ok_or_else(|| {
                                        "Post-processing requires a GPU-enabled window".to_owned()
                                    })?;
                                    let requested = ui.settings();
                                    let preset = match requested.postprocess.as_str() {
                                        "off" => Postprocess::Off,
                                        "crt" => Postprocess::Crt,
                                        _ => Postprocess::User,
                                    };
                                    gpu.set_postprocess(preset, &requested.user_shader)?;
                                    ui_state
                                        .active_postprocess
                                        .clone_from(&requested.postprocess);
                                    ui_state.message = format!(
                                        "Post-processing applied: {}",
                                        requested.postprocess
                                    );
                                    refresh = true;
                                }
                            }
                            UiActionKind::SavePreferences => {
                                let mut error = String::new();
                                if !crate::settings::save_frontend_settings(
                                    &config_path.to_string_lossy(),
                                    ui.settings(),
                                    &mut error,
                                ) {
                                    return Err(error);
                                }
                                ui_state.message =
                                    format!("Preferences saved to {}", config_path.display());
                            }
                            UiActionKind::NetplayHost | UiActionKind::NetplayJoin => {
                                ui_state.message =
                                    "Netplay is intentionally disabled in this build".to_owned();
                            }
                            UiActionKind::NetplayCancel | UiActionKind::NetplayLocal => {
                                ui_state.message =
                                    "Netplay is intentionally disabled in this build".to_owned();
                                input.release();
                                refresh = true;
                            }
                        }
                        Ok(())
                    })();
                    if let Err(error) = applied {
                        ui_state.message = error;
                    }
                }
                if quit {
                    break;
                }
                let draw_menu = ui.open() || ui.chat_visible();
                let menu = ui.open();
                for player in 0..LOCAL_PLAYER_COUNT {
                    link_ref.input[player]
                        .store(if menu { 0 } else { input.word(player) }, Ordering::Relaxed);
                }
                #[cfg(feature = "gpu")]
                let motion_paced = motion_presentation
                    && options.throttle
                    && gpu.is_some()
                    && !draw_menu
                    && !screenshot_pending;
                #[cfg(not(feature = "gpu"))]
                let motion_paced = false;
                #[cfg(feature = "gpu")]
                if motion_paced {
                    let paced = gpu.as_mut().is_some_and(|gpu| gpu.pace_motion());
                    if !paced {
                        let state = link_ref.state.lock().expect("link lock");
                        let wait = next_motion_present
                            .saturating_duration_since(Instant::now())
                            .max(Duration::from_nanos(1));
                        let _guard = link_ref
                            .cv
                            .wait_timeout_while(state, wait, |state| !state.done);
                        next_motion_present += motion_present_period;
                        let now = Instant::now();
                        if next_motion_present <= now {
                            next_motion_present = now + motion_present_period;
                        }
                    }
                }
                let finished = link_ref.finished();
                let mut fresh = false;
                let shot = link_ref.frames.take(&mut fresh);
                if fresh {
                    link_ref.notify_reader();
                }
                if let Some(shot) = shot.as_ref()
                    && fresh
                {
                    for &frame in &options.screenshot_frames {
                        if shot.frame() >= frame && screenshots_taken.insert(frame) {
                            screenshot_pending = true;
                            break;
                        }
                    }
                }
                let capture_final = finished
                    && shot.is_some()
                    && !surface_saved
                    && !options.surface.as_os_str().is_empty()
                    && options.frames != 0
                    && link_ref.executed.load(Ordering::Relaxed) == options.frames;
                #[cfg(feature = "gpu")]
                if let (Some(gpu), Some(shot)) = (gpu.as_mut(), shot.as_ref()) {
                    if fresh && shot.epoch() != seen_epoch {
                        seen_epoch = shot.epoch();
                        gpu.reset_motion();
                        motion_history_resets += 1;
                        motion_readout.resets += 1;
                        motion_capture_pending = true;
                    }
                    if shot.scale() != gpu_scale {
                        gpu.set_scale(shot.scale())?;
                        gpu_scale = shot.scale();
                    }
                    if motion_presentation && (fresh || motion_capture_pending) {
                        let guard = shot.scene();
                        if let Some(scene) = guard.as_ref().and_then(|guard| guard.get()) {
                            gpu.capture_motion(scene, shot.frame())?;
                        }
                        motion_capture_pending = false;
                        motion_pair_pending = true;
                    }
                    if motion_presentation {
                        let published = link_ref.frames_published.load(Ordering::Relaxed);
                        motion_readout.native += published - native_counted;
                        native_counted = published;
                    }
                }
                if let Some(shot) = shot.as_ref()
                    && (fresh
                        || refresh
                        || draw_menu
                        || screenshot_pending
                        || capture_final
                        || (motion_paced && surface_valid))
                {
                    let submitted;
                    let mut screenshot_path: Option<PathBuf> = None;
                    if screenshot_pending {
                        let base = config_dir
                            .clone()
                            .unwrap_or_else(|| std::env::current_dir().unwrap_or_default());
                        let stamp = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map_or(0, |elapsed| elapsed.as_nanos());
                        let path = base.join("screenshots").join(format!(
                            "{}-{}-{}.png",
                            options.set,
                            shot.frame(),
                            stamp
                        ));
                        if let Some(parent) = path.parent() {
                            std::fs::create_dir_all(parent).map_err(|error| {
                                format!("Cannot create screenshot directory: {error}")
                            })?;
                        }
                        screenshot_path = Some(path);
                    }
                    if let Some((renderer, texture)) = cpu.as_ref() {
                        if fresh || refresh || !surface_valid {
                            texture.update(shot.pixels())?;
                        }
                        texture.draw(rotation)?;
                        ui.render_cpu();
                        if capture_final || screenshot_pending {
                            let surface = renderer.read_surface()?;
                            if capture_final {
                                surface.save_bmp(&options.surface)?;
                            }
                            if let Some(path) = screenshot_path.as_ref() {
                                surface.save_png(path)?;
                            }
                        }
                        renderer.present()?;
                        submitted = true;
                    } else {
                        #[cfg(not(feature = "gpu"))]
                        unreachable!("SDL-only builds initialize a CPU renderer");
                        #[cfg(feature = "gpu")]
                        {
                            let gpu = gpu.as_mut().expect("GPU presentation owns a renderer");
                            if automatic_scale {
                                let size = window.pixel_size()?;
                                let width = size.width;
                                let height = size.height;
                                let now = Instant::now();
                                if width != observed_size.width || height != observed_size.height {
                                    observed_size = size;
                                    if !scale_pending {
                                        scale_pending_since = now;
                                    }
                                    scale_pending = true;
                                    scale_last_resize = now;
                                }
                                if scale_pending
                                    && (now.saturating_duration_since(scale_last_resize)
                                        >= Duration::from_millis(100)
                                        || now.saturating_duration_since(scale_pending_since)
                                            >= Duration::from_millis(250))
                                {
                                    scale_pending = false;
                                    let target = video_scale_for_window(
                                        scale_mode,
                                        width,
                                        height,
                                        video_options.border,
                                        portrait,
                                        &geometry,
                                    );
                                    let previous = video_options.scale;
                                    if target != previous {
                                        link_ref.post(Command::SetScale(target));
                                        video_options.scale = target;
                                        scale_changes += 1;
                                    }
                                    println!(
                                        "video_scale pixels={}x{} previous={} scale={} changes={} debounce_ms={:.1}",
                                        width,
                                        height,
                                        previous,
                                        target,
                                        scale_changes,
                                        now.saturating_duration_since(scale_pending_since)
                                            .as_secs_f64()
                                            * 1000.0,
                                    );
                                }
                            }
                            let scene_guard = shot.scene().expect("GPU frame has a scene slot");
                            let scene = scene_guard.get().expect("GPU scene storage is attached");
                            let compare = options.compare_gpu && fresh && !motion_presentation;
                            if compare {
                                let width = video_options.width(&geometry);
                                let height = video_options.height(&geometry);
                                gpu_fdp_readback.resize((width * height) as usize, 0);
                                let enhanced = scene.presents_enhanced_sprites();
                                let request = RenderRequest {
                                    sprites: if enhanced {
                                        SpriteList::Canonical
                                    } else {
                                        SpriteList::Presented
                                    },
                                    ..RenderRequest::default()
                                };
                                gpu.render(scene, &mut gpu_fdp_readback, &request)?;
                                let fdp = &scene.native_pixels;
                                if gpu_fdp_readback.len() != fdp.len() {
                                    return Err("GPU/FDP comparison size mismatch".to_owned());
                                }
                                let mut mismatches = 0usize;
                                let mut first = 0usize;
                                for (index, &pixel) in fdp.iter().enumerate() {
                                    if gpu_fdp_readback[index] != pixel {
                                        if mismatches == 0 {
                                            first = index;
                                        }
                                        mismatches += 1;
                                    }
                                }
                                gpu_fdp_frames += 1;
                                if mismatches != 0 {
                                    return Err(format!(
                                        "GPU vs FDP frame {}: {} pixel mismatches; first ({},{}) gpu=0x{:x} fdp=0x{:x}",
                                        shot.frame(),
                                        mismatches,
                                        first % Geometry::NATIVE_WIDTH as usize,
                                        first / Geometry::NATIVE_WIDTH as usize,
                                        gpu_fdp_readback[first],
                                        fdp[first],
                                    ));
                                }
                            }
                            let timing = if motion_presentation {
                                PresentTiming::Live {
                                    frame_start: shot.start().unwrap_or_else(Instant::now),
                                    period: frame_time,
                                }
                            } else {
                                PresentTiming::Canonical
                            };
                            let capture =
                                screenshot_path.as_ref().map(|path| path.to_string_lossy());
                            let request = PresentRequest {
                                wait: !options.throttle
                                    || capture_final
                                    || screenshot_pending
                                    || compare
                                    || (motion_presentation && draw_menu),
                                timing,
                                capture_path: capture.as_deref(),
                                ..PresentRequest::default()
                            };
                            let mut overlay =
                                |target: f3rt_video::gpu::OverlayTarget<'_>| ui.render_gpu(target);
                            submitted = gpu.present(
                                scene,
                                &request,
                                if draw_menu { Some(&mut overlay) } else { None },
                            )?;
                            if capture_final {
                                gpu.save_surface(&options.surface.to_string_lossy())?;
                            }
                            if submitted && motion_presentation {
                                motion_presentations += 1;
                                let stats = gpu.last_motion();
                                motion_readout.observe(stats, motion_pair_pending);
                                motion_pair_pending = false;
                                if stats.paired {
                                    motion_min_alpha = motion_min_alpha.min(stats.alpha);
                                    motion_max_alpha = motion_max_alpha.max(stats.alpha);
                                    if stats.alpha > 0.0
                                        && stats.alpha < 1.0
                                        && stats.sprites + stats.playfield_rows + stats.text_rows
                                            > 0
                                    {
                                        motion_intermediates += 1;
                                    }
                                }
                            }
                            if motion_presentation
                                && motion_readout.begin.elapsed() >= Duration::from_secs(2)
                            {
                                motion_readout.report(gpu);
                            }
                        }
                    }
                    surface_valid |= submitted;
                    if capture_final {
                        surface_saved = true;
                    }
                    if submitted && let Some(path) = screenshot_path {
                        ui_state.message = format!("Screenshot saved to {}", path.display());
                        println!("SCREENSHOT_SAVED {}", path.display());
                        screenshot_pending = false;
                    }
                }
                if finished {
                    break;
                }
                if !motion_paced {
                    link_ref.wait_for_work(Duration::from_millis(8));
                }
            }
            Ok(())
        })();
        drop(stop);
        let joined = handle
            .join()
            .map_err(|_| "Emulation thread panicked".to_owned())?;
        let (emulator, emulation_error) = joined;
        #[cfg(feature = "gpu")]
        let mut emulator = emulator;
        loop_result?;
        if let Some(error) = emulation_error {
            return Err(error);
        }
        #[cfg(feature = "gpu")]
        {
            emulator.gpu_fdp_frames = gpu_fdp_frames;
        }
        #[cfg(feature = "gpu")]
        if motion_presentation {
            emulator.motion_totals = Some(MotionTotals {
                native_frames: emulator.executed,
                presentations: motion_presentations,
                intermediates: motion_intermediates,
                history_resets: motion_history_resets,
                min_alpha: motion_min_alpha,
                max_alpha: motion_max_alpha,
                elapsed: session_start.elapsed().as_secs_f64(),
            });
        }
        emulator.finalize()
    })
}

#[cfg(not(feature = "sdl"))]
fn run_windowed(
    _host: &dyn FrontendHost,
    _options: &Options,
    _launch: Launch,
    _setup: Setup<'_>,
) -> Result<(), String> {
    Err("This build has no SDL support; use --headless".to_owned())
}

pub fn run_frontend(host: &dyn FrontendHost, args: &[String]) -> Result<(), String> {
    let parsed = parse_args(host, args)?;
    let mut options = match parsed {
        Parsed::Help => {
            print!("{}", help_text());
            return Ok(());
        }
        Parsed::Run(options) => *options,
    };
    if options.list_enhancements {
        print!("{}", host.list_enhancements());
        return Ok(());
    }
    if options.rom_dir.as_os_str().is_empty() || options.dump_every == 0 {
        return Err("--rom-dir required; --dump-every must be positive".to_owned());
    }
    if options.headless && options.frames == 0 {
        return Err("Headless execution requires --frames".to_owned());
    }
    if options.compare_gpu && options.headless {
        return Err("--compare-gpu requires a window".to_owned());
    }
    let backend = resolve_backend(&options)?;
    if options.compare_gpu && backend == VideoBackend::Cpu {
        return Err(if cfg!(feature = "gpu") {
            "--compare-gpu requires a GPU-enabled window".to_owned()
        } else {
            "--compare-gpu requires a GPU-enabled build".to_owned()
        });
    }
    if options.watch_entries.is_empty() != options.watch_log.as_os_str().is_empty() {
        return Err("--watch-entries and --watch-log go together".to_owned());
    }

    let loaded = host.load_roms(&options.rom_dir, &options.set)?;
    let mut config_path = options.config.clone();
    if config_path.as_os_str().is_empty() {
        config_path = if loaded.pref_dir.is_empty() {
            PathBuf::from(crate::settings::default_config_path(&options.set))
        } else {
            PathBuf::from(&loaded.pref_dir).join("settings.cfg")
        };
    }
    let mut settings = FrontendSettings::default();
    let mut settings_error = String::new();
    if !config_path.as_os_str().is_empty()
        && !crate::settings::load_frontend_settings(
            &config_path.to_string_lossy(),
            &mut settings,
            &mut settings_error,
        )
    {
        eprintln!(
            "f3rt: ignoring config {}: {settings_error}",
            config_path.display()
        );
    }

    let launch = merge_preferences(
        &mut options,
        settings,
        &config_path,
        settings_error,
        backend,
    )?;

    let mut machine = Machine::new(loaded.config)?;
    host.profile_configure(
        &machine,
        &options.profile_out,
        &options.watch_log,
        &options.watch_entries,
        &options.indirect_log,
    )?;
    host.register_generated(&mut machine)?;
    host.install_game_video(
        &mut machine,
        &options.enhancements,
        backend == VideoBackend::Gpu,
    )?;
    let oracle = if options.compare_gpu {
        Some(
            host.create_oracle(&machine)
                .ok_or_else(|| "--compare-gpu requires a game oracle".to_owned())?,
        )
    } else {
        None
    };
    host.install_sprite_tracker(
        &mut machine,
        &options.enhancements,
        backend == VideoBackend::Gpu,
    );
    if !options.dump_dir.as_os_str().is_empty() {
        machine.enable_sprite_writers();
    }
    if !options.eeprom.as_os_str().is_empty() {
        machine
            .load_eeprom(&options.eeprom)
            .map_err(|error| format!("{}: {error}", options.eeprom.display()))?;
    }
    let setup = Setup { machine, oracle };
    if options.headless {
        run_headless(host, &options, launch, setup)
    } else {
        run_windowed(host, &options, launch, setup)
    }
}

/// Thin `main()` replacement for generated hosts.
pub fn run_frontend_main(host: &dyn FrontendHost) -> i32 {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run_frontend(host, &args) {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("f3rt: {error}");
            1
        }
    }
}

fn resolve_backend(options: &Options) -> Result<VideoBackend, String> {
    match options.video_backend {
        BackendChoice::Cpu => Ok(VideoBackend::Cpu),
        BackendChoice::Gpu => {
            #[cfg(not(feature = "gpu"))]
            {
                Err("--video-backend gpu requires a GPU-enabled build".to_owned())
            }
            #[cfg(feature = "gpu")]
            {
                if options.headless {
                    Err("--video-backend gpu requires a window".to_owned())
                } else {
                    Ok(VideoBackend::Gpu)
                }
            }
        }
        BackendChoice::Auto => {
            if !options.headless && cfg!(feature = "gpu") {
                Ok(VideoBackend::Gpu)
            } else {
                Ok(VideoBackend::Cpu)
            }
        }
    }
}

fn merge_preferences(
    value: &mut Options,
    mut settings: FrontendSettings,
    config_path: &Path,
    _settings_error: String,
    backend: VideoBackend,
) -> Result<Launch, String> {
    if value.preferences & PREF_SCALE != 0 {
        settings.video_scale = value.video_scale.clone();
    } else {
        value.video_scale = settings.video_scale.clone();
    }
    if value.preferences & PREF_BORDER != 0 {
        settings.border = value.video.border;
    } else {
        value.video.border = settings.border;
    }
    if value.preferences & PREF_FILTER != 0 {
        settings.filter = value.video_filter.clone();
    } else {
        value.video_filter = settings.filter.clone();
    }
    if value.preferences & PREF_INTERPOLATION != 0 {
        settings.interpolation = value.video_interp.clone();
    } else {
        value.video_interp = settings.interpolation.clone();
    }
    if value.preferences & PREF_FIELDS != 0 {
        settings.interpolation_fields = value.video_interp_fields.clone();
    } else {
        value.video_interp_fields = settings.interpolation_fields.clone();
    }
    if value.preferences & PREF_POSTPROCESS != 0 {
        settings.postprocess = value.postprocess.clone();
    } else {
        value.postprocess = settings.postprocess.clone();
    }
    if value.preferences & PREF_USER_SHADER != 0 {
        settings.user_shader = value.user_shader.clone();
    } else {
        value.user_shader = settings.user_shader.clone();
    }
    if value.preferences & PREF_VOLUME != 0 {
        settings.volume = value.volume;
    } else {
        value.volume = settings.volume;
    }
    if value.preferences & PREF_FAST_BOOT != 0 {
        settings.fast_boot = value.fast_boot;
    } else {
        value.fast_boot = settings.fast_boot;
    }
    if value.preferences & PREF_BOOT_CACHE != 0 {
        settings.boot_cache = value.boot_cache;
    } else {
        value.boot_cache = settings.boot_cache;
    }
    if value.preferences & PREF_MOTION_INTERP != 0 {
        settings.motion_interp = value.motion_interp;
    } else {
        value.motion_interp = settings.motion_interp;
    }
    if backend == VideoBackend::Cpu {
        if value.preferences & PREF_SCALE == 0 {
            value.video_scale = "1".to_owned();
        }
        if value.preferences & PREF_BORDER == 0 {
            value.video.border = 0;
        }
        if value.preferences & PREF_FILTER == 0 {
            value.video_filter = "nearest".to_owned();
        }
        if value.preferences & PREF_INTERPOLATION == 0 {
            value.video_interp = "off".to_owned();
        }
        if value.preferences & PREF_FIELDS == 0 {
            value.video_interp_fields = "geometry".to_owned();
        }
        if value.preferences & PREF_MOTION_INTERP == 0 {
            value.motion_interp = false;
        }
    } else if value.compare_gpu {
        if value.preferences & PREF_SCALE == 0 {
            value.video_scale = "1".to_owned();
        }
        if value.preferences & PREF_BORDER == 0 {
            value.video.border = 0;
        }
        if value.preferences & PREF_INTERPOLATION == 0 {
            value.video_interp = "off".to_owned();
        }
        if value.preferences & PREF_MOTION_INTERP == 0 {
            value.motion_interp = false;
        }
    }
    let mut scale_mode = VideoScaleMode::Fixed;
    let mut video = value.video;
    parse_scale(&value.video_scale, &mut scale_mode, &mut video)?;
    if value.video_filter != "nearest" && value.video_filter != "linear" {
        return Err("--video-filter must be nearest or linear".to_owned());
    }
    if backend == VideoBackend::Cpu && (video.expanded() || value.video_filter != "nearest") {
        return Err("Scale, border and filter options require a GPU-enabled window".to_owned());
    }
    let automatic_scale = scale_mode != VideoScaleMode::Fixed;
    if automatic_scale && backend != VideoBackend::Gpu {
        return Err("--video-scale auto/auto-integer requires a GPU-enabled window".to_owned());
    }
    if !matches!(value.video_interp.as_str(), "off" | "linear" | "fit") {
        return Err("--video-interp must be off, linear or fit".to_owned());
    }
    if value.video_interp != "off" && backend != VideoBackend::Gpu {
        return Err("--video-interp requires a GPU-enabled window".to_owned());
    }
    if value.motion_interp && backend != VideoBackend::Gpu {
        return Err("--motion-interp requires a GPU-enabled window".to_owned());
    }
    if value.compare_gpu
        && (video.expanded()
            || automatic_scale
            || value.video_interp != "off"
            || value.motion_interp)
    {
        return Err(
            "--compare-gpu reads back the GPU frame and compares it to the FDP frame pixel for \
             pixel: it needs a window, --video-scale 1, --video-border 0, --video-interp off and \
             no --motion-interp"
                .to_owned(),
        );
    }
    if !matches!(value.postprocess.as_str(), "off" | "crt" | "user") {
        return Err("--postprocess must be off, crt or user".to_owned());
    }
    if value.postprocess != "off" && backend != VideoBackend::Gpu {
        eprintln!("f3rt: post-processing requires a GPU-enabled window");
    }
    let _interpolation_fields =
        parse_interpolation_fields(&value.video_interp_fields).ok_or_else(|| {
            "--video-interp-fields must be none, geometry, palette or geometry,palette".to_owned()
        })?;
    let config_dir = if config_path.as_os_str().is_empty() {
        None
    } else {
        std::path::absolute(config_path)
            .ok()
            .and_then(|path| path.parent().map(Path::to_path_buf))
    };
    value.video = video;
    Ok(Launch {
        settings,
        config_dir,
        #[cfg(feature = "sdl")]
        backend,
        #[cfg(feature = "gpu")]
        scale_mode,
        #[cfg(feature = "sdl")]
        interpolation_fields: _interpolation_fields,
        #[cfg(feature = "sdl")]
        settings_error: _settings_error,
        #[cfg(feature = "sdl")]
        config_path: config_path.to_path_buf(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockHost;

    impl FrontendHost for MockHost {
        fn default_set(&self) -> &str {
            "mockgame"
        }
        fn default_rom_dir(&self) -> &str {
            ""
        }
        fn build_identity(&self) -> &str {
            "mock"
        }
        fn load_roms(&self, _rom_dir: &Path, _set: &str) -> Result<LoadedRomSet, String> {
            Err("mock: no ROM set".to_owned())
        }
        fn register_generated(&self, _m: &mut Machine) -> Result<(), String> {
            Ok(())
        }
        fn install_game_video(
            &self,
            _m: &mut Machine,
            _enhancement_overrides: &[String],
            _gpu_backend: bool,
        ) -> Result<(), String> {
            Ok(())
        }
        fn install_sprite_tracker(
            &self,
            _m: &mut Machine,
            _enhancement_overrides: &[String],
            _gpu_backend: bool,
        ) {
        }
        fn game_boot(&self) -> Option<GameBoot<'_>> {
            None
        }
        fn create_oracle(&self, _m: &Machine) -> Option<Box<dyn FrontendOracle + Send + '_>> {
            None
        }
    }

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    fn run(values: &[&str]) -> Options {
        match parse_args(&MockHost, &args(values)).expect("parse") {
            Parsed::Run(options) => *options,
            other => panic!("expected Run, got {other:?}"),
        }
    }

    #[test]
    fn cli_defaults_match_the_cpp_initialisers() {
        let options = run(&[]);
        assert_eq!(options.rom_dir, PathBuf::new());
        assert_eq!(options.set, "mockgame");
        assert_eq!(options.frames, 0);
        assert_eq!(options.dump_start, 1);
        assert_eq!(options.dump_every, 1);
        assert_eq!(options.video, GameVideoOptions::default());
        assert_eq!(options.video_scale, "1");
        assert_eq!(options.video_filter, "nearest");
        assert_eq!(options.video_interp, "off");
        assert_eq!(options.video_interp_fields, "geometry");
        assert_eq!(options.postprocess, "off");
        assert_eq!(options.video_backend, BackendChoice::Auto);
        assert!(options.sound);
        assert!(options.throttle);
        assert!(options.fast_boot);
        assert!(!options.boot_cache);
        assert!(!options.headless);
        assert!(!options.compare_gpu);
        assert_eq!(options.preferences, 0);
    }

    #[test]
    fn video_flags_and_preference_bits() {
        let options = run(&[
            "--video-scale",
            "3",
            "--video-border",
            "16",
            "--video-filter",
            "linear",
            "--video-interp",
            "fit",
            "--video-interp-fields",
            "none",
            "--video-backend",
            "gpu",
        ]);
        assert_eq!(options.video_scale, "3");
        assert_eq!(options.video.border, 16);
        assert_eq!(options.video_filter, "linear");
        assert_eq!(options.video_interp, "fit");
        assert_eq!(options.video_interp_fields, "none");
        assert_eq!(options.video_backend, BackendChoice::Gpu);
        for bit in [
            PREF_SCALE,
            PREF_BORDER,
            PREF_FILTER,
            PREF_INTERPOLATION,
            PREF_FIELDS,
        ] {
            assert_ne!(options.preferences & bit, 0);
        }
    }

    #[test]
    fn headless_motion_and_enhance_flags() {
        let options = run(&[
            "--headless",
            "--frames",
            "90",
            "--motion-interp",
            "--enhance",
            "scanlines=on",
        ]);
        assert!(options.headless);
        assert_eq!(options.frames, 90);
        assert!(options.motion_interp);
        assert_ne!(options.preferences & PREF_MOTION_INTERP, 0);
        assert_eq!(options.enhancements, ["scanlines=on"]);
    }

    #[test]
    fn screenshot_frames_are_comma_separated() {
        let options = run(&["--screenshot-frame", "10,20,35"]);
        assert_eq!(options.screenshot_frames, [10, 20, 35]);
    }

    #[test]
    fn netplay_flags_are_rejected_with_a_clear_message() {
        let error = parse_args(&MockHost, &args(&["--netplay-auto", "host"])).unwrap_err();
        assert!(
            error.contains("Netplay is intentionally disabled"),
            "{error}"
        );
        let error = parse_args(&MockHost, &args(&["--netplay-server", "1:2"])).unwrap_err();
        assert!(
            error.contains("Netplay is intentionally disabled"),
            "{error}"
        );
    }

    #[test]
    fn invalid_values_are_rejected() {
        let cases: [&[&str]; 10] = [
            &["--frames", "x"],
            &["--video-border", "161"],
            &["--volume", "101"],
            &["--volume", "abc"],
            &["--fast-boot", "maybe"],
            &["--boot-cache", "maybe"],
            &["--video-backend", "dsl"],
            &["--video-scale"],
            &["--bogus"],
            &["--screenshot-frame", "1,x"],
        ];
        for values in cases {
            assert!(
                parse_args(&MockHost, &args(values)).is_err(),
                "accepted {values:?}"
            );
        }
    }

    #[test]
    fn parse_scale_accepts_numbers_and_auto_modes() {
        let mut mode = VideoScaleMode::Fixed;
        let mut options = GameVideoOptions::default();
        parse_scale("auto", &mut mode, &mut options).unwrap();
        assert_eq!(mode, VideoScaleMode::Auto);
        assert_eq!(options.scale, 1);
        parse_scale("auto-integer", &mut mode, &mut options).unwrap();
        assert_eq!(mode, VideoScaleMode::AutoInteger);
        parse_scale("4", &mut mode, &mut options).unwrap();
        assert_eq!(mode, VideoScaleMode::Fixed);
        assert_eq!(options.scale, 4);
        for bad in ["0", "5", "x", ""] {
            assert!(parse_scale(bad, &mut mode, &mut options).is_err());
        }
    }

    #[test]
    fn help_returns_ok_without_touching_the_host() {
        run_frontend(&MockHost, &args(&["--help"])).expect("help");
    }

    #[test]
    fn errors_propagate_from_parsing_and_the_host() {
        let error = run_frontend(&MockHost, &args(&["--bogus"])).unwrap_err();
        assert_eq!(error, "Unknown argument: --bogus");
        let error = run_frontend(
            &MockHost,
            &args(&["--rom-dir", "x", "--headless", "--frames", "1"]),
        )
        .unwrap_err();
        assert_eq!(error, "mock: no ROM set");
        let error = run_frontend(&MockHost, &args(&["--headless"])).unwrap_err();
        assert_eq!(error, "--rom-dir required; --dump-every must be positive");
        let error = run_frontend(&MockHost, &args(&["--rom-dir", "x", "--headless"])).unwrap_err();
        assert_eq!(error, "Headless execution requires --frames");
    }
}
