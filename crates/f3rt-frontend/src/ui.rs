//! Pause menu, settings, save states, and input remapping.

#[cfg(feature = "gpu")]
use f3rt_video::gpu::OverlayTarget;

use crate::egui_sdl3::{EguiBackend, Target};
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

/// A requested host action, mirroring `f3rt::UiActionKind`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiActionKind {
    SaveState,
    LoadState,
    Screenshot,
    ApplySettings,
    ApplyPostprocess,
    SavePreferences,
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
}

impl Default for UiState {
    fn default() -> Self {
        Self {
            status: String::new(),
            message: String::new(),
            active_postprocess: "off".to_owned(),
            set: String::new(),
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Capture {
    profile: usize,
    control: usize,
    gamepad: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Tab {
    Video,
    Shaders,
    Audio,
    SaveStates,
    Input,
}

pub struct FrontendUi {
    target: Option<Target>,
    backend: Option<EguiBackend>,
    opened: bool,
    menu: Menu,
}

struct Menu {
    show_gpu_tabs: bool,
    active_tab: Tab,
    settings: FrontendSettings,
    save_slot: u32,
    actions: Vec<UiAction>,
    capture: Option<Capture>,
}

impl Menu {
    fn show(&mut self, ui: &mut egui::Ui, state: &UiState) {
        ui.horizontal_wrapped(|ui| {
            ui.strong(&state.status);
            ui.weak(&state.set);
        });
        if !state.message.is_empty() {
            ui.colored_label(ui.visuals().warn_fg_color, &state.message);
        }
        ui.horizontal_wrapped(|ui| {
            if self.show_gpu_tabs {
                ui.selectable_value(&mut self.active_tab, Tab::Video, "Video");
                ui.selectable_value(&mut self.active_tab, Tab::Shaders, "Shaders");
            }
            ui.selectable_value(&mut self.active_tab, Tab::Audio, "Audio");
            ui.selectable_value(&mut self.active_tab, Tab::SaveStates, "Save states");
            ui.selectable_value(&mut self.active_tab, Tab::Input, "Input");
        });
        if self.active_tab != Tab::Input {
            self.capture = None;
        }
        ui.separator();
        let footer = ui.spacing().interact_size.y + 32.0;
        let changed = egui::ScrollArea::vertical()
            .id_salt(self.active_tab)
            .max_height((ui.available_height() - footer).max(72.0))
            .auto_shrink([false, false])
            .show(ui, |ui| self.show_tab(ui, state))
            .inner;
        if changed {
            self.actions
                .push(UiAction::new(UiActionKind::ApplySettings));
        }
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            if ui.button("Save preferences").clicked() {
                self.actions
                    .push(UiAction::new(UiActionKind::SavePreferences));
            }
            ui.weak("Only this button writes the config file.");
        });
    }

    fn show_tab(&mut self, ui: &mut egui::Ui, state: &UiState) -> bool {
        match self.active_tab {
            Tab::Video => draw_video_tab(ui, &mut self.settings),
            Tab::Shaders => draw_shaders_tab(ui, &mut self.settings, state, &mut self.actions),
            Tab::Audio => draw_audio_tab(ui, &mut self.settings),
            Tab::SaveStates => draw_save_states_tab(
                ui,
                &mut self.settings,
                &mut self.actions,
                &mut self.save_slot,
            ),
            Tab::Input => draw_input_tab(ui, &mut self.settings, &mut self.capture),
        }
    }
}

impl FrontendUi {
    pub(crate) fn new(target: Target, settings: FrontendSettings) -> Self {
        let show_gpu_tabs = target.is_gpu();
        let active_tab = if show_gpu_tabs {
            Tab::Video
        } else {
            Tab::Audio
        };
        Self {
            target: Some(target),
            backend: None,
            opened: false,
            menu: Menu {
                show_gpu_tabs,
                settings,
                active_tab,
                save_slot: 0,
                actions: Vec::new(),
                capture: None,
            },
        }
    }

    pub fn settings(&self) -> &FrontendSettings {
        &self.menu.settings
    }

    pub fn settings_mut(&mut self) -> &mut FrontendSettings {
        &mut self.menu.settings
    }

    pub fn open(&self) -> bool {
        self.opened
    }

    /// Opens or closes the menu. Either visibility transition releases held input.
    pub fn set_open(&mut self, opened: bool) -> Result<(), String> {
        if self.opened == opened {
            return Ok(());
        }
        if opened && let Some(target) = self.target.take() {
            self.backend = Some(EguiBackend::new(target)?);
        }
        self.opened = opened;
        self.menu.capture = None;
        if !opened && let Some(backend) = self.backend.as_mut() {
            backend.close();
        }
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
    /// capture is in progress), and UI input is forwarded to the egui backend while the menu is
    /// open. Binding-capture input is consumed here and never reaches egui.
    pub(crate) fn process_event(&mut self, event: &Event) -> Result<bool, String> {
        if let Some(capture) = self.menu.capture
            && let Some(input) = event.input()
        {
            if matches!(input, InputEvent::WindowFocusLost)
                && let Some(backend) = &mut self.backend
            {
                backend.process_event(event);
            }
            let binding = match input {
                InputEvent::Key {
                    scancode,
                    down: true,
                    repeat: false,
                    alt,
                } => {
                    if scancode == scancode::ESCAPE {
                        self.menu.capture = None;
                        return Ok(true);
                    }
                    if capture.gamepad || reserved_key(scancode, alt) {
                        return Ok(true);
                    }
                    InputBinding {
                        key: scancode,
                        ..Default::default()
                    }
                }
                InputEvent::GamepadButton {
                    button, down: true, ..
                } if capture.gamepad => InputBinding {
                    button,
                    ..Default::default()
                },
                InputEvent::GamepadAxis { axis, value, .. }
                    if capture.gamepad && value.unsigned_abs() > 16000 =>
                {
                    InputBinding {
                        axis,
                        direction: i32::from(value.signum()),
                        ..Default::default()
                    }
                }
                InputEvent::WindowFocusLost | InputEvent::GamepadRemoved { .. } => {
                    self.menu.capture = None;
                    return Ok(true);
                }
                _ => return Ok(true),
            };
            self.menu.settings.profiles[capture.profile].controls[capture.control] = binding;
            self.menu.capture = None;
            self.menu
                .actions
                .push(UiAction::new(UiActionKind::ApplySettings));
            return Ok(true);
        }

        if self.opened
            && let Some(backend) = self.backend.as_mut()
        {
            backend.process_event(event);
        }

        if let Some(key) = event.key_down()
            && !key.repeat
        {
            if key.scancode == scancode::F1 {
                self.set_open(!self.opened)?;
                return Ok(true);
            }
            if key.scancode == scancode::F12 {
                self.menu
                    .actions
                    .push(UiAction::new(UiActionKind::Screenshot));
                return Ok(true);
            }
            if key.scancode == scancode::ESCAPE && self.opened {
                self.set_open(false)?;
                return Ok(true);
            }
        }

        Ok(self.opened && event.is_ui_input())
    }

    /// Drains pending host actions.
    pub fn take_actions(&mut self) -> Vec<UiAction> {
        std::mem::take(&mut self.menu.actions)
    }

    /// Builds one egui frame. Call it even when baked presentation is paused.
    pub fn draw(&mut self, state: &UiState) -> Result<(), String> {
        if !self.opened {
            return Ok(());
        }
        let mut visible = true;
        let backend = self.backend.as_mut().expect("open menu has a renderer");
        backend.draw(|ctx| {
            egui::Window::new("F3 runtime")
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .default_size([580.0, 460.0])
                .collapsible(false)
                .open(&mut visible)
                .show(ctx, |ui| self.menu.show(ui, state));
        })?;
        self.set_open(visible)
    }

    /// Renders the built frame through the SDL_Renderer backend.
    pub(crate) fn render_cpu(&mut self) -> Result<(), String> {
        if self.opened
            && let Some(backend) = self.backend.as_mut()
        {
            backend.render_cpu()?;
        }
        Ok(())
    }

    /// Draws the built frame on top of `target`, after the game blit and before submission.
    #[cfg(feature = "gpu")]
    pub(crate) fn render_gpu(&mut self, target: OverlayTarget<'_>) -> Result<(), String> {
        if self.opened
            && let Some(backend) = self.backend.as_mut()
        {
            backend.render_gpu(target)?;
        }
        Ok(())
    }

    /// Starts capturing the next key or gamepad control for `profile`/`control`.
    pub fn start_capture(&mut self, profile: usize, control: usize, gamepad: bool) {
        if profile < PLAYER_COUNT && control < CONTROL_COUNT {
            self.menu.capture = Some(Capture {
                profile,
                control,
                gamepad,
            });
        }
    }

    pub fn capturing(&self) -> bool {
        self.menu.capture.is_some()
    }
}

fn reserved_key(key: i32, alt: bool) -> bool {
    matches!(key, scancode::F1 | scancode::F11 | scancode::F12) || (key == scancode::RETURN && alt)
}

fn hint(ui: &mut egui::Ui, text: &str) {
    ui.add(egui::Label::new(egui::RichText::new(text).small().weak()).wrap());
}

fn combo(ui: &mut egui::Ui, id_salt: &str, value: &mut String, choices: &[&str]) -> bool {
    let mut changed = false;
    let _ = egui::ComboBox::from_id_salt(id_salt)
        .selected_text(value.as_str())
        .width(190.0)
        .show_ui(ui, |ui| {
            for &choice in choices {
                if ui.selectable_label(value == choice, choice).clicked() && value != choice {
                    choice.clone_into(value);
                    changed = true;
                }
            }
        });
    changed
}

fn draw_video_tab(ui: &mut egui::Ui, settings: &mut FrontendSettings) -> bool {
    let mut changed = false;
    egui::Grid::new("video_settings")
        .num_columns(2)
        .spacing([16.0, 8.0])
        .show(ui, |ui| {
            ui.label("Scale");
            changed |= combo(
                ui,
                "video_scale",
                &mut settings.video_scale,
                &["1", "2", "3", "4", "auto", "auto-integer"],
            );
            ui.end_row();
            ui.label("Widescreen border (restart)");
            changed |= ui
                .add(egui::Slider::new(&mut settings.border, 0..=160))
                .changed();
            ui.end_row();
            ui.label("Filtering");
            changed |= combo(
                ui,
                "video_filter",
                &mut settings.filter,
                &["nearest", "linear"],
            );
            ui.end_row();
            ui.label("Interpolation");
            changed |= combo(
                ui,
                "video_interpolation",
                &mut settings.interpolation,
                &["off", "linear", "fit"],
            );
            ui.end_row();
            ui.label("Interpolation fields");
            changed |= combo(
                ui,
                "video_interpolation_fields",
                &mut settings.interpolation_fields,
                &["none", "geometry", "palette", "geometry,palette"],
            );
            ui.end_row();
        });
    changed |= ui
        .checkbox(&mut settings.motion_interp, "Motion interpolation")
        .changed();
    hint(
        ui,
        "Motion interpolation: experimental temporal sprite/scroll interpolation at display \
         refresh; adds one native frame of positional latency.",
    );
    hint(
        ui,
        "Scale, filtering and interpolation apply live. Border changes apply on restart. CLI \
         flags override preferences on launch.",
    );
    changed
}

fn draw_shaders_tab(
    ui: &mut egui::Ui,
    settings: &mut FrontendSettings,
    state: &UiState,
    actions: &mut Vec<UiAction>,
) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.label("Post-process");
        changed |= combo(
            ui,
            "postprocess",
            &mut settings.postprocess,
            &["off", "crt", "user"],
        );
    });
    if changed && settings.postprocess != "user" {
        actions.push(UiAction::new(UiActionKind::ApplyPostprocess));
    }
    if settings.postprocess == "user" {
        ui.add_space(4.0);
        ui.label("Shader file");
        ui.add(
            egui::TextEdit::singleline(&mut settings.user_shader)
                .hint_text("Path to shader source")
                .desired_width(f32::INFINITY),
        );
        hint(
            ui,
            "Metal: .metal, entry f3_postprocess. Vulkan: .spv, entry main. One source \
             texture/sampler and float4 dimensions/scale/time uniform; see README.",
        );
        let can_load = !settings.user_shader.is_empty();
        if ui
            .add_enabled(can_load, egui::Button::new("Load / reload shader"))
            .on_disabled_hover_text("Enter a shader file path first.")
            .clicked()
        {
            actions.push(UiAction::new(UiActionKind::ApplyPostprocess));
        }
    }
    ui.add_space(4.0);
    ui.label(format!("Active: {}", state.active_postprocess));
    hint(
        ui,
        "Default off. Post-processing affects GPU presentation/screenshots only, never native \
         pixels, simulation or the menu. A failed load retains the last valid shader.",
    );
    changed
}

