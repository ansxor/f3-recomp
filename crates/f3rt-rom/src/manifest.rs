//! Manifest records emitted by `recomp compile-roms`.

pub use f3rt_machine::InputConfig;
pub use f3rt_video::config::VideoConfig;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum AudioDriverLayout {
    Standard = 0,
    Early = 1,
    EarlyArabian = 2,
}

impl AudioDriverLayout {
    pub const fn as_u8(self) -> u8 {
        self as u8
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Chip {
    pub file: &'static str,
    pub size: usize,
    pub crc: u32,
    pub sha1: &'static str,
    pub short_size: usize,
    pub short_crc: u32,
    pub short_sha1: &'static str,
    pub offset: usize,
    pub stride: usize,
    pub group: usize,
    pub source_offset: usize,
    pub length: usize,
    pub word_swap: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Region {
    pub size: usize,
    pub mapped_size: usize,
    pub fill: u8,
    pub chips: &'static [Chip],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Game {
    pub id: &'static str,
    pub pref_dir: &'static str,
    pub video: VideoConfig,
    pub input: InputConfig,
    pub sound_bankswitch: bool,
    pub sound_driver_layout: AudioDriverLayout,
    /// `[rom, sprites, sprites_hi, tiles, tiles_hi, sound, samples, eeprom]`.
    pub regions: [Region; 8],
}
