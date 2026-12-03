//! Taito F3 machine: the main 68EC020 CPU ABI, the 24-bit bus map, the device scheduler, and the
//! machine save state. Pure Rust, no GUI/SDL/platform dependencies.

pub mod cpu_abi;
pub mod crc32;
pub mod ffi;
pub mod machine;
pub mod memory_map;
pub mod state_io;

#[cfg(test)]
mod tests;

pub use cpu_abi::{F3Block, F3Cpu, F3ExcludedRange, F3RamCodeRange};
pub use crc32::crc32;
pub use machine::{
    AlignedRam, ExcludedRange, InputConfig, Machine, MachineConfig, MachineState, RamCode,
    RomImage, RomSet,
};
pub use state_io::{
    CANONICAL_F3CPU_BYTES, CANONICAL_MACHINE_CLOCKS_BYTES, CanonicalF3Cpu, CanonicalMachineClocks,
    validate_canonical_cpu,
};