fn draw_audio_tab(ui: &mut egui::Ui, settings: &mut FrontendSettings) -> bool {
    let mut changed = false;
    egui::Grid::new("audio_settings")
        .num_columns(2)
        .spacing([16.0, 8.0])
        .show(ui, |ui| {
            ui.label("Host output volume");
            changed |= ui
                .add(egui::Slider::new(&mut settings.volume, 0.0..=1.0).fixed_decimals(2))
                .changed();
            ui.end_row();
        });
    hint(
        ui,
        "Volume changes host SDL output gain only. Emulated PCM and WAV captures remain unchanged.",
    );
    changed
}

fn draw_save_states_tab(
    ui: &mut egui::Ui,
    settings: &mut FrontendSettings,
    actions: &mut Vec<UiAction>,
    save_slot: &mut u32,
) -> bool {
    let mut changed = false;
    egui::Grid::new("save_state_slot")
        .num_columns(2)
        .spacing([16.0, 8.0])
        .show(ui, |ui| {
            ui.label("Slot");
            ui.add(egui::Slider::new(save_slot, 0..=9));
            ui.end_row();
        });
    ui.horizontal(|ui| {
        if ui.button("Save").clicked() {
            actions.push(UiAction::with_slot(UiActionKind::SaveState, *save_slot));
        }
        if ui.button("Load").clicked() {
            actions.push(UiAction::with_slot(UiActionKind::LoadState, *save_slot));
        }
        if ui.button("Screenshot (F12)").clicked() {
            actions.push(UiAction::new(UiActionKind::Screenshot));
        }
    });
    ui.add_space(8.0);
    ui.strong("Startup");
    changed |= ui
        .checkbox(&mut settings.fast_boot, "Fast boot (next launch)")
        .changed();
    changed |= ui
        .checkbox(&mut settings.boot_cache, "Boot state cache (next launch)")
        .changed();
    hint(
        ui,
        "Fast boot runs the power-on frames without presentation and uses a locally generated \
         initialised EEPROM. The boot cache stores that post-boot state so later launches skip \
         it. Both are host-side only and never change emulation. Saved with Save preferences.",
    );
    changed
}

