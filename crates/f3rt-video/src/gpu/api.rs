//! Renderer request types and host-side validation.

use std::time::{Duration, Instant};

#[cfg(feature = "gpu")]
use super::sdl_gpu::GpuTexture;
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
    /// Live alpha sampled after drawable acquisition.
    Live {
        frame_start: Instant,
        period: Duration,
    },
}

impl PresentTiming {
    pub fn is_live(&self) -> bool {
        matches!(self, Self::Live { .. })
    }
}

/// One presentation request. `capture_path` is borrowed for the call.
#[derive(Clone, Copy, Default)]
pub struct PresentRequest<'a> {
    /// Block for the swapchain and any display tick. False skips the frame when the GPU is busy:
    /// nothing is uploaded or rendered, and no fence is waited on.
    pub wait: bool,
    pub timing: PresentTiming,
    /// Empty: one full-window blit. Otherwise the left half shows this (already oriented)
    /// surface and the right half the presented game image.
    #[cfg(feature = "gpu")]
    pub left_pane: Option<&'a GpuTexture>,
    /// One-shot PNG of the full-window composition submitted to the drawable.
    pub capture_path: Option<&'a str>,
}

impl PresentTiming {
    #[cfg(any(feature = "gpu", test))]
    pub(super) fn sample_alpha(self, elapsed: impl FnOnce(Instant) -> Duration) -> Option<f32> {
        match self {
            Self::Canonical => None,
            Self::Fixed(alpha) => Some(alpha),
            Self::Live { period, .. } if period.is_zero() => Some(1.0),
            Self::Live {
                frame_start,
                period,
            } => Some((elapsed(frame_start).as_secs_f64() / period.as_secs_f64()).min(1.0) as f32),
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
    fn live_alpha_uses_the_frame_start_and_clamps_to_one_period() {
        let frame_start = Instant::now();
        let period = Duration::from_millis(10);
        let live = PresentTiming::Live {
            frame_start,
            period,
        };
        for (offset, expected) in [(0, 0.0), (5, 0.5), (10, 1.0), (20, 1.0)] {
            assert_eq!(
                live.sample_alpha(
                    |start| (frame_start + Duration::from_millis(offset)).duration_since(start)
                ),
                Some(expected)
            );
        }
        assert_eq!(
            live.sample_alpha(
                |start| (frame_start - Duration::from_millis(1)).saturating_duration_since(start)
            ),
            Some(0.0)
        );
        let zero = PresentTiming::Live {
            frame_start,
            period: Duration::ZERO,
        };
        assert_eq!(zero.sample_alpha(|_| unreachable!()), Some(1.0));
        assert_eq!(
            PresentTiming::Fixed(0.25).sample_alpha(|_| unreachable!()),
            Some(0.25)
        );
        assert_eq!(
            PresentTiming::Canonical.sample_alpha(|_| unreachable!()),
            None
        );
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
