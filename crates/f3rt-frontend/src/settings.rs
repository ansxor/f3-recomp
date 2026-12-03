//! `runtime/frontend/settings.{hpp,cpp}`: frontend config file, input bindings, and the input mapper.
//!
//! SDL is not linked here: scancode/gamepad/event values are plain integers, and callers feed SDL
//! event data through [`InputMapper`]'s typed handlers.

use std::path::Path;

use crate::config_file::{read_config, write_config_atomic};
use crate::input::{LOCAL_CONTROL_COUNT, LOCAL_PLAYER_COUNT, LocalInputWord};

/// SDL3 constants the frontend persists and matches. Values follow `<SDL3/SDL_scancode.h>`,
/// `<SDL3/SDL_gamepad.h>`, `<SDL3/SDL_events.h>` and `<SDL3/SDL_keycode.h>`.
pub mod sdl {
    pub mod scancode {
        pub const UNKNOWN: i32 = 0;
        pub const A: i32 = 4;
        pub const B: i32 = 5;
        pub const C: i32 = 6;
        pub const D: i32 = 7;
        pub const E: i32 = 8;
        pub const F: i32 = 9;
        pub const G: i32 = 10;
        pub const H: i32 = 11;
        pub const I: i32 = 12;
        pub const J: i32 = 13;
        pub const K: i32 = 14;
        pub const L: i32 = 15;
        pub const M: i32 = 16;
        pub const N: i32 = 17;
        pub const O: i32 = 18;
        pub const P: i32 = 19;
        pub const Q: i32 = 20;
        pub const R: i32 = 21;
        pub const S: i32 = 22;
        pub const T: i32 = 23;
        pub const U: i32 = 24;
        pub const V: i32 = 25;
        pub const W: i32 = 26;
        pub const X: i32 = 27;
        pub const Y: i32 = 28;
        pub const Z: i32 = 29;
        pub const NUM_1: i32 = 30;
        pub const NUM_2: i32 = 31;
        pub const NUM_3: i32 = 32;
        pub const NUM_4: i32 = 33;
        pub const NUM_5: i32 = 34;
        pub const NUM_6: i32 = 35;
        pub const NUM_7: i32 = 36;
        pub const NUM_8: i32 = 37;
        pub const NUM_9: i32 = 38;
        pub const NUM_0: i32 = 39;
        pub const RETURN: i32 = 40;
        pub const ESCAPE: i32 = 41;
        pub const BACKSPACE: i32 = 42;
        pub const TAB: i32 = 43;
        pub const SPACE: i32 = 44;
        pub const MINUS: i32 = 45;
        pub const EQUALS: i32 = 46;
        pub const SEMICOLON: i32 = 51;
        pub const COMMA: i32 = 54;
        pub const PERIOD: i32 = 55;
        pub const SLASH: i32 = 56;
        pub const F1: i32 = 58;
        pub const F2: i32 = 59;
        pub const F3: i32 = 60;
        pub const F4: i32 = 61;
        pub const F5: i32 = 62;
        pub const F6: i32 = 63;
        pub const F7: i32 = 64;
        pub const F8: i32 = 65;
        pub const F9: i32 = 66;
        pub const F10: i32 = 67;
        pub const F11: i32 = 68;
        pub const F12: i32 = 69;
        pub const RIGHT: i32 = 79;
        pub const LEFT: i32 = 80;
        pub const DOWN: i32 = 81;
        pub const UP: i32 = 82;
        pub const LCTRL: i32 = 224;
        pub const LSHIFT: i32 = 225;
        pub const LALT: i32 = 226;
        pub const LGUI: i32 = 227;
        pub const RCTRL: i32 = 228;
        pub const RSHIFT: i32 = 229;
        pub const RALT: i32 = 230;
        pub const RGUI: i32 = 231;
        pub const COUNT: i32 = 512;
    }

    pub mod gamepad {
        pub mod button {
            pub const SOUTH: i32 = 0;
            pub const EAST: i32 = 1;
            pub const WEST: i32 = 2;
            pub const NORTH: i32 = 3;
            pub const BACK: i32 = 4;
            pub const GUIDE: i32 = 5;
            pub const START: i32 = 6;
            pub const LEFT_STICK: i32 = 7;
            pub const RIGHT_STICK: i32 = 8;
            pub const LEFT_SHOULDER: i32 = 9;
            pub const RIGHT_SHOULDER: i32 = 10;
            pub const DPAD_UP: i32 = 11;
            pub const DPAD_DOWN: i32 = 12;
            pub const DPAD_LEFT: i32 = 13;
            pub const DPAD_RIGHT: i32 = 14;
            pub const MISC1: i32 = 15;
            pub const RIGHT_PADDLE1: i32 = 16;
            pub const LEFT_PADDLE1: i32 = 17;
            pub const RIGHT_PADDLE2: i32 = 18;
            pub const LEFT_PADDLE2: i32 = 19;
            pub const TOUCHPAD: i32 = 20;
            pub const MISC2: i32 = 21;
            pub const MISC3: i32 = 22;
            pub const MISC4: i32 = 23;
            pub const MISC5: i32 = 24;
            pub const MISC6: i32 = 25;
            pub const COUNT: i32 = 26;
        }

        pub mod axis {
            pub const LEFTX: i32 = 0;
            pub const LEFTY: i32 = 1;
            pub const RIGHTX: i32 = 2;
            pub const RIGHTY: i32 = 3;
            pub const LEFT_TRIGGER: i32 = 4;
            pub const RIGHT_TRIGGER: i32 = 5;
            pub const COUNT: i32 = 6;
        }

        pub use axis::COUNT as AXIS_COUNT;
        pub use button::COUNT as BUTTON_COUNT;
    }

    pub mod event {
        pub const WINDOW_FOCUS_LOST: u32 = 527;
        pub const KEY_DOWN: u32 = 0x300;
        pub const KEY_UP: u32 = 0x301;
        pub const GAMEPAD_AXIS_MOTION: u32 = 0x650;
        pub const GAMEPAD_BUTTON_DOWN: u32 = 0x651;
        pub const GAMEPAD_BUTTON_UP: u32 = 0x652;
        pub const GAMEPAD_ADDED: u32 = 0x653;
        pub const GAMEPAD_REMOVED: u32 = 0x654;
    }

    /// `SDL_KMOD_ALT`: any Alt key is down.
    pub const KMOD_ALT: u16 = 0x0300;

    pub use scancode::COUNT as SCANCODE_COUNT;
}

const GAMEPAD_BUTTON_COUNT: usize = sdl::gamepad::button::COUNT as usize;
const GAMEPAD_AXIS_COUNT: usize = sdl::gamepad::axis::COUNT as usize;
const SCANCODE_COUNT: usize = sdl::scancode::COUNT as usize;
const MAX_PADS: usize = 16;

/// `InputBinding`: one local control's keyboard key, gamepad button and signed axis.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InputBinding {
    pub key: i32,
    pub button: i32,
    pub axis: i32,
    pub direction: i32,
}

impl Default for InputBinding {
    fn default() -> InputBinding {
        InputBinding {
            key: sdl::scancode::UNKNOWN,
            button: -1,
            axis: -1,
            direction: 1,
        }
    }
}

