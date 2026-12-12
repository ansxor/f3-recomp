//! Assembles ROM regions from the physical chip files a config names, and renders the C++ ROM
//! manifest headers. Chip identities are verified against the config's size, CRC32 and SHA-1.

use std::collections::{HashMap, HashSet};
use std::fmt::Write;
use std::fs;
use std::path::Path;

use sha1::{Digest, Sha1};

use super::{AudioDriverLayout, Chip, Config, Input, Lane, Video};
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Headers {
    pub manifest: String,
    pub game_config: Option<String>,
}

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

/// Match the ASCII JSON string literals used by the Python generator.
fn quoted(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\u{c}' => out.push_str("\\f"),
            '\r' => out.push_str("\\r"),
            c if (' '..'\u{7f}').contains(&c) => out.push(c),
            c => {
                let mut units = [0u16; 2];
                for unit in c.encode_utf16(&mut units) {
                    write!(out, "\\u{unit:04x}").unwrap();
                }
            }
        }
    }
    out.push('"');
    out
}

fn video_settings(video: &Video) -> String {
    format!(
        "{{ {}, {}, {}, {}, {}, {}, {} }}",
        video.rotation,
        video.sprite_lag,
        video.visible_y,
        video.visible_height,
        video.extend,
        video.extended_alt_maps,
        video.full_resolution_alt_maps
    )
}

fn input_settings(input: &Input) -> String {
    format!("{{ {}, {} }}", input.dial, input.six_button)
}

fn render_game(config: &Config) -> String {
    format!(
        r#"// Generated by recomp/compile/roms.py from games/{id}/config.toml. No ROM data.
#pragma once
#include <string_view>
#include "f3rt/rom.hpp"

namespace f3rt::game_config {{
inline constexpr std::string_view id = {id_text};
inline constexpr std::string_view pref_dir = {pref_dir};
inline constexpr InputConfig input{input};
inline constexpr VideoConfig video{video};
inline constexpr unsigned visible_end = video.visible_y + video.visible_height;
static_assert(video.visible_y + video.visible_height <= 256 && video.visible_height > 0,
              "visible window must fit the 256-line frame");
static_assert(!video.full_resolution_alt_maps || video.extended_alt_maps,
              "full_resolution_alt_maps requires extended_alt_maps");
// Startup consistency check: a loaded set must carry the geometry this build was compiled for.
constexpr bool matches(const VideoConfig &v) {{
    return v.rotation == video.rotation && v.sprite_lag == video.sprite_lag &&
           v.visible_y == video.visible_y && v.visible_height == video.visible_height &&
           v.extend == video.extend && v.extended_alt_maps == video.extended_alt_maps &&
           v.full_resolution_alt_maps == video.full_resolution_alt_maps;
}}
}} // namespace f3rt::game_config
"#,
        id = config.game.id,
        id_text = quoted(&config.game.id),
        pref_dir = quoted(&config.game.pref_dir),
        input = input_settings(&config.input),
        video = video_settings(&config.video),
    )
}

fn render_lane(out: &mut String, lane: &Lane) {
    let (short_size, short_crc, short_sha1) = match &lane.short_dump {
        None => (0, "0".to_string(), ""),
        Some(chip) => (chip.size, format!("{:08x}", chip.crc), chip.sha1.as_str()),
    };
    writeln!(
        out,
        "    {{ {}, {}, 0x{:08x}u, {}, {short_size}, 0x{short_crc}u, {}, {}, {}, {}, {}, {}, {} }},",
        quoted(&lane.file),
        lane.chip.size,
        lane.chip.crc,
        quoted(&lane.chip.sha1),
        quoted(short_sha1),
        lane.offset,
        lane.stride,
        lane.group,
        lane.source_offset,
        lane.length,
        lane.word_swap
    )
    .unwrap();
}

fn audio_driver_layout(layout: AudioDriverLayout) -> &'static str {
    match layout {
        AudioDriverLayout::Standard => "F3RT_AUDIO_DRIVER_STANDARD",
        AudioDriverLayout::Early => "F3RT_AUDIO_DRIVER_EARLY",
        AudioDriverLayout::EarlyArabian => "F3RT_AUDIO_DRIVER_EARLY_ARABIAN",
    }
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

    fn render_manifest(&self) -> String {
        let mut out = String::with_capacity(4096);
        out.push_str(
            r#"// Generated by recomp/compile/roms.py. No ROM data.
#pragma once
#include "f3rt/rom.hpp"
#include <array>
#include <span>
#include <string_view>
namespace f3rt::rom_manifest {
struct Chip { const char *file; size_t size; uint32_t crc; const char *sha1; size_t short_size; uint32_t short_crc; const char *short_sha1; size_t offset, stride, group, source_offset, length; bool word_swap; };
struct Region { size_t size, mapped_size; uint8_t fill; std::span<const Chip> chips; };
struct Game { std::string_view id; std::string_view pref_dir; VideoConfig video; InputConfig input; bool sound_bankswitch; f3rt_audio_driver_layout sound_driver_layout; std::array<Region, 8> regions; };
"#,
        );
        let mut games = Vec::with_capacity(self.configs.len());
        for (index, config) in self.configs.iter().enumerate() {
            let tables: Vec<String> = REGIONS
                .iter()
                .map(|region| {
                    let (name, spec) = region_spec(config, *region);
                    let table = format!("chips_{index}_{name}");
                    writeln!(
                        out,
                        "inline constexpr std::array<Chip, {}> {table} = {{{{",
                        spec.lanes.len()
                    )
                    .unwrap();
                    for lane in &spec.lanes {
                        render_lane(&mut out, lane);
                    }
                    out.push_str("}};\n");
                    format!(
                        "{{ {}, {}, {}, {table} }}",
                        spec.size, spec.mirror_size, spec.fill
                    )
                })
                .collect();
            games.push(format!(
                "    {{ {}, {}, {}, {}, {}, {}, {{{{ {} }}}} }},\n",
                quoted(&config.game.id),
                quoted(&config.game.pref_dir),
                video_settings(&config.video),
                input_settings(&config.input),
                config.sound.bankswitch,
                audio_driver_layout(config.sound.driver_layout),
                tables.join(", ")
            ));
        }
        writeln!(
            out,
            "inline constexpr std::array<Game, {}> games = {{{{",
            games.len()
        )
        .unwrap();
        games.iter().for_each(|game| out.push_str(game));
        out.push_str("}};\n} // namespace f3rt::rom_manifest\n");
        out
    }

    pub fn render(&self, game: Option<&str>) -> Result<Headers> {
        let game_config = game
            .map(|game| self.find_game(game).map(render_game))
            .transpose()?;
        Ok(Headers {
            manifest: self.render_manifest(),
            game_config,
        })
    }
}
