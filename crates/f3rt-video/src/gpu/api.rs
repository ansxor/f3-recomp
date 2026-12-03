//! SDL-free renderer request types and validation, shared by the GPU backend and the ABI stubs.

use crate::config::{GameVideoOptions, Geometry, SpriteList};
use crate::game::ALL_LAYERS;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum VideoInterpolation {
    #[default]
    Off,
    Linear,
    Fit,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum InterpolationFields {
    #[default]
    None,
    Geometry,
    Palette,
    All,
}

impl InterpolationFields {
    pub const fn from_bits_truncate(bits: u8) -> Self {
        match bits & 3 {
            1 => Self::Geometry,
            2 => Self::Palette,
            3 => Self::All,
            _ => Self::None,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct GpuVideoConfig {
    pub options: GameVideoOptions,
    pub geometry: Geometry,
    pub linear: bool,
    pub vsync: bool,
    pub interpolation: VideoInterpolation,
    pub fields: InterpolationFields,
    pub rotation: u32,
}

/// Host-provided texture token. Only the presentation FFI boundary interprets it as a handle.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GpuSurface {
    pub texture: usize,
    pub width: u32,
    pub height: u32,
}

/// Presentation postprocessing preset.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Postprocess {
    #[default]
    Off,
    Crt,
    User,
}

/// One offscreen draw request.
#[derive(Clone, Copy, Debug)]
pub struct RenderRequest {
    pub sprites: SpriteList,
    /// Output/layer-mask diagnostics remain baseline unless `postprocess` is explicitly true.
    pub layer_mask: u32,
    /// Temporal geometry at this alpha (needs captured motion history); `None` renders the
    /// canonical frame.
    pub alpha: Option<f32>,
    pub postprocess: bool,
}

impl Default for RenderRequest {
    fn default() -> Self {
        Self {
            sprites: SpriteList::Presented,
            layer_mask: ALL_LAYERS,
            alpha: None,
            postprocess: false,
        }
    }
}

/// How a presenting command buffer got its drawable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg(feature = "gpu")]
pub enum PresentAcquire {
    DrawableReady,
    HeadlessProceed,
    SkipFrame,
}

/// Frame timing for presentation.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum PresentTiming {
    /// Static: canonical alpha.
    #[default]
    Canonical,
    /// Fixed alpha.
    Fixed(f32),
    /// Live alpha sampled after acquisition: `elapsed_ns` measured from the native frame start on
    /// the host monotonic clock until `present()` entry, plus the monotonic wait duration inside
    /// `present()`. Keeping elapsed time relative avoids comparing epochs across C++ and Rust clocks.
    Live { elapsed_ns: i64, period_ns: i64 },
}

impl PresentTiming {
    pub fn is_live(&self) -> bool {
        matches!(self, Self::Live { .. })
    }
}

/// One presentation request. `capture_path` is borrowed for the call.
#[derive(Clone, Copy, Debug)]
pub struct PresentRequest<'a> {
    /// Block for the swapchain and any display tick. False skips the frame when the GPU is busy:
    /// nothing is uploaded or rendered, and no fence is waited on.
    pub wait: bool,
    pub timing: PresentTiming,
    /// Empty: one full-window blit. Otherwise the left half shows this (already oriented)
    /// surface and the right half the presented game image.
    pub left_pane: GpuSurface,
    /// One-shot PNG of the full-window composition submitted to the drawable.
    pub capture_path: Option<&'a str>,
}

impl Default for PresentRequest<'_> {
    fn default() -> Self {
        Self {
            wait: false,
            timing: PresentTiming::Canonical,
            left_pane: GpuSurface::default(),
            capture_path: None,
        }
    }
}

impl PresentRequest<'_> {
    /// Live motion alpha is the elapsed fraction of the native frame period.
    pub fn sample_alpha(&self, acquire_elapsed: std::time::Duration) -> Option<f32> {
        match self.timing {
            PresentTiming::Canonical => None,
            PresentTiming::Fixed(alpha) => Some(alpha),
            PresentTiming::Live {
                elapsed_ns,
                period_ns,
            } => {
                if period_ns <= 0 {
                    return Some(1.0);
                }
                let total_ns = i128::from(elapsed_ns) + acquire_elapsed.as_nanos() as i128;
                let elapsed = total_ns as f64 / 1.0e9;
                let period = period_ns as f64 / 1.0e9;
                Some((elapsed / period).clamp(0.0, 1.0) as f32)
            }
        }
    }
}

/// Bytes per 16x16 tile.
#[cfg(any(feature = "gpu", test))]
pub const TILE_BYTES: u32 = 256;