/// `InputProfile`: one local player's bindings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InputProfile {
    /// Ordinal among connected SDL gamepads, not a transient instance id.
    pub device_slot: i32,
    pub controls: [InputBinding; LOCAL_CONTROL_COUNT],
}

impl Default for InputProfile {
    fn default() -> InputProfile {
        InputProfile {
            device_slot: 0,
            controls: [InputBinding::default(); LOCAL_CONTROL_COUNT],
        }
    }
}

/// `FrontendSettings`.
#[derive(Clone, Debug, PartialEq)]
pub struct FrontendSettings {
    pub video_scale: String,
    pub border: u32,
    pub filter: String,
    pub interpolation: String,
    pub interpolation_fields: String,
    pub postprocess: String,
    pub user_shader: String,
    pub volume: f32,
    pub fast_boot: bool,
    pub boot_cache: bool,
    pub motion_interp: bool,
    pub profiles: [InputProfile; LOCAL_PLAYER_COUNT],
    pub netplay_server: String,
    pub netplay_name: String,
    pub netplay_delay: u8,
}

impl Default for FrontendSettings {
    fn default() -> FrontendSettings {
        const P1: [i32; LOCAL_CONTROL_COUNT] = [
            sdl::scancode::UP,
            sdl::scancode::DOWN,
            sdl::scancode::LEFT,
            sdl::scancode::RIGHT,
            sdl::scancode::Z,
            sdl::scancode::X,
            sdl::scancode::C,
            sdl::scancode::NUM_1,
            sdl::scancode::NUM_5,
            sdl::scancode::F3,
            sdl::scancode::F2,
            sdl::scancode::A,
            sdl::scancode::S,
            sdl::scancode::D,
        ];
        const STARTS: [i32; LOCAL_PLAYER_COUNT] = [
            sdl::scancode::NUM_1,
            sdl::scancode::NUM_2,
            sdl::scancode::NUM_3,
            sdl::scancode::NUM_4,
        ];
        const COINS: [i32; LOCAL_PLAYER_COUNT] = [
            sdl::scancode::NUM_5,
            sdl::scancode::NUM_6,
            sdl::scancode::NUM_7,
            sdl::scancode::NUM_8,
        ];
        let mut settings = FrontendSettings {
            video_scale: "1".to_owned(),
            border: 0,
            filter: "nearest".to_owned(),
            interpolation: "off".to_owned(),
            interpolation_fields: "geometry".to_owned(),
            postprocess: "off".to_owned(),
            user_shader: String::new(),
            volume: 1.0,
            fast_boot: true,
            boot_cache: false,
            motion_interp: false,
            profiles: [InputProfile::default(); LOCAL_PLAYER_COUNT],
            netplay_server: "127.0.0.1:7845".to_owned(),
            netplay_name: "Player".to_owned(),
            netplay_delay: 2,
        };
        for (control, key) in settings.profiles[0].controls.iter_mut().zip(P1) {
            control.key = key;
        }
        for player in 0..LOCAL_PLAYER_COUNT {
            settings.profiles[player].device_slot = player as i32;
            settings.profiles[player].controls[7].key = STARTS[player];
            settings.profiles[player].controls[8].key = COINS[player];
        }
        settings
    }
}

/// `default_config_path`: SDL's per-user preference directory plus the game's prefix and
/// `settings.cfg`. The C++ code takes the prefix from `rom_manifest::games`; the headless port has
/// no manifest, so callers pass the game id (or an empty string for the shared `f3rt` prefix).
pub fn default_config_path(set: &str) -> String {
    let prefix = if set.is_empty() { "f3rt" } else { set };
    let Some(base) = preference_path() else {
        return String::new();
    };
    let directory = base.join(prefix);
    let _ = std::fs::create_dir_all(&directory);
    let mut path = directory.to_string_lossy().into_owned();
    path.push(std::path::MAIN_SEPARATOR);
    path.push_str("settings.cfg");
    path
}

#[cfg(target_os = "macos")]
fn preference_path() -> Option<std::path::PathBuf> {
    std::env::var_os("HOME")
        .map(std::path::PathBuf::from)
        .map(|home| {
            home.join("Library")
                .join("Application Support")
                .join("f3-recomp")
        })
}

#[cfg(target_os = "windows")]
fn preference_path() -> Option<std::path::PathBuf> {
    std::env::var_os("APPDATA")
        .map(std::path::PathBuf::from)
        .map(|appdata| appdata.join("f3-recomp"))
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn preference_path() -> Option<std::path::PathBuf> {
    if let Some(data_home) = std::env::var_os("XDG_DATA_HOME").map(std::path::PathBuf::from) {
        return Some(data_home.join("f3-recomp"));
    }
    std::env::var_os("HOME")
        .map(std::path::PathBuf::from)
        .map(|home| home.join(".local").join("share").join("f3-recomp"))
}

fn reserved(key: i32) -> bool {
    key == sdl::scancode::F1 || key == sdl::scancode::F11 || key == sdl::scancode::F12
}

fn choice(value: &str, values: &[&str]) -> bool {
    values.contains(&value)
}

fn valid(settings: &FrontendSettings) -> bool {
    if !choice(
        &settings.video_scale,
        &["1", "2", "3", "4", "auto", "auto-integer"],
    ) || settings.border > 160
        || !choice(&settings.filter, &["nearest", "linear"])
        || !choice(&settings.interpolation, &["off", "linear", "fit"])
        || !choice(
            &settings.interpolation_fields,
            &["none", "geometry", "palette", "geometry,palette"],
        )
        || !settings.volume.is_finite()
        || settings.volume < 0.0
        || settings.volume > 1.0
    {
        return false;
    }
    if settings.netplay_server.is_empty()
        || settings.netplay_server.len() > 256
        || settings.netplay_server.contains(['\r', '\n'])
        || settings.netplay_name.is_empty()
        || settings.netplay_name.len() > 24
        || settings.netplay_name.contains(['\r', '\n'])
        || !(1..=8).contains(&settings.netplay_delay)
    {
        return false;
    }
    if !choice(&settings.postprocess, &["off", "crt", "user"])
        || settings.user_shader.len() > 1000
        || settings.user_shader.contains(['\r', '\n'])
    {
        return false;
    }
    for profile in &settings.profiles {
        if profile.device_slot < 0 || profile.device_slot > 15 {
            return false;
        }
        for binding in &profile.controls {
            if binding.key < 0
                || binding.key >= sdl::scancode::COUNT
                || reserved(binding.key)
                || binding.button < -1
                || binding.button >= sdl::gamepad::button::COUNT
                || binding.axis < -1
                || binding.axis >= sdl::gamepad::axis::COUNT
                || (binding.direction != 1 && binding.direction != -1)
            {
                return false;
            }
        }
    }
    true
}

/// `integer`: `from_chars` semantics — decimal digits only, no `+`, no surrounding whitespace.
fn integer(text: &str, value: &mut i32) -> bool {
    let digits = text.strip_prefix('-').unwrap_or(text);
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return false;
    }
    match text.parse::<i32>() {
        Ok(parsed) => {
            *value = parsed;
            true
        }
        Err(_) => false,
    }
}

