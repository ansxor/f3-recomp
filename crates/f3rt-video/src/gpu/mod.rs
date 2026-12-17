//! Scene preparation and optional SDL GPU presentation.

mod api;
mod motion;

#[cfg(any(feature = "gpu", test))]
mod encode;
#[cfg(any(feature = "gpu", test))]
mod interp;
#[cfg(any(feature = "gpu", test))]
mod scene_layout;
#[cfg(any(feature = "gpu", test))]
mod user_spirv;

#[cfg(feature = "gpu")]
mod pacing;
#[cfg(all(feature = "gpu", target_os = "macos"))]
mod pacing_macos;
#[cfg(feature = "gpu")]
mod postprocess;
#[cfg(feature = "gpu")]
mod scene_pass;
#[cfg(feature = "gpu")]
mod sdl_gpu;
#[cfg(feature = "gpu")]
mod shaders;
#[cfg(feature = "gpu")]
mod video;

pub use api::{
    GpuVideoConfig, InterpolationFields, Postprocess, PresentRequest, PresentTiming, RenderRequest,
    VideoInterpolation,
};
pub use motion::{GpuMotionHistory, MotionInterpolationStats, MotionResult, MotionState};
#[cfg(feature = "gpu")]
pub use {
    sdl_gpu::{GpuDevice, GpuTexture, Overlay, OverlayTarget},
    shaders::{EGUI_FRAG, EGUI_VERT, Shader},
    video::GpuVideo,
};
