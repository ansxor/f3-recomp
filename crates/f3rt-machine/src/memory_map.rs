//! `include/f3rt/memory_map.hpp` as constants.

// ============================================================================
// Main CPU (68EC020) 24-bit bus map (Taito F3 motherboard).
// *_END bounds are exclusive unless otherwise noted.
// ============================================================================

pub const ROM_BASE: u32 = 0x000000;
/// Program ROM window, 2 MiB (1048576 words).
pub const ROM_END: u32 = 0x200000;
pub const MAIN_ROM_MAX_SIZE: usize = 0x200000;
/// 68EC020 exception vector table (256 vectors * 4 bytes).
pub const CPU_VECTOR_TABLE_SIZE: usize = 0x400;

/// Main work RAM base.
pub const RAM_BASE: u32 = 0x400000;
/// 128 KiB RAM mirrored across 256 KiB.
pub const RAM_END: u32 = 0x440000;
/// Physical RAM size (128 KiB).
pub const RAM_SIZE: usize = 0x20000;
/// Physical RAM boundary before mirrors.
pub const RAM_PHYSICAL_END: u32 = 0x420000;
pub const RAM_MIRROR_MASK: u32 = 0x1ffff;

pub const PALETTE_BASE: u32 = 0x440000;
pub const PALETTE_END: u32 = 0x448000;
pub const PALETTE_RAM_SIZE: usize = 0x8000;

/// TC0640FIO base: inputs on read, registers on write.
pub const IO_BASE: u32 = 0x4a0000;
pub const IO_END: u32 = 0x4a0020;
/// Any write kicks the watchdog.
pub const WATCHDOG: u32 = 0x4a0000;
/// Lockout/counter byte; +1 is the word's low byte.
pub const COIN_BANK0: u32 = 0x4a0004;
pub const COIN_BANK1: u32 = 0x4a0014;
/// Serial EEPROM clock/data/select.
pub const EEPROM_PINS: u32 = 0x4a0013;
/// 16-bit timer interrupt control, big-endian.
pub const TIMER_CONTROL: u32 = 0x4c0000;

pub const GRAPHICS_BASE: u32 = 0x600000;
pub const GRAPHICS_END: u32 = 0x640000;
pub const GRAPHICS_RAM_SIZE: usize = 0x40000;

/// Sprite display list (64 KiB, 0x600000).
pub const OFFS_SPRITERAM: u32 = 0x00000;
pub const SPRITE_RAM_SIZE: usize = 0x10000;
/// 32 KiB per sprite bank (Bank 0: 0x0000, Bank 1: 0x8000).
pub const SPRITE_BANK_STRIDE: usize = 0x8000;
/// Playfield tilemaps (0x610000).
pub const OFFS_PLAYFIELDS: u32 = 0x10000;
/// 8 KiB per playfield layer (extended mode, 64 columns x 32 rows).
pub const PLAYFIELD_LAYER_SIZE: usize = 0x2000;
/// 4 KiB per playfield layer (standard mode, 32 columns x 32 rows).
pub const PLAYFIELD_STANDARD_LAYER_SIZE: usize = 0x1000;
/// Text tilemap (0x61c000).
pub const OFFS_TEXTRAM_MAP: u32 = 0x1c000;
/// Text glyph/font patterns (0x61e000).
pub const OFFS_TEXTRAM_GLYPHS: u32 = 0x1e000;
/// 8 KiB font pattern RAM.
pub const TEXTRAM_GLYPH_SIZE: usize = 0x2000;
/// 64x64 = 4096 text tiles.
pub const TEXTRAM_TILES: u32 = 0x1000;
/// Line RAM (0x620000).
pub const OFFS_LINERAM: u32 = 0x20000;
pub const LINERAM_SIZE: usize = 0x10000;
/// Pivot RAM (0x630000).
pub const OFFS_PIVOT: u32 = 0x30000;

/// Base of section line tables (0x624000).
pub const LINERAM_SECTIONS_OFFSET: u32 = 0x4000;
/// 4 KiB per section.
pub const LINERAM_SECTION_STRIDE: usize = 0x1000;
/// 512 bytes per subsection (256 scanline words).
pub const LINERAM_SUBSECTION_STRIDE: usize = 0x200;
/// 512 bytes per section latch table.
pub const LINERAM_LATCH_STRIDE: usize = 0x200;
/// Bank offset for alternate line table.
pub const LINERAM_BANK_OFFSET: usize = 0x800;

/// PF0-3 X/Y scroll, pivot/text regs.
pub const CONTROL_BASE: u32 = 0x660000;
/// control_1[5].
pub const CONTROL_TEXT_SCROLL_Y_WORD: usize = 8 + 5;
pub const CONTROL_END: u32 = 0x660020;
pub const CONTROL_EXTENDED_END: u32 = 0x660040;

