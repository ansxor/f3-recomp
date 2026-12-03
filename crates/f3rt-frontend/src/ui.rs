//! Rust port of `runtime/frontend/ui.{hpp,cpp}`: pause menu, video/shader/audio settings, save
//! states, input remapping, and the in-session chat overlay.
//!
//! This module owns view state; SDL events and ImGui renderer calls cross typed boundaries.

use std::time::Instant;

use dear_imgui_rs::{Condition, InputTextFlags, NumericFormat, StyleVar, Ui, WindowFlags};
#[cfg(feature = "gpu")]
use f3rt_video::gpu::OverlayTarget;

use crate::imgui_sdl3::{self, ImGuiSdl3Backend, Target};
use crate::sdl::{self, Event};
use crate::settings::{FrontendSettings, InputBinding, InputEvent, sdl::scancode};

/// Matches `f3rt::LOCAL_PLAYER_COUNT`.
pub const PLAYER_COUNT: usize = 4;
/// Matches `f3rt::LOCAL_CONTROL_COUNT`.
pub const CONTROL_COUNT: usize = 14;

const CONTROL_NAMES: [&str; CONTROL_COUNT] = [
    "Up", "Down", "Left", "Right", "Button 1", "Button 2", "Button 3", "Start", "Coin", "Service",
    "Test", "Button 4", "Button 5", "Button 6",
];

const CHAT_HOLD_SECONDS: f32 = 5.0;
const CHAT_FADE_SECONDS: f32 = 1.5;

/// A requested host action, mirroring `f3rt::UiActionKind`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiActionKind {
    SaveState,
    LoadState,
    Screenshot,
    ApplySettings,
    ApplyPostprocess,
    SavePreferences,
    NetplayHost,
    NetplayJoin,
    NetplayLocal,
    NetplayCancel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UiAction {
    pub kind: UiActionKind,
    pub slot: u32,
}

impl UiAction {
    fn new(kind: UiActionKind) -> Self {
        Self { kind, slot: 0 }
    }

    fn with_slot(kind: UiActionKind, slot: u32) -> Self {
        Self { kind, slot }
    }
}

/// View-only state the host feeds into the overlay each frame.
#[derive(Clone, Debug, PartialEq)]
pub struct UiState {
    pub status: String,
    pub message: String,
    pub active_postprocess: String,
    pub set: String,
    /// Gate for the save/load buttons (netplay transport itself is disabled).
    pub netplay_active: bool,
    pub netplay_own_name: String,
    pub netplay_peer_name: String,
    pub netplay_player_index: u8,
}

impl Default for UiState {
    fn default() -> Self {
        Self {
            status: "Solo".to_owned(),
            message: String::new(),
            active_postprocess: "off".to_owned(),
            set: String::new(),
            netplay_active: false,
            netplay_own_name: String::new(),
            netplay_peer_name: String::new(),
            netplay_player_index: 0,
        }
    }
}

#[derive(Clone, Debug)]
struct ChatEntry {
    from_player: u8,
    text: String,
}

#[derive(Clone, Copy, Debug)]
struct Capture {
    profile: usize,
    control: usize,
    gamepad: bool,
}

/// The Dear ImGui overlay, mirroring `f3rt::FrontendUi`.
pub struct FrontendUi {
    target: Option<Target>,
    show_gpu_tabs: bool,
    settings: FrontendSettings,
    backend: Option<ImGuiSdl3Backend>,
    opened: bool,
    draw_ready: bool,
    save_slot: u32,
    actions: Vec<UiAction>,
    capture: Option<Capture>,
    chat_open: bool,
    chat_focus_needed: bool,
    chat_scroll_to_bottom: bool,
    chat_input: String,
    current_frame: u64,
    chat_activity_frame: u64,
    chat_activity_time: Instant,
    chat_history: Vec<ChatEntry>,
    outgoing_chat: Vec<String>,
}

