//! A single static library supplies the generated program's C ABI and optional host-tool bindings.

extern crate f3rt_audio;
extern crate f3rt_eeprom;

pub mod cpu;
pub mod frontend;
pub mod profile;

#[cfg(feature = "tools")]
pub mod replay;
#[cfg(feature = "tools")]
mod tool;