fn draw_input_tab(
    ui: &mut egui::Ui,
    settings: &mut FrontendSettings,
    capture: &mut Option<Capture>,
) -> bool {
    let mut changed = false;
    let warn_color = ui.visuals().warn_fg_color;
    for player in 0..PLAYER_COUNT {
        ui.push_id(("input_player", player), |ui| {
            if player != 0 {
                ui.add_space(8.0);
            }
            ui.strong(format!("Player {}", player + 1));
            egui::Grid::new(("input_device", player))
                .num_columns(2)
                .spacing([16.0, 8.0])
                .show(ui, |ui| {
                    ui.label("Gamepad device ordinal");
                    let mut slot = settings.profiles[player].device_slot;
                    if ui.add(egui::Slider::new(&mut slot, 0..=15)).changed() {
                        settings.profiles[player].device_slot = slot;
                        changed = true;
                    }
                    ui.end_row();
                });
            egui::Grid::new(("input_bindings", player))
                .num_columns(5)
                .striped(true)
                .spacing([8.0, 4.0])
                .show(ui, |ui| {
                    ui.strong("Control");
                    ui.strong("Binding");
                    ui.label("");
                    ui.label("");
                    ui.label("");
                    ui.end_row();
                    for (control, binding) in
                        settings.profiles[player].controls.iter_mut().enumerate()
                    {
                        let capturing_here = capture
                            .as_ref()
                            .is_some_and(|c| c.profile == player && c.control == control);
                        let label = if capturing_here {
                            egui::RichText::new(CONTROL_NAMES[control])
                                .strong()
                                .color(warn_color)
                        } else {
                            egui::RichText::new(CONTROL_NAMES[control])
                        };
                        ui.label(label);
                        if capturing_here {
                            ui.colored_label(warn_color, "Waiting… (Esc cancels)");
                        } else {
                            ui.horizontal(|ui| {
                                if binding.key != scancode::UNKNOWN {
                                    ui.label(sdl::scancode_name(binding.key));
                                }
                                if binding.button >= 0 {
                                    ui.label(format!("Button {}", binding.button));
                                } else if binding.axis >= 0 {
                                    ui.label(format!(
                                        "Axis {} ({:+})",
                                        binding.axis, binding.direction
                                    ));
                                } else if binding.key == scancode::UNKNOWN {
                                    ui.weak("Unbound");
                                }
                            });
                        }
                        if ui
                            .small_button("Key")
                            .on_hover_text("Capture keyboard key")
                            .clicked()
                        {
                            *capture = Some(Capture {
                                profile: player,
                                control,
                                gamepad: false,
                            });
                        }
                        if ui
                            .small_button("Pad")
                            .on_hover_text("Capture gamepad control")
                            .clicked()
                        {
                            *capture = Some(Capture {
                                profile: player,
                                control,
                                gamepad: true,
                            });
                        }
                        if ui
                            .small_button("Clear")
                            .on_hover_text("Reset binding")
                            .clicked()
                        {
                            *binding = InputBinding::default();
                            changed = true;
                        }
                        ui.end_row();
                    }
                });
        });
    }
    if capture.is_some() {
        ui.add_space(6.0);
        ui.colored_label(
            warn_color,
            "Press a key or gamepad control on the selected device. Escape cancels.",
        );
    }
    ui.add_space(4.0);
    hint(
        ui,
        "F1/F11/F12 and Alt+Enter are reserved. Device ordinal follows connected SDL gamepads; \
         hotplug releases all controls. No gamepad bindings are added by default. Left/Right \
         also drive native dial/paddle counters.",
    );
    changed
}