fn apply_pair(settings: &mut FrontendSettings, key: &str, value: &str) -> Result<(), String> {
    let mut number = 0;
    match key {
        "scale" => settings.video_scale = value.to_owned(),
        "filter" => settings.filter = value.to_owned(),
        "interpolation" => settings.interpolation = value.to_owned(),
        "fields" => settings.interpolation_fields = value.to_owned(),
        "postprocess" => settings.postprocess = value.to_owned(),
        "user_shader" => settings.user_shader = value.to_owned(),
        "sprite_behaviour" | "video" | "backend" | "audio" | "renderer" => {}
        "volume" => match value.trim_start().parse::<f32>() {
            // `valid()` rejects non-finite volumes with the shared "Invalid config values".
            Ok(volume) => settings.volume = volume,
            Err(_) => return Err("Invalid volume".to_owned()),
        },
        "motion_interp" => {
            if value != "on" && value != "off" {
                return Err("Invalid motion interpolation setting".to_owned());
            }
            settings.motion_interp = value == "on";
        }
        "fast_boot" | "boot_cache" => {
            if value != "on" && value != "off" {
                return Err("Invalid fast boot setting".to_owned());
            }
            if key == "fast_boot" {
                settings.fast_boot = value == "on";
            } else {
                settings.boot_cache = value == "on";
            }
        }
        "netplay_server" => settings.netplay_server = value.to_owned(),
        "netplay_name" => settings.netplay_name = value.to_owned(),
        "netplay_delay" => {
            if !integer(value, &mut number) || !(1..=8).contains(&number) {
                return Err("Invalid netplay delay".to_owned());
            }
            settings.netplay_delay = number as u8;
        }
        "border" => {
            if !integer(value, &mut number) || number < 0 {
                return Err("Invalid numeric setting".to_owned());
            }
            settings.border = number as u32;
        }
        _ if key.len() == 7 && key.starts_with("device") && key.as_bytes()[6].is_ascii_digit() => {
            let player = usize::from(key.as_bytes()[6] - b'0');
            if player >= settings.profiles.len() {
                return Err(format!("Unknown config setting: {key}"));
            }
            if !integer(value, &mut number) {
                return Err("Invalid device slot".to_owned());
            }
            settings.profiles[player].device_slot = number;
        }
        _ if key.starts_with("binding") => {
            let rest = &key["binding".len()..];
            let Some((player_text, control_text)) = rest.split_once('.') else {
                return Err("Invalid binding".to_owned());
            };
            let player = player_text.parse::<usize>().ok();
            let control = control_text.parse::<usize>().ok();
            let tokens: Vec<&str> = value.split_whitespace().collect();
            let numbers: Vec<i32> = tokens
                .iter()
                .map(|token| token.parse::<i32>())
                .collect::<Result<_, _>>()
                .map_err(|_| "Invalid binding".to_owned())?;
            let (Some(player), Some(control)) = (player, control) else {
                return Err("Invalid binding".to_owned());
            };
            if player >= settings.profiles.len()
                || control >= LOCAL_CONTROL_COUNT
                || numbers.len() != 4
                || value.ends_with(char::is_whitespace)
            {
                return Err("Invalid binding".to_owned());
            }
            settings.profiles[player].controls[control] = InputBinding {
                key: numbers[0],
                button: numbers[1],
                axis: numbers[2],
                direction: numbers[3],
            };
        }
        _ => return Err(format!("Unknown config setting: {key}")),
    }
    Ok(())
}

/// Load before applying explicit CLI flags. Invalid/missing files leave defaults intact.
pub fn load_frontend_settings(
    path: &str,
    settings: &mut FrontendSettings,
    error: &mut String,
) -> bool {
    let mut candidate = settings.clone();
    let read = read_config(
        Path::new(path),
        |key, value, reject| match apply_pair(&mut candidate, key, value) {
            Ok(()) => true,
            Err(message) => {
                *reject = message;
                false
            }
        },
        error,
    );
    if !read {
        return false;
    }
    if !valid(&candidate) {
        *error = "Invalid config values".to_owned();
        return false;
    }
    *settings = candidate;
    true
}

pub fn save_frontend_settings(path: &str, settings: &FrontendSettings, error: &mut String) -> bool {
    error.clear();
    if path.is_empty() || !valid(settings) {
        *error = "Invalid config path or values".to_owned();
        return false;
    }
    let mut text = String::new();
    text.push_str("# f3rt settings, Dear ImGui frontend\n");
    text.push_str(&format!("scale={}\n", settings.video_scale));
    text.push_str(&format!("border={}\n", settings.border));
    text.push_str(&format!("filter={}\n", settings.filter));
    text.push_str(&format!("interpolation={}\n", settings.interpolation));
    text.push_str(&format!("fields={}\n", settings.interpolation_fields));
    text.push_str(&format!("volume={}\n", settings.volume));
    text.push_str(&format!("postprocess={}\n", settings.postprocess));
    text.push_str(&format!("user_shader={}\n", settings.user_shader));
    text.push_str(&format!(
        "motion_interp={}\n",
        if settings.motion_interp { "on" } else { "off" }
    ));
    text.push_str(&format!(
        "fast_boot={}\nboot_cache={}\n",
        if settings.fast_boot { "on" } else { "off" },
        if settings.boot_cache { "on" } else { "off" }
    ));
    text.push_str(&format!("netplay_server={}\n", settings.netplay_server));
    text.push_str(&format!("netplay_name={}\n", settings.netplay_name));
    text.push_str(&format!("netplay_delay={}\n", settings.netplay_delay));
    for (player, profile) in settings.profiles.iter().enumerate() {
        text.push_str(&format!("device{player}={}\n", profile.device_slot));
        for (control, binding) in profile.controls.iter().enumerate() {
            text.push_str(&format!(
                "binding{player}.{control}={} {} {} {}\n",
                binding.key, binding.button, binding.axis, binding.direction
            ));
        }
    }
    write_config_atomic(Path::new(path), &text, error)
}

/// One SDL event the mapper consumes, already unpacked by the caller.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputEvent {
    Key {
        scancode: i32,
        down: bool,
        repeat: bool,
        alt: bool,
    },
    GamepadButton {
        which: u32,
        button: i32,
        down: bool,
    },
    GamepadAxis {
        which: u32,
        axis: i32,
        value: i16,
    },
    GamepadAdded {
        which: u32,
    },
    GamepadRemoved {
        which: u32,
    },
    WindowFocusLost,
}

#[derive(Clone, Copy, Debug)]
struct Pad {
    id: u32,
    buttons: [bool; GAMEPAD_BUTTON_COUNT],
    blocked_buttons: [bool; GAMEPAD_BUTTON_COUNT],
    axes: [i16; GAMEPAD_AXIS_COUNT],
    blocked_axes: [bool; GAMEPAD_AXIS_COUNT],
}

impl Default for Pad {
    fn default() -> Pad {
        Pad {
            id: 0,
            buttons: [false; GAMEPAD_BUTTON_COUNT],
            blocked_buttons: [false; GAMEPAD_BUTTON_COUNT],
            axes: [0; GAMEPAD_AXIS_COUNT],
            blocked_axes: [false; GAMEPAD_AXIS_COUNT],
        }
    }
}