/// Throws unless both ROMs are non-empty whole tiles that fit 32-bit offsets.
#[cfg(any(feature = "gpu", test))]
pub fn validate_tile_assets(pf_bytes: usize, sp_bytes: usize) -> Result<(), String> {
    let tile_bytes = TILE_BYTES as usize;
    let half = u32::MAX as usize / 2;
    if pf_bytes == 0
        || sp_bytes == 0
        || !pf_bytes.is_multiple_of(tile_bytes)
        || !sp_bytes.is_multiple_of(tile_bytes)
        || pf_bytes > half
        || sp_bytes > half
        || pf_bytes + sp_bytes > u32::MAX as usize
    {
        return Err("Incomplete GPU tile/sprite assets".to_owned());
    }
    Ok(())
}

/// Throws unless `rotation` is 0, 90 or 270.
#[cfg(any(feature = "gpu", test))]
pub fn validate_rotation(rotation: u32) -> Result<(), String> {
    if rotation != 0 && rotation != 90 && rotation != 270 {
        return Err("Unsupported GPU presentation rotation".to_owned());
    }
    Ok(())
}

/// Host-only GPU presentation options and asset validation, independent of any device.
#[cfg(feature = "gpu")]
pub fn validate_gpu_video_config(
    options: GameVideoOptions,
    rotation: u32,
    playfield_assets: &[u8],
    sprite_assets: &[u8],
) -> Result<(), String> {
    validate_rotation(rotation)?;
    if options.scale == 0
        || options.scale > GameVideoOptions::MAX_GPU_SCALE
        || options.border > GameVideoOptions::MAX_BORDER
    {
        return Err("Game GPU presentation scale/border out of range".to_owned());
    }
    validate_tile_assets(playfield_assets.len(), sprite_assets.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_alpha_is_sampled_from_relative_elapsed_duration() {
        use std::time::Duration;
        let live = PresentRequest {
            timing: PresentTiming::Live {
                elapsed_ns: 3_000_000,
                period_ns: 10_000_000,
            },
            ..PresentRequest::default()
        };
        let alpha = live
            .sample_alpha(Duration::from_millis(2))
            .expect("live alpha");
        assert!((alpha - 0.5).abs() < 1e-5, "alpha {alpha}");
        // Past the period clamps to 1.0.
        assert_eq!(live.sample_alpha(Duration::from_millis(20)), Some(1.0));
        // A scheduled start still slightly in the future clamps to 0.0 until acquire crosses it.
        let early = PresentRequest {
            timing: PresentTiming::Live {
                elapsed_ns: -4_000_000,
                period_ns: 10_000_000,
            },
            ..PresentRequest::default()
        };
        assert_eq!(early.sample_alpha(Duration::from_millis(1)), Some(0.0));
        let crossed = early
            .sample_alpha(Duration::from_millis(6))
            .expect("crossed alpha");
        assert!((crossed - 0.2).abs() < 1e-5, "crossed {crossed}");

        let zero = PresentRequest {
            timing: PresentTiming::Live {
                elapsed_ns: 0,
                period_ns: 0,
            },
            ..PresentRequest::default()
        };
        assert_eq!(zero.sample_alpha(Duration::ZERO), Some(1.0));
        let fixed = PresentRequest {
            timing: PresentTiming::Fixed(0.25),
            ..PresentRequest::default()
        };
        assert_eq!(fixed.sample_alpha(Duration::ZERO), Some(0.25));
        assert_eq!(PresentRequest::default().sample_alpha(Duration::ZERO), None);
    }

    #[test]
    fn tile_assets_reject_incomplete_roms() {
        let tile = TILE_BYTES as usize;
        assert_eq!(
            validate_tile_assets(0, tile).unwrap_err(),
            "Incomplete GPU tile/sprite assets"
        );
        assert_eq!(
            validate_tile_assets(tile, 0).unwrap_err(),
            "Incomplete GPU tile/sprite assets"
        );
        assert!(validate_tile_assets(tile - 1, tile).is_err());
        assert!(validate_tile_assets(tile, tile).is_ok());
    }

    #[test]
    fn tile_assets_reject_offsets_that_do_not_fit_32_bits() {
        // Each ROM must fit half of a 32-bit offset; the pair sums without overflow.
        assert!(validate_tile_assets(0x8000_0000, 256).is_err());
        assert!(validate_tile_assets(256, 0x8000_0000).is_err());
        assert!(validate_tile_assets(0x7FFF_FF00, 0x7FFF_FF00).is_ok());
        assert!(validate_tile_assets(510, 256).is_err());
    }

    #[test]
    fn rotation_accepts_only_portrait_right_angles() {
        assert!(validate_rotation(0).is_ok());
        assert!(validate_rotation(90).is_ok());
        assert!(validate_rotation(270).is_ok());
        for rotation in [1, 45, 180, 360] {
            assert_eq!(
                validate_rotation(rotation).unwrap_err(),
                "Unsupported GPU presentation rotation"
            );
        }
    }
}
