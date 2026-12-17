//! Assembles ROM regions from the physical chip files a config names, and renders the Rust ROM
//! manifest. Chip identities are verified against the config's size, CRC32 and SHA-1.

use std::collections::{HashMap, HashSet};
use std::fmt::Write;
use std::fs;
use std::path::Path;

use sha1::{Digest, Sha1};

use super::{AudioDriverLayout, Chip, Config, Lane};
use crate::base::error::{Error, Result};
use crate::base::image::Image;
use crate::fail;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Region {
    Rom,
    Sprites,
    SpritesHi,
    Tiles,
    TilesHi,
    Sound,
    Samples,
    Eeprom,
}

const REGIONS: [Region; 8] = [
    Region::Rom,
    Region::Sprites,
    Region::SpritesHi,
    Region::Tiles,
    Region::TilesHi,
    Region::Sound,
    Region::Samples,
    Region::Eeprom,
];

#[derive(Debug, Clone, Copy)]
pub struct RomManifest<'a> {
    configs: &'a [Config],
}

fn region_spec(config: &Config, region: Region) -> (&'static str, &super::Region) {
    let regions = &config.regions;
    match region {
        Region::Rom => ("rom", &regions.rom),
        Region::Sprites => ("sprites", &regions.sprites),
        Region::SpritesHi => ("sprites_hi", &regions.sprites_hi),
        Region::Tiles => ("tiles", &regions.tiles),
        Region::TilesHi => ("tiles_hi", &regions.tiles_hi),
        Region::Sound => ("sound", &regions.sound),
        Region::Samples => ("samples", &regions.samples),
        Region::Eeprom => ("eeprom", &regions.eeprom),
    }
}

fn verify(chip: &Chip, bytes: &[u8], path: &str) -> Result<()> {
    if bytes.len() != chip.size {
        fail!(where = path, "size mismatch: expected {} bytes, got {}", chip.size, bytes.len());
    }
    if crc32fast::hash(bytes) != chip.crc {
        fail!(where = path, "CRC32 mismatch");
    }
    let sha1: String = Sha1::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    if sha1 != chip.sha1 {
        fail!(where = path, "SHA1 mismatch");
    }
    Ok(())
}

fn read_chip(lane: &Lane, rom_dir: &Path) -> Result<Vec<u8>> {
    let file = Path::new(&lane.file);
    let path = if file.is_relative() {
        rom_dir.join(file)
    } else {
        file.to_path_buf()
    };
    let path_text = path.to_string_lossy();
    let mut bytes =
        fs::read(&path).map_err(|error| Error::at(path_text.as_ref(), error.to_string()))?;
    if let Some(short) = &lane.short_dump
        && bytes.len() == short.size
    {
        verify(short, &bytes, &path_text)?;
        bytes.resize(lane.chip.size, 0xff);
    }
    verify(&lane.chip, &bytes, &path_text)?;
    Ok(bytes)
}

fn place(lane: &Lane, chip: &[u8], image: &mut [u8]) {
    if lane.word_swap {
        for byte in 0..lane.length {
            image[lane.offset + byte] = chip[lane.source_offset + (byte ^ 1)];
        }
    } else if lane.stride == lane.group {
        image[lane.offset..lane.offset + lane.length]
            .copy_from_slice(&chip[lane.source_offset..lane.source_offset + lane.length]);
    } else {
        for group in 0..lane.length / lane.group {
            let from = lane.source_offset + group * lane.group;
            let to = lane.offset + group * lane.stride;
            image[to..to + lane.group].copy_from_slice(&chip[from..from + lane.group]);
        }
    }
}

fn load_spec(region: &super::Region, rom_dir: &Path) -> Result<Image> {
    let mut image = vec![region.fill; region.mirror_size];
    let mut remaining: HashMap<&str, usize> = HashMap::new();
    for lane in &region.lanes {
        *remaining.entry(&lane.file).or_default() += 1;
    }
    let mut chips: HashMap<&str, Vec<u8>> = HashMap::new();
    for lane in &region.lanes {
        let chip = match chips.remove(lane.file.as_str()) {
            Some(chip) => chip,
            None => read_chip(lane, rom_dir)?,
        };
        place(lane, &chip, &mut image);
        let count = remaining.entry(&lane.file).or_default();
        *count -= 1;
        if *count > 0 {
            chips.insert(&lane.file, chip);
        }
    }
    for copy in 1..region.mirror_size.checked_div(region.size).unwrap_or(0) {
        image.copy_within(0..region.size, copy * region.size);
    }
    Ok(Image::new(0, image))
}