/// `InputMapper`: turns keyboard and gamepad state into local input words.
///
/// The caller owns the SDL gamepad handles and reports connect/disconnect plus button/axis events;
/// the mapper only tracks the ordinals and button/axis states the bindings need.
#[derive(Clone, Debug)]
pub struct InputMapper {
    profiles: [InputProfile; LOCAL_PLAYER_COUNT],
    keys: [bool; SCANCODE_COUNT],
    blocked_keys: [bool; SCANCODE_COUNT],
    pads: [Pad; MAX_PADS],
    pad_count: usize,
    capture_profile: usize,
    capture_control: usize,
    capture: bool,
    capture_pad: bool,
    captured: bool,
    captured_binding: InputBinding,
}

impl InputMapper {
    pub fn new(settings: &FrontendSettings) -> InputMapper {
        InputMapper {
            profiles: settings.profiles,
            keys: [false; SCANCODE_COUNT],
            blocked_keys: [false; SCANCODE_COUNT],
            pads: [Pad::default(); MAX_PADS],
            pad_count: 0,
            capture_profile: 0,
            capture_control: 0,
            capture: false,
            capture_pad: false,
            captured: false,
            captured_binding: InputBinding::default(),
        }
    }

    fn add_pad(&mut self, id: u32) {
        if self.pads[..self.pad_count].iter().any(|pad| pad.id == id) {
            return;
        }
        if self.pad_count == self.pads.len() {
            return;
        }
        self.pads[self.pad_count] = Pad {
            id,
            ..Pad::default()
        };
        self.pad_count += 1;
    }

    pub fn configure(&mut self, settings: &FrontendSettings) {
        self.release();
        self.profiles = settings.profiles;
    }

    /// Cancels capture; blocks held controls until physical release.
    pub fn release(&mut self) {
        self.capture = false;
        for index in 0..self.keys.len() {
            self.blocked_keys[index] = self.blocked_keys[index] || self.keys[index];
        }
        for pad in &mut self.pads[..self.pad_count] {
            for index in 0..pad.buttons.len() {
                pad.blocked_buttons[index] = pad.blocked_buttons[index] || pad.buttons[index];
            }
            for index in 0..pad.axes.len() {
                pad.blocked_axes[index] =
                    pad.blocked_axes[index] || i32::from(pad.axes[index]).abs() > 8000;
            }
        }
    }

    pub fn start_capture(&mut self, profile: usize, control: usize, gamepad: bool) {
        if profile >= self.profiles.len() || control >= LOCAL_CONTROL_COUNT {
            return;
        }
        self.release();
        self.capture_profile = profile;
        self.capture_control = control;
        self.capture_pad = gamepad;
        self.capture = true;
        self.captured = false;
    }

    pub fn capturing(&self) -> bool {
        self.capture
    }

    pub fn take_binding(&mut self) -> Option<(usize, usize, InputBinding)> {
        if !self.captured {
            return None;
        }
        let binding = (
            self.capture_profile,
            self.capture_control,
            self.captured_binding,
        );
        self.captured = false;
        Some(binding)
    }

    fn capture(&mut self, binding: InputBinding) {
        self.captured_binding = binding;
        self.capture = false;
        self.captured = true;
        self.release();
    }

    pub fn process_event(&mut self, event: &InputEvent, suppress: bool) {
        match *event {
            InputEvent::Key {
                scancode,
                down,
                repeat,
                alt,
            } => self.handle_key(scancode, down, repeat, alt, suppress),
            InputEvent::GamepadButton {
                which,
                button,
                down,
            } => self.handle_gamepad_button(which, button, down, suppress),
            InputEvent::GamepadAxis { which, axis, value } => {
                self.handle_gamepad_axis(which, axis, value, suppress);
            }
            InputEvent::GamepadAdded { which } => self.add_pad(which),
            InputEvent::GamepadRemoved { which } => self.remove_pad(which),
            InputEvent::WindowFocusLost => self.release(),
        }
    }

    pub fn handle_key(
        &mut self,
        scancode: i32,
        down: bool,
        repeat: bool,
        alt: bool,
        suppress: bool,
    ) {
        if !(0..sdl::scancode::COUNT).contains(&scancode) {
            return;
        }
        let key = scancode as usize;
        self.keys[key] = down;
        if !down {
            self.blocked_keys[key] = false;
        } else if suppress {
            self.blocked_keys[key] = true;
        }
        if self.capture && down && scancode == sdl::scancode::ESCAPE {
            self.capture = false;
        } else if self.capture
            && !self.capture_pad
            && down
            && !repeat
            && !reserved(scancode)
            && (scancode != sdl::scancode::RETURN || !alt)
        {
            let mut binding = self.profiles[self.capture_profile].controls[self.capture_control];
            binding.key = scancode;
            self.capture(binding);
        }
    }

    pub fn handle_gamepad_button(&mut self, which: u32, button: i32, down: bool, suppress: bool) {
        for index in 0..self.pad_count {
            if self.pads[index].id != which || !(0..sdl::gamepad::button::COUNT).contains(&button) {
                continue;
            }
            let panel = &mut self.pads[index];
            let button = button as usize;
            panel.buttons[button] = down;
            if !down {
                panel.blocked_buttons[button] = false;
            } else if suppress {
                panel.blocked_buttons[button] = true;
            }
            if self.capture
                && self.capture_pad
                && down
                && index as i32 == self.profiles[self.capture_profile].device_slot
            {
                let mut binding =
                    self.profiles[self.capture_profile].controls[self.capture_control];
                binding.button = button as i32;
                binding.axis = -1;
                self.capture(binding);
            }
        }
    }

    pub fn handle_gamepad_axis(&mut self, which: u32, axis: i32, value: i16, suppress: bool) {
        for index in 0..self.pad_count {
            if self.pads[index].id != which || !(0..sdl::gamepad::axis::COUNT).contains(&axis) {
                continue;
            }
            let panel = &mut self.pads[index];
            let axis = axis as usize;
            panel.axes[axis] = value;
            if i32::from(value).abs() < 8000 {
                panel.blocked_axes[axis] = false;
            } else if suppress {
                panel.blocked_axes[axis] = true;
            }
            if self.capture
                && self.capture_pad
                && i32::from(value).abs() > 20000
                && index as i32 == self.profiles[self.capture_profile].device_slot
            {
                let mut binding =
                    self.profiles[self.capture_profile].controls[self.capture_control];
                binding.button = -1;
                binding.axis = axis as i32;
                binding.direction = if value > 0 { 1 } else { -1 };
                self.capture(binding);
            }
        }
    }

    pub fn handle_gamepad_added(&mut self, which: u32) {
        self.add_pad(which);
    }

    pub fn handle_gamepad_removed(&mut self, which: u32) {
        self.remove_pad(which);
    }

    fn remove_pad(&mut self, which: u32) {
        let Some(index) = self.pads[..self.pad_count]
            .iter()
            .position(|pad| pad.id == which)
        else {
            return;
        };
        self.release();
        for later in index + 1..self.pad_count {
            self.pads[later - 1] = self.pads[later];
        }
        self.pad_count -= 1;
        self.pads[self.pad_count] = Pad::default();
    }

    pub fn handle_focus_lost(&mut self) {
        self.release();
    }

