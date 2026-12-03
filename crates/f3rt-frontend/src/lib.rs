//! Taito F3 frontend runtime, settings, Dear ImGui overlay, and motion regression tool.

pub mod audio_pacer;
pub mod capture_io;
pub mod config_file;
pub mod fast_boot;
pub mod frame_slots;
pub mod input;
pub mod input_script;
pub mod seeded_inputs;
pub mod settings;
pub mod state;

#[cfg(feature = "sdl")]
pub mod imgui_sdl3;
#[cfg(feature = "sdl")]
pub mod ui;

#[cfg(feature = "gpu")]
pub mod motion;

pub mod app;