impl FrontendUi {
    pub(crate) fn new(target: Target, settings: FrontendSettings) -> Self {
        Self {
            show_gpu_tabs: target.is_gpu(),
            target: Some(target),
            settings,
            backend: None,
            opened: false,
            draw_ready: false,
            save_slot: 0,
            actions: Vec::new(),
            capture: None,
            chat_open: false,
            chat_focus_needed: false,
            chat_scroll_to_bottom: false,
            chat_input: String::new(),
            current_frame: 0,
            chat_activity_frame: 0,
            chat_activity_time: Instant::now(),
            chat_history: Vec::new(),
            outgoing_chat: Vec::new(),
        }
    }

    pub fn settings(&self) -> &FrontendSettings {
        &self.settings
    }

    pub fn settings_mut(&mut self) -> &mut FrontendSettings {
        &mut self.settings
    }

    pub fn open(&self) -> bool {
        self.opened
    }

    /// Opens or closes the menu. Either visibility transition releases held input.
    pub fn set_open(&mut self, opened: bool) -> Result<(), String> {
        if self.opened == opened {
            return Ok(());
        }
        if opened {
            self.initialize()?;
        }
        self.opened = opened;
        self.draw_ready = false;
        self.capture = None;
        Ok(())
    }

    /// True while the menu is open.
    pub fn menu_open(&self) -> bool {
        self.opened
    }

    /// True while the backend is initialized.
    pub fn initialized(&self) -> bool {
        self.backend.is_some()
    }

    /// Feeds one SDL event. Returns true when the UI consumed it.
    ///
    /// F1 toggles the menu, F12 requests a screenshot, Escape closes the menu (unless a control
    /// capture is in progress), and every event is forwarded to the Dear ImGui platform backend.
    pub(crate) fn process_event(&mut self, event: &Event) -> Result<bool, String> {
        if self.chat_open {
            if let Some(backend) = &self.backend {
                backend.process_event(event);
            }
            if event
                .key_down()
                .is_some_and(|key| !key.repeat && key.scancode == scancode::ESCAPE)
            {
                self.close_chat();
            }
            return Ok(true);
        }

        if let Some(backend) = &self.backend {
            backend.process_event(event);
        }

        if let Some(capture) = self.capture {
            if let Some(key) = event.key_down()
                && !key.repeat
            {
                if key.scancode == scancode::ESCAPE {
                    self.capture = None;
                } else if !capture.gamepad && !reserved_key(key.scancode, key.alt) {
                    let binding =
                        &mut self.settings.profiles[capture.profile].controls[capture.control];
                    binding.key = key.scancode;
                    binding.button = -1;
                    binding.axis = -1;
                    binding.direction = 1;
                    self.capture = None;
                    self.actions
                        .push(UiAction::new(UiActionKind::ApplySettings));
                }
                return Ok(true);
            }
            let gamepad_binding = match event.input() {
                Some(InputEvent::GamepadButton {
                    button, down: true, ..
                }) => Some((button, -1, 1)),
                Some(InputEvent::GamepadAxis { axis, value, .. })
                    if value.unsigned_abs() > 16000 =>
                {
                    Some((-1, axis, i32::from(value.signum())))
                }
                _ => None,
            };
            if capture.gamepad
                && let Some((button, axis, direction)) = gamepad_binding
            {
                let binding =
                    &mut self.settings.profiles[capture.profile].controls[capture.control];
                binding.key = scancode::UNKNOWN;
                binding.button = button;
                binding.axis = axis;
                binding.direction = direction;
                self.capture = None;
                self.actions
                    .push(UiAction::new(UiActionKind::ApplySettings));
                return Ok(true);
            }
        }

        if let Some(key) = event.key_down()
            && !key.repeat
        {
            if key.scancode == scancode::F1 {
                self.set_open(!self.opened)?;
                return Ok(true);
            }
            if key.scancode == scancode::F12 {
                self.actions.push(UiAction::new(UiActionKind::Screenshot));
                return Ok(true);
            }
            if key.scancode == scancode::ESCAPE && self.opened && self.capture.is_none() {
                self.set_open(false)?;
                return Ok(true);
            }
        }

        Ok(self.opened && event.is_ui_input())
    }

    /// Drains pending host actions.
    pub fn take_actions(&mut self) -> Vec<UiAction> {
        std::mem::take(&mut self.actions)
    }