    pub fn word(&self, profile: usize) -> LocalInputWord {
        if profile >= self.profiles.len() || self.capture {
            return 0;
        }
        let alt =
            self.keys[sdl::scancode::LALT as usize] || self.keys[sdl::scancode::RALT as usize];
        if self.keys[sdl::scancode::RETURN as usize] && alt {
            return 0;
        }
        let mut word = 0;
        let panel = &self.profiles[profile];
        for (index, binding) in panel.controls.iter().enumerate() {
            let mut held = binding.key != sdl::scancode::UNKNOWN
                && self
                    .keys
                    .get(binding.key as usize)
                    .copied()
                    .unwrap_or(false)
                && !self
                    .blocked_keys
                    .get(binding.key as usize)
                    .copied()
                    .unwrap_or(false);
            if binding.key == sdl::scancode::RETURN && alt {
                held = false;
            }
            if panel.device_slot >= 0 && (panel.device_slot as usize) < self.pad_count {
                let pad = &self.pads[panel.device_slot as usize];
                if binding.button >= 0 {
                    let button = binding.button as usize;
                    held |= pad.buttons[button] && !pad.blocked_buttons[button];
                }
                if binding.axis >= 0 {
                    let axis = binding.axis as usize;
                    held |= !pad.blocked_axes[axis]
                        && i32::from(pad.axes[axis]) * binding.direction > 16000;
                }
            }
            if held {
                word |= 1u16 << index;
            }
        }
        word
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempFile(PathBuf);

    impl TempFile {
        fn new() -> TempFile {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_nanos());
            TempFile(std::env::temp_dir().join(format!(
                "f3rt-frontend-test-{nanos}-{}.cfg",
                COUNTER.fetch_add(1, Ordering::Relaxed)
            )))
        }

        fn path(&self) -> &Path {
            &self.0
        }

        fn string(&self) -> String {
            self.0.to_string_lossy().into_owned()
        }

        fn write(&self, text: &str) {
            std::fs::write(&self.0, text).expect("write settings fixture");
        }
    }

    impl Drop for TempFile {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    fn send_key(input: &mut InputMapper, scan: i32, down: bool, suppressed: bool) {
        input.handle_key(scan, down, false, false, suppressed);
    }

    fn is_neutral(input: &InputMapper) -> bool {
        (0..LOCAL_PLAYER_COUNT).all(|player| input.word(player) == 0)
    }

    fn settings_equal(a: &FrontendSettings, b: &FrontendSettings) -> bool {
        a.video_scale == b.video_scale
            && a.border == b.border
            && a.filter == b.filter
            && a.interpolation == b.interpolation
            && a.interpolation_fields == b.interpolation_fields
            && a.postprocess == b.postprocess
            && a.user_shader == b.user_shader
            && (a.volume - b.volume).abs() < 0.001
            && a.fast_boot == b.fast_boot
            && a.boot_cache == b.boot_cache
            && a.motion_interp == b.motion_interp
            && a.profiles == b.profiles
            && a.netplay_server == b.netplay_server
            && a.netplay_name == b.netplay_name
            && a.netplay_delay == b.netplay_delay
    }

    const P1_KEYS: [i32; LOCAL_CONTROL_COUNT] = [
        sdl::scancode::UP,
        sdl::scancode::DOWN,
        sdl::scancode::LEFT,
        sdl::scancode::RIGHT,
        sdl::scancode::Z,
        sdl::scancode::X,
        sdl::scancode::C,
        sdl::scancode::NUM_1,
        sdl::scancode::NUM_5,
        sdl::scancode::F3,
        sdl::scancode::F2,
        sdl::scancode::A,
        sdl::scancode::S,
        sdl::scancode::D,
    ];

    #[test]
    fn player1_defaults_and_local_profile_independence() {
        let settings = FrontendSettings::default();
        assert_eq!(settings.profiles[0].controls.len(), LOCAL_CONTROL_COUNT);
        let mut input = InputMapper::new(&settings);
        for (control, key) in P1_KEYS.iter().enumerate() {
            send_key(&mut input, *key, true, false);
            assert_eq!(
                input.word(0),
                1u16 << control,
                "P1 control indices and extra-button defaults"
            );
            for player in 1..LOCAL_PLAYER_COUNT {
                assert_eq!(
                    input.word(player),
                    0,
                    "other local profiles default to independent controls"
                );
            }
            send_key(&mut input, *key, false, false);
        }
        assert_eq!(
            input.word(LOCAL_PLAYER_COUNT),
            0,
            "out-of-range player word is neutral"
        );
    }

    #[test]
    fn four_player_start_and_coin_defaults() {
        let settings = FrontendSettings::default();
        let mut input = InputMapper::new(&settings);
        let starts = [
            sdl::scancode::NUM_1,
            sdl::scancode::NUM_2,
            sdl::scancode::NUM_3,
            sdl::scancode::NUM_4,
        ];
        let coins = [
            sdl::scancode::NUM_5,
            sdl::scancode::NUM_6,
            sdl::scancode::NUM_7,
            sdl::scancode::NUM_8,
        ];
        for player in 0..LOCAL_PLAYER_COUNT {
            assert_eq!(
                settings.profiles[player].device_slot, player as i32,
                "default gamepad ordinals follow all local players"
            );
            send_key(&mut input, starts[player], true, false);
            send_key(&mut input, coins[player], true, false);
            for other in 0..LOCAL_PLAYER_COUNT {
                assert_eq!(
                    input.word(other),
                    if other == player { 0x180 } else { 0 },
                    "each local start/coin pair targets only its player"
                );
            }
            send_key(&mut input, starts[player], false, false);
            send_key(&mut input, coins[player], false, false);
        }
    }

    #[test]
    fn menu_closure_suppresses_held_input_until_physical_release() {
        let settings = FrontendSettings::default();
        let mut input = InputMapper::new(&settings);
        send_key(&mut input, sdl::scancode::Z, true, false);
        input.release();
        send_key(&mut input, sdl::scancode::Z, true, false);
        assert!(
            is_neutral(&input),
            "held input must remain suppressed after menu closure"
        );
        send_key(&mut input, sdl::scancode::Z, false, false);
        send_key(&mut input, sdl::scancode::Z, true, false);
        assert_eq!(
            input.word(0),
            0x10,
            "physical release rearms gameplay input"
        );
        send_key(&mut input, sdl::scancode::Z, false, false);
    }

    #[test]
    fn extra_button_suppression_release_and_focus_loss() {
        let settings = FrontendSettings::default();
        let mut input = InputMapper::new(&settings);
        for (control, key) in P1_KEYS.iter().enumerate().skip(11) {
            let key = *key;
            send_key(&mut input, key, true, true);
            send_key(&mut input, key, true, false);
            assert!(
                is_neutral(&input),
                "suppressed extra buttons stay blocked until physical release"
            );
            send_key(&mut input, key, false, false);
            send_key(&mut input, key, true, false);
            assert_eq!(
                input.word(0),
                1u16 << control,
                "physical release rearms each extra button"
            );
            input.release();
            send_key(&mut input, key, true, false);
            assert!(
                is_neutral(&input),
                "menu closure blocks each held extra button"
            );
            send_key(&mut input, key, false, false);
        }
        for key in [sdl::scancode::A, sdl::scancode::S, sdl::scancode::D] {
            send_key(&mut input, key, true, false);
        }
        assert_eq!(
            input.word(0),
            0x3800,
            "all three extra buttons may be held together"
        );
        input.handle_focus_lost();
        assert!(is_neutral(&input), "focus loss releases every extra button");
        for key in P1_KEYS.iter().skip(11) {
            send_key(&mut input, *key, false, false);
        }
    }