/// Shared dual-port RAM with sound CPU.
pub const SHARED_BASE: u32 = 0xc00000;
pub const SHARED_END: u32 = 0xc00800;
pub const SHARED_RAM_SIZE: usize = 0x800;

/// 4 bytes; write releases sound CPU reset.
pub const SOUND_RESET_RELEASE: u32 = 0xc80000;
/// 4 bytes; write holds sound CPU in reset.
pub const SOUND_RESET_ASSERT: u32 = 0xc80100;
pub const SOUND_RESET_WINDOW_SIZE: u32 = 4;

// ============================================================================
// Sound CPU (68000) 24-bit bus map.
// ============================================================================

/// Sound work RAM (64 KiB, mirrored to 0x040000).
pub const SOUND_RAM_BASE: u32 = 0x000000;
pub const SOUND_RAM_END: u32 = 0x040000;
pub const SOUND_RAM_MASK: u32 = 0xffff;

/// Shared DPRAM (8-bit even byte lane: (addr - 0x140000) >> 1).
pub const SOUND_SHARED_BASE: u32 = 0x140000;
pub const SOUND_SHARED_END: u32 = 0x141000;

/// ES5505 (OTIS) sound chip.
pub const SOUND_ES5505_BASE: u32 = 0x200000;
pub const SOUND_ES5505_END: u32 = 0x200020;
/// OTIS register page select.
pub const OTIS_PAGE: u32 = 0x20001e;

/// ES5510 (ESP) DSP chip.
pub const SOUND_ES5510_BASE: u32 = 0x260000;
pub const SOUND_ES5510_END: u32 = 0x260200;

/// MC68681 DUART (8-bit odd byte lane).
pub const SOUND_DUART_BASE: u32 = 0x280000;
pub const SOUND_DUART_END: u32 = 0x280020;

/// ES5505 voice sample bank mapping table.
pub const SOUND_BANK_TABLE_BASE: u32 = 0x300000;
pub const SOUND_BANK_TABLE_END: u32 = 0x300040;

pub const MAIN_SOUND_BANKSWITCH_BASE: u32 = 0x300000;
pub const MAIN_SOUND_BANKSWITCH_END: u32 = 0x300080;

/// MB87078 electronic volume (8-bit even byte lane).
pub const SOUND_VOLUME_BASE: u32 = 0x340000;
pub const SOUND_VOLUME_END: u32 = 0x340004;

/// Sound Program ROM (512 KiB).
pub const SOUND_ROM_BASE: u32 = 0xc00000;
pub const SOUND_ROM_END: u32 = 0xc80000;
pub const SOUND_ROM_SIZE: usize = 0x80000;

/// Sound work RAM high mirror.
pub const SOUND_RAM_HIGH_BASE: u32 = 0xff0000;
pub const SOUND_RAM_HIGH_END: u32 = 0x1000000;

pub const SOUND_TRACE_BUS_BEGIN: u32 = SOUND_SHARED_BASE;
pub const SOUND_TRACE_BUS_END: u32 = SOUND_VOLUME_END;

// ============================================================================
// Shared DPRAM mailbox protocol offsets (within the 2 KiB shared RAM).
// ============================================================================

/// Ring buffer base (1024 bytes).
pub const MAILBOX_RING_BASE: u32 = 0x000;
pub const MAILBOX_RING_SIZE: usize = 1024;
pub const MAILBOX_RING_MASK: u32 = 0x3ff;

/// Doubled ring producer index (high byte).
pub const MAILBOX_PRODUCER_H: u32 = 0x480;
/// Doubled ring producer index (low byte).
pub const MAILBOX_PRODUCER_L: u32 = 0x481;

/// Doubled ring consumer index (high byte).
pub const MAILBOX_CONSUMER_H: u32 = 0x482;
/// Doubled ring consumer index (low byte).
pub const MAILBOX_CONSUMER_L: u32 = 0x483;

/// Left channel output gain / volume.
pub const MAILBOX_GAIN_CH0: u32 = 0x7fa;
/// Right channel output gain / volume.
pub const MAILBOX_GAIN_CH1: u32 = 0x7fb;

pub const MAIN_MAILBOX_PRODUCER_H: u32 = SHARED_BASE + MAILBOX_PRODUCER_H;
pub const MAIN_MAILBOX_PRODUCER_L: u32 = SHARED_BASE + MAILBOX_PRODUCER_L;
pub const MAIN_MAILBOX_CONSUMER_H: u32 = SHARED_BASE + MAILBOX_CONSUMER_H;
pub const MAIN_MAILBOX_CONSUMER_L: u32 = SHARED_BASE + MAILBOX_CONSUMER_L;
pub const MAIN_MAILBOX_GAIN_CH0: u32 = SHARED_BASE + MAILBOX_GAIN_CH0;
pub const MAIN_MAILBOX_GAIN_CH1: u32 = SHARED_BASE + MAILBOX_GAIN_CH1;