    /// Builds one Dear ImGui frame. Call it even when baked presentation is paused.
    pub fn draw(&mut self, state: &UiState) -> Result<(), String> {
        self.draw_ready = false;
        self.current_frame = self.current_frame.wrapping_add(1);
        let elapsed = self.chat_elapsed();
        let chat_vis = self.chat_open
            || (!self.chat_history.is_empty() && elapsed < CHAT_HOLD_SECONDS + CHAT_FADE_SECONDS);
        if !(self.opened || state.netplay_active || chat_vis) {
            if let Some(backend) = self.backend.as_mut() {
                backend.discard_frame();
            }
            return Ok(());
        }
        self.initialize()?;

        let show_gpu_tabs = self.show_gpu_tabs;
        let menu_open = self.opened;
        let mut menu_visible = menu_open;
        let mut changed = false;

        {
            let Self {
                backend,
                settings,
                actions,
                capture,
                save_slot,
                chat_open,
                chat_focus_needed,
                chat_scroll_to_bottom,
                chat_input,
                chat_history,
                outgoing_chat,
                ..
            } = self;
            let backend = backend.as_mut().expect("initialize() creates the backend");
            let ui: &Ui = backend.begin_frame();

            if menu_open {
                ui.window("F3 runtime - F1 menu")
                    .size([650.0, 560.0], Condition::FirstUseEver)
                    .opened(&mut menu_visible)
                    .build(|| {
                        if !state.message.is_empty() {
                            ui.text_wrapped(&state.message);
                        }
                        if let Some(tabs) = ui.tab_bar("Panels") {
                            if show_gpu_tabs {
                                if let Some(tab) = ui.tab_item("Video") {
                                    changed |= draw_video_tab(ui, settings);
                                    tab.end();
                                }
                                if let Some(tab) = ui.tab_item("Shaders") {
                                    changed |= draw_shaders_tab(ui, settings, state, actions);
                                    tab.end();
                                }
                            }
                            if let Some(tab) = ui.tab_item("Audio") {
                                changed |= ui
                                    .slider_config("Host output volume", 0.0f32, 1.0f32)
                                    .display_format(
                                        NumericFormat::new("%.2f")
                                            .expect("slider volume format is valid"),
                                    )
                                    .build(&mut settings.volume);
                                ui.text_wrapped(
                                    "Volume changes host SDL output gain only. Emulated PCM and \
                                     WAV captures remain unchanged.",
                                );
                                tab.end();
                            }
                            if let Some(tab) = ui.tab_item("Save states") {
                                changed |=
                                    draw_save_states_tab(ui, settings, state, actions, save_slot);
                                tab.end();
                            }
                            if let Some(tab) = ui.tab_item("Input") {
                                changed |= draw_input_tab(ui, settings, capture);
                                tab.end();
                            }
                            if let Some(tab) = ui.tab_item("Netplay") {
                                ui.text_disabled("Netplay (disabled during Rust migration)");
                                ui.text_wrapped(
                                    "Netplay transport is intentionally disabled while the \
                                     frontend is ported to Rust.",
                                );
                                tab.end();
                            }
                            tabs.end();
                        }
                        ui.separator();
                        if ui.button("Save preferences") {
                            actions.push(UiAction::new(UiActionKind::SavePreferences));
                        }
                        ui.same_line();
                        ui.text("Only this button writes the config file.");
                    });
            }

            // In-session chat, bottom-left corner.
            if chat_vis {
                let display_y = ui.io().display_size()[1];
                if *chat_open {
                    imgui_sdl3::set_next_window_pos(
                        ui,
                        [10.0, display_y - 10.0],
                        [0.0, 1.0],
                        Condition::Always,
                    );
                    ui.window("##F3ChatActiveFrame")
                        .size([380.0, 160.0], Condition::Always)
                        .flags(
                            WindowFlags::NO_DECORATION
                                | WindowFlags::NO_SAVED_SETTINGS
                                | WindowFlags::NO_MOVE,
                        )
                        .bg_alpha(0.80)
                        .build(|| {
                            let footer = ui.frame_height_with_spacing();
                            ui.child_window("##ChatScroll")
                                .size([0.0, -footer])
                                .build(ui, || {
                                    for entry in chat_history.iter() {
                                        let name = chat_name(state, entry.from_player);
                                        ui.text_wrapped(format!("{name}: {}", entry.text));
                                    }
                                    if *chat_scroll_to_bottom {
                                        ui.set_scroll_here_y(1.0);
                                        *chat_scroll_to_bottom = false;
                                    }
                                });
                            if *chat_focus_needed {
                                ui.set_keyboard_focus_here();
                                *chat_focus_needed = false;
                            }
                            ui.set_next_item_width(-1.0);
                            if ui
                                .input_text("##ChatInput", chat_input)
                                .flags(InputTextFlags::ENTER_RETURNS_TRUE)
                                .capacity_hint(256)
                                .build()
                            {
                                let text = chat_input
                                    .trim_matches(|c| c == ' ' || c == '\t')
                                    .to_owned();
                                if !text.is_empty() {
                                    outgoing_chat.push(text);
                                    *chat_scroll_to_bottom = true;
                                }
                                chat_input.clear();
                                *chat_open = false;
                            }
                        });
                } else {
                    let mut text_alpha = 1.0f32;
                    if elapsed >= CHAT_HOLD_SECONDS {
                        text_alpha =
                            (1.0 - (elapsed - CHAT_HOLD_SECONDS) / CHAT_FADE_SECONDS).max(0.0);
                    }
                    let start = chat_history.len().saturating_sub(5);
                    imgui_sdl3::set_next_window_pos(
                        ui,
                        [10.0, display_y - 10.0],
                        [0.0, 1.0],
                        Condition::Always,
                    );
                    let _alpha = ui.push_style_var(StyleVar::Alpha(text_alpha));
                    ui.window("##F3ChatPassiveFrame")
                        .size([380.0, 0.0], Condition::Always)
                        .flags(
                            WindowFlags::NO_DECORATION
                                | WindowFlags::ALWAYS_AUTO_RESIZE
                                | WindowFlags::NO_SAVED_SETTINGS
                                | WindowFlags::NO_FOCUS_ON_APPEARING
                                | WindowFlags::NO_NAV
                                | WindowFlags::NO_INPUTS,
                        )
                        .bg_alpha(0.0)
                        .build(|| {
                            let _wrap = ui.push_text_wrap_pos(360.0);
                            for entry in &chat_history[start..] {
                                let name = chat_name(state, entry.from_player);
                                ui.text_wrapped(format!("{name}: {}", entry.text));
                            }
                        });
                }
            }
        }

        if !menu_visible {
            self.opened = false;
            self.capture = None;
        }
        if changed {
            self.actions
                .push(UiAction::new(UiActionKind::ApplySettings));
        }
        self.draw_ready = self.opened || state.netplay_active || chat_vis;
        Ok(())
    }