    #[test]
    fn capture_cancellation_and_remap_independence() {
        let mut settings = FrontendSettings::default();
        let mut input = InputMapper::new(&settings);
        input.start_capture(1, 4, true);
        input.release();
        send_key(&mut input, sdl::scancode::Z, true, false);
        assert!(
            !input.capturing() && input.word(0) == 0x10,
            "closing gamepad capture must not disable keyboard gameplay"
        );
        assert!(
            input.take_binding().is_none(),
            "cancelled capture must not swallow a later gameplay key"
        );
        send_key(&mut input, sdl::scancode::Z, false, false);

        input.start_capture(1, 4, false);
        send_key(&mut input, sdl::scancode::V, true, true);
        let (profile, control, binding) = input
            .take_binding()
            .expect("P2 binding capture identifies its own control");
        assert_eq!((profile, control), (1, 4));
        settings.profiles[profile].controls[control] = binding;
        input.configure(&settings);
        assert!(
            is_neutral(&input),
            "capture key must not leak into any local player"
        );
        send_key(&mut input, sdl::scancode::V, false, false);
        send_key(&mut input, sdl::scancode::V, true, false);
        assert!(
            input.word(1) == 0x10 && input.word(0) == 0,
            "P2 remap must remain independent of P1"
        );
        send_key(&mut input, sdl::scancode::V, false, false);
    }

    #[test]
    fn extra_button_capture_and_cancel_for_additional_players() {
        let mut settings = FrontendSettings::default();
        let mut input = InputMapper::new(&settings);
        for player in 2..LOCAL_PLAYER_COUNT {
            let control = if player == 2 { 11 } else { 13 };
            let capture_key = if player == 2 {
                sdl::scancode::G
            } else {
                sdl::scancode::H
            };
            input.start_capture(player, control, true);
            input.release();
            send_key(&mut input, sdl::scancode::D, true, false);
            assert!(
                !input.capturing() && input.word(0) == 0x2000,
                "cancelling P3/P4 extra-button pad capture restores gameplay"
            );
            assert!(
                input.take_binding().is_none(),
                "cancelled extra-button capture yields no binding"
            );
            send_key(&mut input, sdl::scancode::D, false, false);

            input.start_capture(player, control, false);
            send_key(&mut input, capture_key, true, true);
            let (profile, captured_control, binding) = input
                .take_binding()
                .expect("P3/P4 capture preserves player and appended control indices");
            assert_eq!((profile, captured_control), (player, control));
            settings.profiles[profile].controls[captured_control] = binding;
            input.configure(&settings);
            assert!(
                is_neutral(&input),
                "captured extra-button key remains blocked for all profiles"
            );
            send_key(&mut input, capture_key, false, false);
            send_key(&mut input, capture_key, true, false);
            for other in 0..LOCAL_PLAYER_COUNT {
                assert_eq!(
                    input.word(other),
                    if other == player { 1u16 << control } else { 0 },
                    "P3/P4 remaps are independent of every other player"
                );
            }
            send_key(&mut input, capture_key, false, false);
        }
        send_key(&mut input, sdl::scancode::G, true, false);
        input.handle_focus_lost();
        assert!(
            is_neutral(&input),
            "focus loss releases independent P3/P4 remapped extra buttons"
        );
    }

    #[test]
    fn capture_escape_and_bounds_validation() {
        let settings = FrontendSettings::default();
        let mut input = InputMapper::new(&settings);
        input.start_capture(3, 12, false);
        send_key(&mut input, sdl::scancode::ESCAPE, true, true);
        assert!(!input.capturing() && input.take_binding().is_none() && is_neutral(&input));
        send_key(&mut input, sdl::scancode::ESCAPE, false, false);
        input.start_capture(LOCAL_PLAYER_COUNT, 13, false);
        input.start_capture(3, LOCAL_CONTROL_COUNT, false);
        assert!(
            !input.capturing(),
            "capture rejects players or controls outside the shared local counts"
        );
    }

    #[test]
    fn legacy_settings_compatibility() {
        let old_keys = [
            sdl::scancode::I,
            sdl::scancode::K,
            sdl::scancode::J,
            sdl::scancode::L,
            sdl::scancode::Q,
            sdl::scancode::W,
            sdl::scancode::E,
            sdl::scancode::R,
            sdl::scancode::T,
            sdl::scancode::Y,
            sdl::scancode::U,
        ];
        let mut old = String::from("renderer=accurate\naudio=reference\ndevice0=2\ndevice1=3\n");
        for (control, key) in old_keys.iter().enumerate() {
            old.push_str(&format!("binding0.{control}={key} -1 -1 1\n"));
        }
        old.push_str(&format!(
            "binding1.7={} -1 -1 1\nbinding1.8={} -1 -1 1\n",
            sdl::scancode::N,
            sdl::scancode::M
        ));
        let file = TempFile::new();
        file.write(&old);
        let mut settings = FrontendSettings::default();
        let mut error = String::new();
        assert!(
            load_frontend_settings(&file.string(), &mut settings, &mut error),
            "load an old two-player, eleven-control settings file: {error}"
        );
        let mut input = InputMapper::new(&settings);
        for (control, key) in old_keys.iter().enumerate() {
            send_key(&mut input, *key, true, false);
            assert_eq!(
                input.word(0),
                1u16 << control,
                "old persisted control indices retain their original gameplay meaning"
            );
            send_key(&mut input, *key, false, false);
        }
        send_key(&mut input, sdl::scancode::N, true, false);
        send_key(&mut input, sdl::scancode::M, true, false);
        assert_eq!(
            input.word(1),
            0x180,
            "old P2 start/coin bindings retain indices seven and eight"
        );
        send_key(&mut input, sdl::scancode::N, false, false);
        send_key(&mut input, sdl::scancode::M, false, false);
        for key in [sdl::scancode::A, sdl::scancode::S, sdl::scancode::D] {
            send_key(&mut input, key, true, false);
        }
        assert_eq!(
            input.word(0),
            0x3800,
            "missing appended settings leave extra-button defaults intact"
        );
        for key in [sdl::scancode::A, sdl::scancode::S, sdl::scancode::D] {
            send_key(&mut input, key, false, false);
        }
        for key in [
            sdl::scancode::NUM_3,
            sdl::scancode::NUM_7,
            sdl::scancode::NUM_4,
            sdl::scancode::NUM_8,
        ] {
            send_key(&mut input, key, true, false);
        }
        assert!(
            input.word(2) == 0x180
                && input.word(3) == 0x180
                && input.word(0) == 0
                && input.word(1) == 0,
            "old settings preserve default additional-player start/coin inputs"
        );
    }

