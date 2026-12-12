use super::ram_code::Routine;
use crate::base::error::Result;
use crate::base::image::Image;
use crate::base::pc::Pc;
use crate::config::exclusion::{self, Exclusion};
use crate::config::game::Game;

/// The executable address space: the verified ROM, main CPU exclusions and
/// decoded RAM routines.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodeSpace {
    rom: Image,
    exclusions: Vec<Exclusion>,
    ram: Vec<Routine>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Region<'a> {
    Rom,
    Ram(&'a Routine),
    Excluded(&'a Exclusion),
    Outside,
}

impl CodeSpace {
    /// Assemble the space from the verified ROM, main CPU exclusions, and
    /// decoded RAM routines.
    pub fn make(rom: Image, exclusions: Vec<Exclusion>, ram: Vec<Routine>) -> Result<CodeSpace> {
        let exclusions = exclusion::of_config(&rom, exclusions)?;
        Ok(CodeSpace {
            rom,
            exclusions,
            ram,
        })
    }

    pub fn of_game(game: &Game, ram: Vec<Routine>) -> CodeSpace {
        CodeSpace {
            rom: game.rom.clone(),
            exclusions: game.exclusions.clone(),
            ram,
        }
    }

    pub fn rom(&self) -> &Image {
        &self.rom
    }

    pub fn ram(&self) -> &[Routine] {
        &self.ram
    }

    /// Classify a physical PC. ROM exclusions take precedence over ROM bytes.
    pub fn region(&self, pc: Pc) -> Region<'_> {
        if self.rom.contains(pc) {
            match exclusion::find(&self.exclusions, pc) {
                Some(exclusion) => Region::Excluded(exclusion),
                None => Region::Rom,
            }
        } else {
            match self.ram.iter().find(|routine| routine.payload.contains(pc)) {
                Some(routine) => Region::Ram(routine),
                None => Region::Outside,
            }
        }
    }

    /// Return the image for an executable physical PC.
    pub fn image_at(&self, pc: Pc) -> Option<&Image> {
        match self.region(pc) {
            Region::Rom => Some(&self.rom),
            Region::Ram(routine) => Some(&routine.payload),
            Region::Excluded(_) | Region::Outside => None,
        }
    }
}