    /// Renders the built frame through the SDL_Renderer3 backend.
    pub(crate) fn render_cpu(&mut self) {
        if self.draw_ready
            && let Some(backend) = self.backend.as_mut()
        {
            backend.render_cpu();
            self.draw_ready = false;
        }
    }

    /// Draws the built frame on top of `target`, after the game blit and before submission.
    #[cfg(feature = "gpu")]
    pub(crate) fn render_gpu(&mut self, target: OverlayTarget<'_>) -> Result<(), String> {
        if self.draw_ready
            && let Some(backend) = self.backend.as_mut()
        {
            self.draw_ready = false;
            backend.render_gpu(target)?;
        }
        Ok(())
    }

    pub fn open_chat(&mut self) -> Result<(), String> {
        self.initialize()?;
        self.chat_open = true;
        self.chat_focus_needed = true;
        self.touch_chat_activity();
        Ok(())
    }

    pub fn close_chat(&mut self) {
        self.chat_open = false;
        self.chat_input.clear();
        self.touch_chat_activity();
    }

    pub fn chat_input_open(&self) -> bool {
        self.chat_open
    }

    pub fn chat_visible(&self) -> bool {
        if self.chat_open {
            return true;
        }
        if self.chat_history.is_empty() {
            return false;
        }
        self.chat_elapsed() < CHAT_HOLD_SECONDS + CHAT_FADE_SECONDS
    }

    pub fn receive_chat(&mut self, from_player: u8, text: String) {
        self.chat_history.push(ChatEntry { from_player, text });
        self.touch_chat_activity();
        self.chat_scroll_to_bottom = true;
        self.draw_ready = true;
    }

