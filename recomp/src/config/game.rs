use std::path::Path;

use super::Config;
use super::exclusion::{self, Exclusion};
use super::rom_manifest::{Region, RomManifest};
use crate::base::error::Result;
use crate::base::image::Image;

/// A loaded game: its config, main-CPU ROM image and validated main-CPU exclusions.
///
/// The data is shared by the discovery stages; `discover::discovery::discover` owns the pipeline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Game {
    pub config: Config,
    pub rom: Image,
    pub exclusions: Vec<Exclusion>,
}

impl Game {
    pub fn load(path: &str, rom_dir: impl AsRef<Path>) -> Result<Game> {
        let config = Config::load(path)?;
        let rom = {
            let configs = std::slice::from_ref(&config);
            RomManifest::of_configs(configs)?.load_region(&config.game.id, Region::Rom, rom_dir)?
        };
        let exclusions = exclusion::of_config(&rom, config.exclusions.main.clone())?;
        Ok(Game {
            config,
            rom,
            exclusions,
        })
    }
}
