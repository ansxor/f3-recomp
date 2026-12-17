extern crate self as f3rt_rom;

pub mod manifest;

use std::fs::File;
use std::io::Read;
use std::path::Path;

pub use f3rt_machine::crc32::crc32;
use f3rt_machine::machine::MachineConfig;
use manifest::{Chip, Game, InputConfig, Region};
use sha1_checked::Sha1;

#[cfg(has_rom_manifest)]
mod generated {
    include!(env!("F3RT_ROM_MANIFEST_RS"));
}

#[cfg(not(has_rom_manifest))]
mod generated {
    pub static GAMES: &[crate::manifest::Game] = &[];
}

/// The manifest compiled into this executable.
pub fn games() -> &'static [Game] {
    generated::GAMES
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RomSet {
    pub name: String,
    pub video: manifest::VideoConfig,
    pub pref_dir: String,
    pub input: InputConfig,
    pub sound_bankswitch: bool,
    pub sound_driver_layout: u8,
    pub main: Vec<u8>,
    pub sprites: Vec<u8>,
    pub sprites_hi: Vec<u8>,
    pub tiles: Vec<u8>,
    pub tiles_hi: Vec<u8>,
    pub sound: Vec<u8>,
    pub samples: Vec<u8>,
    /// Optional immutable 128-byte factory image; guest writes never alter ROM assets.
    pub factory_eeprom: Vec<u8>,
}

impl RomSet {
    pub fn into_machine_config(self) -> (MachineConfig, String) {
        let config = MachineConfig {
            name: self.name,
            video: self.video,
            input: self.input,
            sound_bankswitch: self.sound_bankswitch,
            sound_driver_layout: self.sound_driver_layout,
            main: self.main,
            sprites: self.sprites,
            sprites_hi: self.sprites_hi,
            tiles: self.tiles,
            tiles_hi: self.tiles_hi,
            sound: self.sound,
            samples: self.samples,
            factory_eeprom: self.factory_eeprom,
        };
        (config, self.pref_dir)
    }
}

/// `crc32` of each of the seven image regions, in the C++ `rom_region_crcs` order.
pub fn rom_region_crcs(roms: &RomSet) -> [u32; 7] {
    [
        crc32(&roms.main),
        crc32(&roms.sprites),
        crc32(&roms.sprites_hi),
        crc32(&roms.tiles),
        crc32(&roms.tiles_hi),
        crc32(&roms.sound),
        crc32(&roms.samples),
    ]
}

/// SHA1 with collision detection (sha1collisiondetection); rejects detected attack inputs.
fn sha1_matches(bytes: &[u8], expected: &str) -> bool {
    let expected = expected.as_bytes();
    if expected.len() != 40 {
        return false;
    }
    let result = Sha1::try_digest(bytes);
    if result.has_collision() {
        return false;
    }
    let digest = result.hash();
    for (index, wanted) in expected.iter().enumerate() {
        let nibble = if index % 2 == 0 {
            digest[index / 2] >> 4
        } else {
            digest[index / 2] & 0xf
        };
        let actual = b"0123456789abcdef"[usize::from(nibble)];
        if !actual.eq_ignore_ascii_case(wanted) {
            return false;
        }
    }
    true
}

impl Chip {
    fn read(&self, dir: &Path) -> Result<Vec<u8>, String> {
        let path = dir.join(self.file);
        let path_text = path.to_string_lossy();
        let mut file = File::open(&path).map_err(|_| format!("Cannot open ROM: {path_text}"))?;
        let wrong_length = || format!("Wrong ROM length: {path_text}");
        let length = file.metadata().map_err(|_| wrong_length())?.len();
        let (crc, sha1) = if length == self.size as u64 {
            (self.crc, self.sha1)
        } else if self.short_size != 0
            && self.short_size < self.size
            && length == self.short_size as u64
        {
            (self.short_crc, self.short_sha1)
        } else {
            return Err(wrong_length());
        };
        let mut bytes = vec![0xff; self.size];
        let dump = &mut bytes[..length as usize];
        file.read_exact(dump)
            .map_err(|_| format!("Cannot read ROM: {path_text}"))?;
        if crc32(dump) != crc {
            return Err(format!("ROM CRC mismatch: {path_text}"));
        }
        if !sha1_matches(dump, sha1) {
            return Err(format!("ROM SHA1 mismatch: {path_text}"));
        }
        if length != self.size as u64
            && (crc32(&bytes) != self.crc || !sha1_matches(&bytes, self.sha1))
        {
            return Err(format!("Padded ROM integrity mismatch: {path_text}"));
        }
        Ok(bytes)
    }

    fn place(&self, bytes: &[u8], region: &mut [u8]) {
        let source = &bytes[self.source_offset..][..self.length];
        let target = &mut region[self.offset..];
        if self.word_swap {
            for (src, dst) in source
                .as_chunks::<2>()
                .0
                .iter()
                .zip(target.as_chunks_mut::<2>().0)
            {
                dst.copy_from_slice(&[src[1], src[0]]);
            }
        } else if self.stride == self.group {
            target[..self.length].copy_from_slice(source);
        } else {
            for (src, dst) in source
                .chunks_exact(self.group)
                .zip(target.chunks_mut(self.stride))
            {
                dst[..self.group].copy_from_slice(src);
            }
        }
    }
}

impl Region {
    fn load(&self, dir: &Path) -> Result<Vec<u8>, String> {
        let mut region = vec![self.fill; self.mapped_size];
        let mut continued: Vec<(&str, Vec<u8>)> = Vec::new();
        for (index, chip) in self.chips.iter().enumerate() {
            let bytes = match continued.iter().position(|(file, _)| *file == chip.file) {
                Some(index) => continued.swap_remove(index).1,
                None => chip.read(dir)?,
            };
            chip.place(&bytes, &mut region);
            if self.chips[index + 1..]
                .iter()
                .any(|next| next.file == chip.file)
            {
                continued.push((chip.file, bytes));
            }
        }
        if self.size != 0 {
            for offset in (self.size..self.mapped_size).step_by(self.size) {
                region.copy_within(..self.size, offset);
            }
        }
        Ok(region)
    }
}

impl Game {
    fn load(&self, dir: &Path) -> Result<RomSet, String> {
        let [
            main,
            sprites,
            sprites_hi,
            tiles,
            tiles_hi,
            sound,
            samples,
            eeprom,
        ] = &self.regions;
        Ok(RomSet {
            name: self.id.to_owned(),
            video: self.video,
            pref_dir: self.pref_dir.to_owned(),
            input: self.input,
            sound_bankswitch: self.sound_bankswitch,
            sound_driver_layout: self.sound_driver_layout.as_u8(),
            main: main.load(dir)?,
            sprites: sprites.load(dir)?,
            sprites_hi: sprites_hi.load(dir)?,
            tiles: tiles.load(dir)?,
            tiles_hi: tiles_hi.load(dir)?,
            sound: sound.load(dir)?,
            samples: samples.load(dir)?,
            factory_eeprom: eeprom.load(dir)?,
        })
    }
}

pub fn load_from(games: &[Game], dir: impl AsRef<Path>, set: &str) -> Result<RomSet, String> {
    games
        .iter()
        .find(|game| game.id == set)
        .ok_or_else(|| format!("Unsupported ROM set: {set}"))?
        .load(dir.as_ref())
}

/// Load `set` using the manifest compiled into this build.
pub fn load(dir: impl AsRef<Path>, set: &str) -> Result<RomSet, String> {
    load_from(games(), dir, set)
}
