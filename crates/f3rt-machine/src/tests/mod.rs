//! Ported behavioral tests from `runtime/tests/cpu.cpp`, `input.cpp` and `state.cpp`.

use std::cell::RefCell;

use crate::cpu_abi::F3Cpu;
use crate::machine::{InputConfig, Machine, MachineConfig};

mod cpu;
mod input;
mod state;

pub const TEST_RESET_PC: u32 = 0x100;
pub const ROM_PROBE_OFFSET: usize = 0x104;

/// `f3test::fixture()`: the synthetic board the C++ tests use.
pub fn fixture() -> MachineConfig {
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

#[test]
fn constructor_validates_rom_contracts() {
    let mut roms = fixture();
    roms.main.truncate(0x3ff);
    assert!(Machine::new(roms).err().unwrap().contains("hold vectors"));

    let mut roms = fixture();
    roms.main.truncate(0x401);
    assert!(Machine::new(roms).err().unwrap().contains("hold vectors"));

    let mut roms = fixture();
    roms.main.resize(0x200004, 0);
    assert!(Machine::new(roms).err().unwrap().contains("fit the 2 MiB"));

    let mut roms = fixture();
    roms.video.visible_height = 233;
    assert_eq!(
        Machine::new(roms).err().unwrap(),
        "Invalid video ROM regions"
    );

    let mut roms = fixture();
    roms.tiles_hi.pop();
    assert_eq!(
        Machine::new(roms).err().unwrap(),
        "Invalid video ROM regions"
    );

    let mut roms = fixture();
    roms.sound[5] ^= 1;
    assert!(Machine::new(roms).err().unwrap().contains("driver_layout"));

    let mut roms = fixture();
    roms.samples.truncate(2);
    assert_eq!(
        Machine::new(roms).err().unwrap(),
        "Audio is not supported for this game"
    );

    let mut roms = fixture();
    roms.factory_eeprom = vec![0; 127];
    assert_eq!(
        Machine::new(roms).err().unwrap(),
        "Factory EEPROM ROM must be exactly 128 bytes"
    );
}

#[test]
fn constructor_keeps_region_crcs_and_seeds_eeprom_once() {
    let mut roms = fixture();
    roms.factory_eeprom = vec![0; 128];
    roms.factory_eeprom[..2].copy_from_slice(&[0x12, 0x34]);
    let expected = [
        &roms.main,
        &roms.sprites,
        &roms.sprites_hi,
        &roms.tiles,
        &roms.tiles_hi,
        &roms.sound,
        &roms.samples,
    ]
    .map(|region| crate::crc32(region));
    let mut machine = Machine::new(roms).unwrap();
    assert_eq!(machine.rom_region_crcs(), expected);
    assert!(machine.roms.samples.is_empty() && machine.roms.sprites.is_empty());
    assert_eq!(machine.eeprom.words[0], 0x1234);
    machine.eeprom.words[0] = 0xabcd;
    machine.reset();
    assert_eq!(machine.eeprom.words[0], 0xabcd);
}

pub fn make_machine() -> Machine {
    Machine::new(fixture()).expect("fixture machine")
}

thread_local! {
    static SHARED_MACHINE: RefCell<Option<Machine>> = const { RefCell::new(None) };
}

/// The process-wide fixture of the C++ properties, now one machine per thread.
pub fn with_shared_machine<R>(body: impl FnOnce(&mut Machine) -> R) -> R {
    SHARED_MACHINE.with(|cell| {
        let mut slot = cell.borrow_mut();
        if slot.is_none() {
            let mut machine = make_machine();
            for (index, byte) in machine.ram.iter_mut().enumerate() {
                *byte = (index as u8).wrapping_mul(37).wrapping_add(11);
            }
            *slot = Some(machine);
        }
        body(slot.as_mut().expect("fixture machine"))
    })
}

pub unsafe extern "C" fn native(cpu: *mut F3Cpu) {
    unsafe {
        (*cpu).d[0] = 99;
        (*cpu).pc += 2;
        (*cpu).steps += 1;
    }
}

pub unsafe extern "C" fn native_other(cpu: *mut F3Cpu) {
    unsafe {
        (*cpu).d[0] = 17;
        (*cpu).pc += 2;
        (*cpu).steps += 1;
    }
}