fn audio_driver_layout_rust(layout: AudioDriverLayout) -> &'static str {
    match layout {
        AudioDriverLayout::Standard => "Standard",
        AudioDriverLayout::Early => "Early",
        AudioDriverLayout::EarlyArabian => "EarlyArabian",
    }
}

fn render_rust_lane(out: &mut String, lane: &Lane) {
    let (short_size, short_crc, short_sha1) = match &lane.short_dump {
        None => (0, 0, String::new()),
        Some(chip) => (chip.size, chip.crc, chip.sha1.clone()),
    };
    writeln!(
        out,
        r#"                    crate::manifest::Chip {{
                        file: {:?},
                        size: {},
                        crc: 0x{:08x},
                        sha1: {:?},
                        short_size: {short_size},
                        short_crc: 0x{short_crc:08x},
                        short_sha1: {:?},
                        offset: {},
                        stride: {},
                        group: {},
                        source_offset: {},
                        length: {},
                        word_swap: {},
                    }},"#,
        lane.file,
        lane.chip.size,
        lane.chip.crc,
        lane.chip.sha1,
        short_sha1,
        lane.offset,
        lane.stride,
        lane.group,
        lane.source_offset,
        lane.length,
        lane.word_swap
    )
    .unwrap();
}

impl<'a> RomManifest<'a> {
    pub fn of_configs(configs: &'a [Config]) -> Result<RomManifest<'a>> {
        let mut ids = HashSet::new();
        for config in configs {
            if !ids.insert(config.game.id.as_str()) {
                fail!(where = &config.path, "Duplicate game id: {}", config.game.id);
            }
        }
        Ok(RomManifest { configs })
    }

    fn find_game(&self, game: &str) -> Result<&'a Config> {
        match self.configs.iter().find(|config| config.game.id == game) {
            Some(config) => Ok(config),
            None => fail!("Unknown game: {game}"),
        }
    }

    /// Assemble a validated region at base zero. The directory supplies the physical chip files.
    pub fn load_region(
        &self,
        game: &str,
        region: Region,
        rom_dir: impl AsRef<Path>,
    ) -> Result<Image> {
        let config = self.find_game(game)?;
        load_spec(region_spec(config, region).1, rom_dir.as_ref())
    }

    pub fn render(&self) -> String {
        let mut out = String::with_capacity(4096);
        out.push_str("// Generated by recomp/compile/roms.py. No ROM data.\n");
        out.push_str("pub static GAMES: &[crate::manifest::Game] = &[\n");
        for config in self.configs {
            writeln!(
                out,
                r#"    crate::manifest::Game {{
        id: {:?},
        pref_dir: {:?},
        video: crate::manifest::VideoConfig {{
            rotation: {},
            sprite_lag: {},
            visible_y: {},
            visible_height: {},
            extend: {},
            extended_alt_maps: {},
            full_resolution_alt_maps: {},
        }},
        input: crate::manifest::InputConfig {{ dial: {}, six_button: {} }},
        sound_bankswitch: {},
        sound_driver_layout: crate::manifest::AudioDriverLayout::{},"#,
                config.game.id,
                config.game.pref_dir,
                config.video.rotation,
                config.video.sprite_lag,
                config.video.visible_y,
                config.video.visible_height,
                config.video.extend,
                config.video.extended_alt_maps,
                config.video.full_resolution_alt_maps,
                config.input.dial,
                config.input.six_button,
                config.sound.bankswitch,
                audio_driver_layout_rust(config.sound.driver_layout)
            )
            .unwrap();
            out.push_str("        regions: [\n");
            for region in REGIONS {
                let spec = region_spec(config, region).1;
                writeln!(
                    out,
                    r#"            crate::manifest::Region {{
                size: {},
                mapped_size: {},
                fill: {},
                chips: &["#,
                    spec.size, spec.mirror_size, spec.fill
                )
                .unwrap();
                for lane in &spec.lanes {
                    render_rust_lane(&mut out, lane);
                }
                out.push_str("                ],\n            },\n");
            }
            out.push_str("        ],\n    },\n");
        }
        out.push_str("];\n");
        out
    }
}