    #[test]
    fn settings_round_trip_and_reloaded_input() {
        let mut settings = FrontendSettings::default();
        settings.profiles[2].device_slot = 5;
        settings.profiles[3].device_slot = 7;
        settings.profiles[2].controls[0].key = sdl::scancode::H;
        settings.profiles[2].controls[11] = InputBinding {
            key: sdl::scancode::V,
            button: sdl::gamepad::button::NORTH,
            axis: -1,
            direction: 1,
        };
        settings.profiles[2].controls[12].key = sdl::scancode::F;
        settings.profiles[2].controls[13].key = sdl::scancode::G;
        settings.profiles[3].controls[1].key = sdl::scancode::J;
        settings.profiles[3].controls[11].key = sdl::scancode::B;
        settings.profiles[3].controls[12] = InputBinding {
            key: sdl::scancode::N,
            button: -1,
            axis: sdl::gamepad::axis::RIGHTX,
            direction: -1,
        };
        settings.profiles[3].controls[13].key = sdl::scancode::M;
        let file = TempFile::new();
        let mut error = String::new();
        assert!(
            save_frontend_settings(&file.string(), &settings, &mut error),
            "save four profiles with appended button bindings: {error}"
        );
        let mut loaded = FrontendSettings::default();
        assert!(
            load_frontend_settings(&file.string(), &mut loaded, &mut error),
            "reload four-player settings: {error}"
        );
        for player in 0..LOCAL_PLAYER_COUNT {
            assert_eq!(
                loaded.profiles[player].device_slot, settings.profiles[player].device_slot,
                "roundtrip preserves each player's gamepad ordinal"
            );
            assert_eq!(
                loaded.profiles[player].controls, settings.profiles[player].controls,
                "roundtrip preserves keyboard, button and signed-axis bindings"
            );
        }
        let mut input = InputMapper::new(&loaded);
        for player in 2..LOCAL_PLAYER_COUNT {
            for control in 0..LOCAL_CONTROL_COUNT {
                let scan = loaded.profiles[player].controls[control].key;
                if scan == sdl::scancode::UNKNOWN {
                    continue;
                }
                send_key(&mut input, scan, true, false);
                for other in 0..LOCAL_PLAYER_COUNT {
                    assert_eq!(
                        input.word(other),
                        if other == player { 1u16 << control } else { 0 },
                        "reloaded P3/P4 remaps produce only the intended player's input bits"
                    );
                }
                send_key(&mut input, scan, false, false);
            }
        }
    }

    #[test]
    fn settings_validation_rejects_corrupt_input() {
        let mut settings = FrontendSettings::default();
        settings.profiles[3].controls[13].key = sdl::scancode::M;
        let file = TempFile::new();
        let mut error = String::new();
        assert!(save_frontend_settings(
            &file.string(),
            &settings,
            &mut error
        ));
        let mut loaded = FrontendSettings::default();
        assert!(load_frontend_settings(
            &file.string(),
            &mut loaded,
            &mut error
        ));
        let mut input = InputMapper::new(&loaded);

        let invalid = [
            format!("device{LOCAL_PLAYER_COUNT}=0\n"),
            "device3=16\n".to_owned(),
            format!("binding{LOCAL_PLAYER_COUNT}.0=0 -1 -1 1\n"),
            format!("binding3.{LOCAL_CONTROL_COUNT}=0 -1 -1 1\n"),
            format!("binding3.13={} -1 -1 1\n", sdl::scancode::F1),
            format!("binding3.13=0 {} -1 1\n", sdl::gamepad::button::COUNT),
            format!("binding3.13=0 -1 {} 1\n", sdl::gamepad::axis::COUNT),
            "binding3.13=0 -1 -1 0\n".to_owned(),
        ];
        for text in invalid {
            file.write(&text);
            assert!(
                !load_frontend_settings(&file.string(), &mut loaded, &mut error),
                "reject invalid device or extra-player binding without applying it: {text:?}"
            );
            input.configure(&loaded);
            send_key(&mut input, sdl::scancode::M, true, false);
            assert!(
                input.word(3) == 0x2000
                    && input.word(0) == 0
                    && input.word(1) == 0
                    && input.word(2) == 0,
                "rejected settings preserve the previous playable P4 mapping"
            );
            send_key(&mut input, sdl::scancode::M, false, false);
        }
    }

    #[test]
    fn save_validation_rejects_reserved_keys() {
        let settings = FrontendSettings::default();
        let file = TempFile::new();
        let mut error = String::new();
        let mut invalid_settings = settings;
        invalid_settings.profiles[3].controls[13].key = sdl::scancode::F12;
        assert!(
            !save_frontend_settings(&file.string(), &invalid_settings, &mut error),
            "save validates additional-player appended bindings"
        );
    }

    #[test]
    fn settings_unmodified_on_load_failure() {
        let baseline = FrontendSettings {
            border: 3,
            ..FrontendSettings::default()
        };
        let file = TempFile::new();
        file.write("border=5\nvolume=9\n");
        let mut target = baseline.clone();
        let mut error = String::new();
        assert!(!load_frontend_settings(
            &file.string(),
            &mut target,
            &mut error
        ));
        assert!(settings_equal(&target, &baseline));
        assert!(!error.is_empty());
    }

    #[test]
    fn unknown_settings_rejected_but_legacy_keys_ignored() {
        let file = TempFile::new();
        let mut settings = FrontendSettings::default();
        let mut error = String::new();
        file.write("corrupt_key=1\n");
        assert!(!load_frontend_settings(
            &file.string(),
            &mut settings,
            &mut error
        ));
        assert_eq!(error, "Unknown config setting: corrupt_key");
        file.write("renderer=accurate\naudio=reference\nbackend=1\nvideo=2\nsprite_behaviour=3\n");
        assert!(load_frontend_settings(
            &file.string(),
            &mut settings,
            &mut error
        ));
    }

    #[test]
    fn default_config_path_is_absolute_or_empty() {
        let path = default_config_path("");
        assert!(!path.is_empty() && path.ends_with("settings.cfg"));
        assert!(Path::new(&path).is_absolute());
    }

    #[test]
    fn gamepad_bindings_need_a_connected_pad_ordinal() {
        let mut settings = FrontendSettings::default();
        settings.profiles[0].controls[4] = InputBinding {
            key: sdl::scancode::UNKNOWN,
            button: sdl::gamepad::button::SOUTH,
            axis: -1,
            direction: 1,
        };
        settings.profiles[0].controls[5] = InputBinding {
            key: sdl::scancode::UNKNOWN,
            button: -1,
            axis: sdl::gamepad::axis::LEFTX,
            direction: -1,
        };
        let mut input = InputMapper::new(&settings);
        input.handle_gamepad_button(7, sdl::gamepad::button::SOUTH, true, false);
        assert_eq!(input.word(0), 0, "no pad registered yet");
        input.handle_gamepad_added(7);
        input.handle_gamepad_button(7, sdl::gamepad::button::SOUTH, true, false);
        assert_eq!(input.word(0), 0x10);
        input.handle_gamepad_axis(7, sdl::gamepad::axis::LEFTX, -32000, false);
        assert_eq!(
            input.word(0),
            0x30,
            "negative axis with direction -1 presses"
        );
        input.handle_gamepad_axis(7, sdl::gamepad::axis::LEFTX, 32000, false);
        assert_eq!(input.word(0), 0x10);
        input.handle_gamepad_removed(7);
        assert_eq!(input.word(0), 0);
    }

