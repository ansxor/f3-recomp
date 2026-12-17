//! Taito F3 frontend runtime, settings, egui overlay, and motion regression tool.

pub mod audio_pacer;
pub mod capture_io;
pub mod config_file;
pub mod fast_boot;
pub mod frame_slots;
pub mod oracle;
pub mod seeded_inputs;
pub mod settings;
pub mod state;

#[cfg(feature = "sdl")]
mod egui_cpu;
#[cfg(feature = "gpu")]
mod egui_gpu;
#[cfg(feature = "sdl")]
mod egui_input;
#[cfg(feature = "sdl")]
mod egui_sdl3;
#[cfg(feature = "sdl")]
mod sdl;
#[cfg(feature = "sdl")]
pub mod ui;

#[cfg(feature = "gpu")]
pub mod motion;

pub mod app;
