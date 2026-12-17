//! Synthetic board shared by input and host-tool tests.

use f3rt_machine::{InputConfig, Machine, MachineConfig};

pub const TEST_RESET_PC: u32 = 0x100;

pub fn config() -> MachineConfig {
    let mut roms = MachineConfig {
        name: "fixture".to_owned(),
        input: InputConfig::default(),
        ..MachineConfig::default()
    };
    roms.main = vec![0; 0x200000];
    roms.sprites = vec![0; 128];
    roms.sprites_hi = vec![0; 64];
    roms.tiles = vec![0; 128];
    roms.tiles_hi = vec![0; 64];
    roms.sound = vec![0; 0x80000];
    roms.samples = vec![0; 0x100000];
    const SOUND_RESET: [u8; 4] = [0x00, 0xc1, 0x08, 0x9e];
    const ESP_POINTERS: [u8; 12] = [
        0x00, 0xc1, 0xc8, 0x36, 0x00, 0xc1, 0xc4, 0xe2, 0x00, 0xc1, 0xc4, 0xe2,
    ];
    roms.sound[4..8].copy_from_slice(&SOUND_RESET);
    roms.sound[0x1c3a2..0x1c3ae].copy_from_slice(&ESP_POINTERS);
    roms.main[1] = 0x41;
    roms.main[2] = 0xff;
    roms.main[3] = 0xf0; // SSP 41fff0
    roms.main[6] = 1; // PC 100
    roms.main[TEST_RESET_PC as usize] = 0x70;
    roms.main[TEST_RESET_PC as usize + 1] = 0x2a; // moveq #42,d0
    roms.main[TEST_RESET_PC as usize + 2] = 0x60;
    roms.main[TEST_RESET_PC as usize + 3] = 0xfe; // bra self
    roms.sound[0x20002] = 0x10;
    roms.sound[0x21002] = 0x04;
    roms.samples[0x2468a] = 0x45;
    roms.samples[0x2468b] = 0x67; // OTIS word 0x12345
    roms
}

pub fn machine() -> Machine {
    Machine::new(config()).expect("fixture machine")
}