    #[test]
    fn gamepad_capture_uses_button_and_axis() {
        let mut settings = FrontendSettings::default();
        let mut input = InputMapper::new(&settings);
        input.handle_gamepad_added(9);
        input.start_capture(0, 4, true);
        input.handle_gamepad_button(9, sdl::gamepad::button::WEST, true, false);
        let (profile, control, binding) = input.take_binding().expect("button capture");
        assert_eq!(
            (profile, control, binding.button),
            (0, 4, sdl::gamepad::button::WEST)
        );
        assert_eq!((binding.axis, binding.direction), (-1, 1));
        settings.profiles[0].controls[4] = binding;
        input.configure(&settings);

        input.start_capture(0, 5, true);
        input.handle_gamepad_axis(9, sdl::gamepad::axis::RIGHTY, -25000, false);
        let binding = input.take_binding().expect("axis capture").2;
        assert_eq!(
            (binding.button, binding.axis),
            (-1, sdl::gamepad::axis::RIGHTY)
        );
        assert_eq!(binding.direction, -1);
        assert_eq!(
            binding.key,
            sdl::scancode::X,
            "the keyboard key of the replaced control is preserved"
        );
    }

    #[test]
    fn plain_sdl_event_tags_map_to_handlers() {
        let settings = FrontendSettings::default();
        let mut input = InputMapper::new(&settings);
        input.process_event(
            &InputEvent::Key {
                scancode: sdl::scancode::Z,
                down: true,
                repeat: false,
                alt: false,
            },
            false,
        );
        assert_eq!(input.word(0), 0x10);
        input.process_event(&InputEvent::WindowFocusLost, false);
        assert!(is_neutral(&input));
        input.process_event(
            &InputEvent::Key {
                scancode: sdl::scancode::Z,
                down: false,
                repeat: false,
                alt: false,
            },
            false,
        );
        assert_eq!(sdl::event::KEY_DOWN, 0x300);
        assert_eq!(sdl::event::KEY_UP, 0x301);
        assert_eq!(sdl::event::GAMEPAD_ADDED, 0x653);
    }

    fn valid_scancodes() -> Vec<i32> {
        vec![
            sdl::scancode::UNKNOWN,
            sdl::scancode::A,
            sdl::scancode::B,
            sdl::scancode::C,
            sdl::scancode::D,
            sdl::scancode::E,
            sdl::scancode::F,
            sdl::scancode::G,
            sdl::scancode::H,
            sdl::scancode::I,
            sdl::scancode::J,
            sdl::scancode::K,
            sdl::scancode::L,
            sdl::scancode::M,
            sdl::scancode::N,
            sdl::scancode::O,
            sdl::scancode::P,
            sdl::scancode::Q,
            sdl::scancode::R,
            sdl::scancode::S,
            sdl::scancode::T,
            sdl::scancode::U,
            sdl::scancode::V,
            sdl::scancode::W,
            sdl::scancode::X,
            sdl::scancode::Y,
            sdl::scancode::Z,
            sdl::scancode::NUM_1,
            sdl::scancode::NUM_2,
            sdl::scancode::NUM_3,
            sdl::scancode::NUM_4,
            sdl::scancode::NUM_5,
            sdl::scancode::NUM_6,
            sdl::scancode::NUM_7,
            sdl::scancode::NUM_8,
            sdl::scancode::NUM_9,
            sdl::scancode::NUM_0,
            sdl::scancode::RETURN,
            sdl::scancode::SPACE,
            sdl::scancode::UP,
            sdl::scancode::DOWN,
            sdl::scancode::LEFT,
            sdl::scancode::RIGHT,
            sdl::scancode::F2,
            sdl::scancode::F3,
            sdl::scancode::F4,
            sdl::scancode::F5,
        ]
    }

    fn generated_settings(seed: u64) -> FrontendSettings {
        let mut state = seed | 1;
        let mut next = |bound: u64| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (state >> 33) % bound
        };
        let keys = valid_scancodes();
        let mut settings = FrontendSettings::default();
        let scales = ["1", "2", "3", "4", "auto", "auto-integer"];
        settings.video_scale = scales[next(scales.len() as u64) as usize].to_owned();
        settings.border = next(161) as u32;
        let filters = ["nearest", "linear"];
        settings.filter = filters[next(2) as usize].to_owned();
        let interpolation = ["off", "linear", "fit"];
        settings.interpolation = interpolation[next(3) as usize].to_owned();
        let fields = ["none", "geometry", "palette", "geometry,palette"];
        settings.interpolation_fields = fields[next(4) as usize].to_owned();
        let postprocess = ["off", "crt", "user"];
        settings.postprocess = postprocess[next(3) as usize].to_owned();
        settings.user_shader = String::new();
        settings.volume = next(101) as f32 / 100.0;
        settings.fast_boot = next(2) == 1;
        settings.boot_cache = next(2) == 1;
        settings.motion_interp = next(2) == 1;
        for player in 0..LOCAL_PLAYER_COUNT {
            settings.profiles[player].device_slot = next(16) as i32;
            for control in 0..LOCAL_CONTROL_COUNT {
                settings.profiles[player].controls[control] = InputBinding {
                    key: keys[next(keys.len() as u64) as usize],
                    button: next(27) as i32 - 1,
                    axis: next(7) as i32 - 1,
                    direction: if next(2) == 1 { 1 } else { -1 },
                };
            }
        }
        settings
    }

    proptest::proptest! {
        /// `FrontendSettings.SaveLoadRoundTrip`: generated valid settings survive save+load exactly.
        #[test]
        fn settings_save_load_round_trip(seed in proptest::prelude::any::<u64>()) {
            let settings = generated_settings(seed);
            prop_assert!(valid(&settings));
            let file = TempFile::new();
            let mut error = String::new();
            prop_assert!(save_frontend_settings(&file.string(), &settings, &mut error));
            let mut loaded = FrontendSettings::default();
            prop_assert!(load_frontend_settings(&file.string(), &mut loaded, &mut error));
            prop_assert!(settings_equal(&loaded, &settings));
        }

        /// `FrontendSettings.LoaderRobustnessOnArbitraryConfigText`: arbitrary text never panics;
        /// on failure the settings are untouched and the error is non-empty.
        #[test]
        fn settings_loader_robustness(text in proptest::collection::vec(
            proptest::prelude::any::<u8>(), 0..500
        )) {
            let baseline = FrontendSettings {
                border: 3,
                ..FrontendSettings::default()
            };
            let file = TempFile::new();
            std::fs::write(file.path(), &text).expect("write arbitrary config");
            let mut target = baseline.clone();
            let mut error = String::new();
            let loaded = load_frontend_settings(&file.string(), &mut target, &mut error);
            if loaded {
                prop_assert!(error.is_empty());
            } else {
                prop_assert!(settings_equal(&target, &baseline));
                prop_assert!(!error.is_empty());
            }
        }
    }

    #[test]
    fn enter_with_alt_is_ignored() {
        let settings = FrontendSettings::default();
        let mut input = InputMapper::new(&settings);
        input.process_event(
            &InputEvent::Key {
                scancode: sdl::scancode::RETURN,
                down: true,
                repeat: false,
                alt: true,
            },
            false,
        );
        assert!(
            is_neutral(&input),
            "fullscreen toggle must not press a control"
        );
    }
}