    pub fn take_outgoing_chat(&mut self) -> Vec<String> {
        std::mem::take(&mut self.outgoing_chat)
    }

    /// Starts capturing the next key or gamepad control for `profile`/`control`.
    pub fn start_capture(&mut self, profile: usize, control: usize, gamepad: bool) {
        if profile < PLAYER_COUNT && control < CONTROL_COUNT {
            self.capture = Some(Capture {
                profile,
                control,
                gamepad,
            });
        }
    }

    pub fn capturing(&self) -> bool {
        self.capture.is_some()
    }

    fn initialize(&mut self) -> Result<(), String> {
        if let Some(target) = self.target.take() {
            self.backend = Some(ImGuiSdl3Backend::new(target)?);
        }
        Ok(())
    }

    fn touch_chat_activity(&mut self) {
        self.chat_activity_time = Instant::now();
        self.chat_activity_frame = self.current_frame;
    }

    fn chat_elapsed(&self) -> f32 {
        let real_sec = self.chat_activity_time.elapsed().as_secs_f32();
        let frame_sec = if self.chat_activity_frame > 0 {
            (self.current_frame.saturating_sub(self.chat_activity_frame)) as f32 / 60.0
        } else {
            0.0
        };
        real_sec.max(frame_sec)
    }
}

fn reserved_key(key: i32, alt: bool) -> bool {
    matches!(key, scancode::F1 | scancode::F11 | scancode::F12) || (key == scancode::RETURN && alt)
}

fn chat_name(state: &UiState, from_player: u8) -> &str {
    if from_player == state.netplay_player_index {
        if state.netplay_own_name.is_empty() {
            "You"
        } else {
            &state.netplay_own_name
        }
    } else if state.netplay_peer_name.is_empty() {
        "Peer"
    } else {
        &state.netplay_peer_name
    }
}

fn combo(ui: &Ui, label: &str, value: &mut String, choices: &[&str]) -> bool {
    let mut changed = false;
    if let Some(token) = ui.begin_combo(label, value.as_str()) {
        for choice in choices {
            if ui
                .selectable_config(*choice)
                .selected(value.as_str() == *choice)
                .build()
            {
                *value = (*choice).to_owned();
                changed = true;
            }
        }
        token.end();
    }
    changed
}

fn draw_video_tab(ui: &Ui, settings: &mut FrontendSettings) -> bool {
    let mut changed = false;
    changed |= combo(
        ui,
        "Scale",
        &mut settings.video_scale,
        &["1", "2", "3", "4", "auto", "auto-integer"],
    );
    let mut border = settings.border as i32;
    if ui.slider_i32("Widescreen border (restart)", &mut border, 0, 160) {
        settings.border = border.max(0) as u32;
        changed = true;
    }
    changed |= combo(
        ui,
        "Filtering",
        &mut settings.filter,
        &["nearest", "linear"],
    );
    changed |= combo(
        ui,
        "Interpolation",
        &mut settings.interpolation,
        &["off", "linear", "fit"],
    );
    changed |= combo(
        ui,
        "Interpolation fields",
        &mut settings.interpolation_fields,
        &["none", "geometry", "palette", "geometry,palette"],
    );
    changed |= ui.checkbox("Motion interpolation", &mut settings.motion_interp);
    ui.text_wrapped(
        "Motion interpolation: experimental temporal sprite/scroll interpolation at display \
         refresh; adds one native frame of positional latency.",
    );
    ui.text_wrapped(
        "Scale, filtering and interpolation apply live. Border changes apply on restart. CLI \
         flags override preferences on launch.",
    );
    changed
}

fn draw_shaders_tab(
    ui: &Ui,
    settings: &mut FrontendSettings,
    state: &UiState,
    actions: &mut Vec<UiAction>,
) -> bool {
    let changed = combo(
        ui,
        "Post-process",
        &mut settings.postprocess,
        &["off", "crt", "user"],
    );
    if changed && settings.postprocess != "user" {
        actions.push(UiAction::new(UiActionKind::ApplyPostprocess));
    }
    if settings.postprocess == "user" {
        ui.input_text("Shader file", &mut settings.user_shader)
            .capacity_hint(1001)
            .build();
        ui.text_wrapped(
            "Metal: .metal, entry f3_postprocess. Vulkan: .spv, entry main. One source \
             texture/sampler and float4 dimensions/scale/time uniform; see README.",
        );
        ui.with_disabled_if(settings.user_shader.is_empty(), || {
            if ui.button("Load / reload shader") {
                actions.push(UiAction::new(UiActionKind::ApplyPostprocess));
            }
        });
    }
    ui.text(format!("Active: {}", state.active_postprocess));
    ui.text_wrapped(
        "Default off. Post-processing affects GPU presentation/screenshots only, never native \
         pixels, simulation or the menu. A failed load retains the last valid shader.",
    );
    changed
}

fn draw_save_states_tab(
    ui: &Ui,
    settings: &mut FrontendSettings,
    state: &UiState,
    actions: &mut Vec<UiAction>,
    save_slot: &mut u32,
) -> bool {
    let mut changed = false;
    let mut slot = *save_slot as i32;
    if ui.slider_i32("Slot", &mut slot, 0, 9) {
        *save_slot = slot.max(0) as u32;
    }
    ui.with_disabled_if(state.netplay_active, || {
        if ui.button("Save") {
            actions.push(UiAction::with_slot(UiActionKind::SaveState, *save_slot));
        }
        ui.same_line();
        if ui.button("Load") {
            actions.push(UiAction::with_slot(UiActionKind::LoadState, *save_slot));
        }
    });
    if state.netplay_active {
        ui.text_colored(
            [1.0, 0.6, 0.2, 1.0],
            "Save/load states disabled during active netplay match.",
        );
    }
    if ui.button("Screenshot (F12)") {
        actions.push(UiAction::new(UiActionKind::Screenshot));
    }
    ui.separator_with_text("Startup");
    changed |= ui.checkbox("Fast boot (next launch)", &mut settings.fast_boot);
    changed |= ui.checkbox("Boot state cache (next launch)", &mut settings.boot_cache);
    ui.text_wrapped(
        "Fast boot runs the power-on frames without presentation and uses a locally generated \
         initialised EEPROM. The boot cache stores that post-boot state so later launches skip \
         it. Both are host-side only and never change emulation. Saved with Save preferences.",
    );
    changed
}

fn draw_input_tab(ui: &Ui, settings: &mut FrontendSettings, capture: &mut Option<Capture>) -> bool {
    let mut changed = false;
    for player in 0..PLAYER_COUNT {
        let _player_id = ui.push_id(player as i32);
        ui.separator_with_text(format!("Player {}", player + 1));
        let mut slot = settings.profiles[player].device_slot;
        if ui.slider_i32("Gamepad device ordinal", &mut slot, 0, 15) {
            settings.profiles[player].device_slot = slot;
            changed = true;
        }
        for (control, binding) in settings.profiles[player].controls.iter_mut().enumerate() {
            let _control_id = ui.push_id(control as i32);
            let key_name = if binding.key == scancode::UNKNOWN {
                "unbound".to_owned()
            } else {
                sdl::scancode_name(binding.key)
            };
            ui.text(format!(
                "{}: {} | button {} axis {} ({:+})",
                CONTROL_NAMES[control], key_name, binding.button, binding.axis, binding.direction
            ));
            ui.same_line();
            if ui.small_button("Key") {
                *capture = Some(Capture {
                    profile: player,
                    control,
                    gamepad: false,
                });
            }
            ui.same_line();
            if ui.small_button("Pad") {
                *capture = Some(Capture {
                    profile: player,
                    control,
                    gamepad: true,
                });
            }
            ui.same_line();
            if ui.small_button("Clear") {
                *binding = InputBinding::default();
                changed = true;
            }
        }
    }
    if capture.is_some() {
        ui.text("Press a key or gamepad control on the selected device. Escape cancels.");
    }
    ui.text_wrapped(
        "F1/F11/F12 and Alt+Enter are reserved. Device ordinal follows connected SDL gamepads; \
         hotplug releases all controls. No gamepad bindings are added by default. Players 3/4 and \
         buttons 4/5/6 are offline only; Left/Right also drive native dial/paddle counters.",
    );
    changed
}
