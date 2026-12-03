//! `include/f3rt/machine.hpp` and `runtime/machine.cpp`: the Taito F3 machine.
//!
//! Device time is counted in 16 MHz main-clock ticks. It advances only at device events (vblank,
//! IRQ3), never per CPU instruction: the main CPU is modelled as infinitely fast and runs until it
//! waits for an interrupt.

use std::path::Path;
use std::sync::Arc;

use f3rt_audio::abi::F3RT_AUDIO_STATE_SIZE;
use f3rt_audio::audio::{Audio, AudioPerformanceStats, decode_sample_words};
use f3rt_audio::hle::driver_layout::DriverLayout;
use f3rt_audio::hle::events::SAMPLE_RATE;
use f3rt_audio::memory_map::SHARED_RAM_SIZE as AUDIO_SHARED_RAM_SIZE;
use f3rt_audio::snapshot::AudioSnapshot;
use f3rt_eeprom::{CanonicalEeprom, Eeprom, FILE_BYTES, LoadError, STATE_BYTES};
use f3rt_sprites::groups::{
    CpuRegs, SpriteGroupReset, SpriteGroupTable, SpriteGroupTracker, SpriteGroupWrite,
};
use f3rt_sprites::presentation::MachineRam;
use f3rt_video::GraphicsAssets;
use f3rt_video::config::{NATIVE_WIDTH, VideoConfig};
use f3rt_video::decode::SpritePresentation;
use f3rt_video::game::enhancements::SpriteGroupsView;
use f3rt_video::game::video::FrameSpritePresentation;
use f3rt_video::game::{GameVideo, SpriteEnhancements, VideoRam, VideoStage};

use crate::cpu_abi::{F3Block, F3BlockFn, F3Cpu, f3_cc_flush, f3_set_sr};
use crate::crc32::crc32;
use crate::ffi::{OwnedCpu, OwnedMachineState, ProbeHook, ScanoutHook, SnapshotSlot};
use crate::memory_map::*;
use crate::state_io::{
    CANONICAL_F3CPU_BYTES, CANONICAL_MACHINE_CLOCKS_BYTES, CanonicalF3Cpu, CanonicalMachineClocks,
    StateReader, StateWriter, validate_canonical_cpu,
};

/// `Machine::MAIN_CLOCK`.
pub const MAIN_CLOCK: u32 = 16_000_000;
pub const PIXEL_CLOCK: u32 = 6_671_500;
pub const FRAME_PIXELS: u32 = 432 * 262;
/// MAME's level 3 delay after vblank.
pub const IRQ3_DELAY: u64 = 10_000;
/// Instructions the CPU may run between device events before the scheduler forces the next one.
pub const SLICE_STEPS: u64 = 200_000;

/// Number of 4 KiB ROM pages in the native lookup table.
const PAGE_COUNT: usize = (ROM_END as usize) / 0x1000;
const PAGE_SIZE: u32 = 0x1000;

const _: () = assert!(SHARED_RAM_SIZE == AUDIO_SHARED_RAM_SIZE);
const _: () = assert!(AUDIO_SHARED_RAM_SIZE == 0x800);
const _: () = assert!(STATE_BYTES == 149);
const _: () = assert!(FILE_BYTES == 128);

/// `alignas(8) std::array<uint8_t, 0x20000> Machine::ram`.
#[repr(C, align(8))]
#[derive(Clone)]
pub struct AlignedRam(pub [u8; RAM_SIZE]);

impl Default for AlignedRam {
    fn default() -> AlignedRam {
        AlignedRam([0; RAM_SIZE])
    }
}

impl std::ops::Deref for AlignedRam {
    type Target = [u8; RAM_SIZE];

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl std::ops::DerefMut for AlignedRam {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

/// `f3rt::InputConfig`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InputConfig {
    pub dial: bool,
    pub six_button: bool,
}

/// `f3rt::RomSet`: board configuration plus the ROM images.
#[derive(Clone, Default)]
pub struct MachineConfig {
    pub name: String,
    pub video: VideoConfig,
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

/// C++ names for the same record.
pub type RomSet = MachineConfig;
pub type RomImage = MachineConfig;

/// `Machine::NativePage`: derived from the validated immutable registration, never serialized.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NativePage {
    /// Index of the page's first entry in [`MachineState::blocks`].
    pub first: u32,
    pub count: u16,
    pub dense: bool,
    pub address: u32,
}

/// One instruction-start exclusion with its metadata owned by the machine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExcludedRange {
    pub start: u32,
    pub end: u32,
    pub reason: String,
    pub evidence: String,
}

/// One translated RAM-code range with its expected bytes owned by the machine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RamCode {
    pub destination: u32,
    pub bytes: Vec<u8>,
}

/// `F3RT_TRACE_STACKED_SR`: a bit per work-RAM byte offset that currently holds a stacked SR low
/// byte.
#[cfg(feature = "trace_stacked_sr")]
pub struct StackedSrBits {
    words: Box<[u64]>,
}

#[cfg(feature = "trace_stacked_sr")]
impl StackedSrBits {
    fn new() -> StackedSrBits {
        StackedSrBits {
            words: vec![0u64; (RAM_MIRROR_MASK as usize + 1).div_ceil(64)].into_boxed_slice(),
        }
    }

    pub fn contains(&self, offset: usize) -> bool {
        self.words[offset >> 6] & (1u64 << (offset & 63)) != 0
    }

    fn set(&mut self, offset: usize) {
        self.words[offset >> 6] |= 1u64 << (offset & 63);
    }

    fn reset(&mut self, offset: usize) {
        self.words[offset >> 6] &= !(1u64 << (offset & 63));
    }

    fn clear(&mut self) {
        self.words.fill(0);
    }
}

/// `f3rt::Machine`'s state. `Machine` boxes this so `cpu.runtime` and the direct memory windows can
/// point at it for the machine's lifetime.
/// Outcome of preparing one dispatch step: either finished or ready to invoke a generated C block
/// after releasing the short `&mut MachineState` borrow.
pub(crate) enum DispatchStep {
    Done(i32),
    Execute(F3BlockFn),
}

pub struct MachineState {
    pub cpu: OwnedCpu,
    pub ram: Box<AlignedRam>,
    pub palette: Box<[u8; PALETTE_RAM_SIZE]>,
    pub graphics: Box<[u8; GRAPHICS_RAM_SIZE]>,
    pub control: [u8; CONTROL_REGISTERS],
    pub shared: [u8; SHARED_RAM_SIZE],
    /// Native scanout; observing it materializes a retained GPU-presented frame.
    pixels: Vec<u32>,

    pub roms: MachineConfig,
    pub graphics_assets: GraphicsAssets,
    /// Tool-only scanout at VBSTART, when no `GameVideo` is installed.
    pub inspect_scanout: Option<ScanoutHook>,
    /// Render-only sprite group and behaviour tracking; null = feature off. Never serialized.
    pub sprites: Option<SpriteGroupTracker>,
    sprites_generation: u64,
    /// Host-only per-slot writer attribution (one PC per 16-byte sprite RAM entry); never serialized.
    pub sprite_writers: Option<Box<[u32; 0x1000]>>,
    pub game_video: Option<GameVideo>,
    video_generation: u64,
    /// External capture slot installed by the C++ `GameVideo::set_snapshot_target`, or null.
    pub snapshot_target: Option<SnapshotSlot>,
    /// Pipeline-stage probe installed by the C++ `GameVideo::set_probe`, or null.
    pub video_probe: Option<ProbeHook>,
    pub sound_bankswitch: bool,
    pub inputs: [u32; 6],
    /// EEPROMIN: service/test, four coins, active low.
    pub system_inputs: u8,
    pub coin_count: [u64; 4],
    pub coin_locked: [bool; 4],
    pub coin_word: [u16; 2],
    pub timer_control: u16,
    pub frame: u64,
    pub pending_irqs: u8,
    pub(crate) blocks: Vec<F3Block>,
    native_pages: [NativePage; PAGE_COUNT],
    pub(crate) excluded_code: Vec<ExcludedRange>,
    ram_code: Vec<RamCode>,
    pub native_blocks: u64,
    #[cfg(feature = "trace_stacked_sr")]
    pub stacked_sr_low_bytes: StackedSrBits,

    pub audio: Audio,
    pub eeprom: Eeprom,
    last_error: Option<String>,
    time: u64,
    rom_crcs: [u32; 7],
    next_vblank: u64,
    irq3_at: u64,
    watchdog_at: u64,
    slice_end: u64,
    idle: bool,
    state_scratch: Vec<u8>,
}

const CONTROL_REGISTERS: usize = (CONTROL_END - CONTROL_BASE) as usize;

const _: () = assert!(CONTROL_REGISTERS == 0x20);

/// The direct byte window `direct_bytes` resolves an access to.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Region {
    Main,
    Graphics,
    Ram,
    Palette,
    Shared,
}

/// Stable-address handle over [`MachineState`]; field access goes through `Deref`.
pub struct Machine {
    state: OwnedMachineState,
}

impl std::ops::Deref for Machine {
    type Target = MachineState;

    fn deref(&self) -> &MachineState {
        self.state.as_ref()
    }
}

impl std::ops::DerefMut for Machine {
    fn deref_mut(&mut self) -> &mut MachineState {
        self.state.as_mut()
    }
}

impl Machine {
    pub fn dispatch(&mut self) -> i32 {
        self.state.dispatch()
    }

    pub fn run_frame(&mut self) -> Result<bool, String> {
        self.state.run_frame()
    }

    /// `Machine::Machine(RomSet)`: validates the configuration and cold-resets the board.
    pub fn new(mut roms: MachineConfig) -> Result<Machine, String> {
        let main_len = roms.main.len();
        if !(CPU_VECTOR_TABLE_SIZE..=MAIN_ROM_MAX_SIZE).contains(&main_len)
            || !main_len.is_multiple_of(4)
        {
            return Err("Main ROM must hold vectors and fit the 2 MiB F3 window".to_owned());
        }
        let rom_crcs = [
            &roms.main,
            &roms.sprites,
            &roms.sprites_hi,
            &roms.tiles,
            &roms.tiles_hi,
            &roms.sound,
            &roms.samples,
        ]
        .map(|bytes| crc32(bytes));
        let video = roms.video;
        let sound_bankswitch = roms.sound_bankswitch;
        if video.sprite_lag > 2
            || video.visible_height == 0
            || video.visible_y >= 256
            || video.visible_height > 256 - video.visible_y
        {
            return Err("Invalid video ROM regions".to_owned());
        }
        let mut graphics_assets = GraphicsAssets::default();
        if !graphics_assets.load_roms(&roms.sprites, &roms.sprites_hi, &roms.tiles, &roms.tiles_hi)
        {
            return Err("Invalid video ROM regions".to_owned());
        }
        roms.sprites = Vec::new();
        roms.sprites_hi = Vec::new();
        roms.tiles = Vec::new();
        roms.tiles_hi = Vec::new();

        let layout =
            DriverLayout::select(roms.sound_driver_layout, &roms.sound).ok_or_else(|| {
                format!(
                    "Sound ROM does not match [sound].driver_layout for {}",
                    roms.name
                )
            })?;
        let sample_words = decode_sample_words(&roms.samples);
        let audio = Audio::try_new(Arc::from(roms.sound.as_slice()), sample_words, layout)
            .map_err(|_| "Audio is not supported for this game".to_owned())?;
        roms.samples = Vec::new();

        let mut eeprom = Eeprom::default();
        if !roms.factory_eeprom.is_empty() {
            if roms.factory_eeprom.len() != FILE_BYTES {
                return Err("Factory EEPROM ROM must be exactly 128 bytes".to_owned());
            }
            let mut image = [0u8; FILE_BYTES];
            image.copy_from_slice(&roms.factory_eeprom);
            // Seed once: resets preserve guest settings, and explicit EEPROM loads override these.
            eeprom.seed_be_bytes(&image);
        }

        let mut inputs = [0xffff_ffffu32; 6];
        // Analog ports start at counter zero; resets preserve the serialized counters.
        if roms.input.dial {
            inputs[2] = 0xffff_0000;
            inputs[3] = 0xffff_0000;
        }

        let state = OwnedMachineState::new(MachineState {
            cpu: OwnedCpu::new(),
            ram: crate::ffi::boxed_zeroed_ram(),
            palette: vec![0u8; PALETTE_RAM_SIZE]
                .into_boxed_slice()
                .try_into()
                .expect("palette RAM is PALETTE_RAM_SIZE bytes"),
            graphics: vec![0u8; GRAPHICS_RAM_SIZE]
                .into_boxed_slice()
                .try_into()
                .expect("graphics RAM is GRAPHICS_RAM_SIZE bytes"),
            control: [0; CONTROL_REGISTERS],
            shared: [0; SHARED_RAM_SIZE],
            pixels: vec![0; NATIVE_WIDTH as usize * roms.video.visible_height as usize],
            roms,
            graphics_assets,
            inspect_scanout: None,
            sprites: None,
            sprites_generation: 0,
            sprite_writers: None,
            game_video: None,
            video_generation: 0,
            snapshot_target: None,
            video_probe: None,
            sound_bankswitch,
            inputs,
            system_inputs: 0xff,
            coin_count: [0; 4],
            coin_locked: [false; 4],
            coin_word: [0; 2],
            timer_control: 0,
            frame: 0,
            pending_irqs: 0,
            blocks: Vec::new(),
            native_pages: [NativePage::default(); PAGE_COUNT],
            excluded_code: Vec::new(),
            ram_code: Vec::new(),
            native_blocks: 0,
            #[cfg(feature = "trace_stacked_sr")]
            stacked_sr_low_bytes: StackedSrBits::new(),
            audio,
            eeprom,
            last_error: None,
            time: 0,
            rom_crcs,
            next_vblank: 0,
            irq3_at: u64::MAX,
            watchdog_at: 0,
            slice_end: 0,
            idle: false,
            state_scratch: Vec::new(),
        });
        let mut machine = Machine { state };
        machine.reset();
        Ok(machine)
    }
}

impl MachineState {
    pub fn rom_region_crcs(&self) -> [u32; 7] {
        self.rom_crcs
    }

    /// The first failure recorded by a C-ABI entry point (`f3_fallback`, `f3_validate_main_rom`).
    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    pub fn take_last_error(&mut self) -> Option<String> {
        self.last_error.take()
    }

    fn clear_last_error(&mut self) {
        self.last_error = None;
    }

    /// Observing native scanout materializes a retained GPU-presented frame.
    pub fn native_pixels(&mut self) -> &[u32] {
        let capture = self.snapshot_target.as_ref().and_then(SnapshotSlot::get);
        if let Some(video) = self.game_video.as_mut() {
            video.materialize_native_from(&self.graphics_assets, capture);
            let source = video.native_pixels();
            let count = self.pixels.len().min(source.len());
            self.pixels[..count].copy_from_slice(&source[..count]);
        }
        &self.pixels
    }

    /// Install (or replace) the game video and return its registration token.
    pub fn install_game_video(
        &mut self,
        video: VideoConfig,
        enhancements: Option<Box<dyn SpriteEnhancements>>,
    ) -> u64 {
        let mut game = GameVideo::new(&video, enhancements);
        game.reset(&self.graphics_assets);
        self.game_video = Some(game);
        self.snapshot_target = None;
        self.video_probe = None;
        self.video_generation = self.video_generation.wrapping_add(1).max(1);
        self.video_generation
    }

    /// Clear the installed game video if `token` matches the active registration (or `0` to force).
    pub fn clear_game_video(&mut self, token: u64) {
        if token != 0 && self.video_generation != token {
            return;
        }
        self.game_video = None;
        self.snapshot_target = None;
        self.video_probe = None;
    }

    /// Reset the installed game video in place (`GameVideo::reset`).
    pub fn reset_game_video(&mut self) {
        if let Some(video) = self.game_video.as_mut() {
            video.reset(&self.graphics_assets);
        }
    }

    /// Render one frame now (`GameVideo::render_frame`).
    pub fn render_frame_now(&mut self) {
        self.render_game_frame();
    }

    /// Pointer to the installed game video for the host façade, or null.
    pub fn game_video_handle(&mut self) -> usize {
        self.game_video
            .as_mut()
            .map_or(0, |video| (&raw mut *video) as usize)
    }

    pub fn enable_sprite_writers(&mut self) {
        if self.sprite_writers.is_none() {
            self.sprite_writers = Some(Box::new([0; 0x1000]));
        }
    }

    pub fn installed_sprite_writers(&self) -> &[u32] {
        self.sprite_writers
            .as_deref()
            .map_or(&[], |writers| &writers[..])
    }

    pub fn install_sprite_tracker(
        &mut self,
        writes: &[SpriteGroupWrite],
        resets: &[SpriteGroupReset],
        full_detail: bool,
    ) -> u64 {
        let mut tracker = SpriteGroupTracker::new(SpriteGroupTable { writes, resets });
        if full_detail {
            tracker.enable_commandw_full_detail();
        }
        self.sprites = Some(tracker);
        self.sprites_generation = self.sprites_generation.wrapping_add(1).max(1);
        self.sprites_generation
    }

    /// Detach the installed sprite tracker if `token` matches the active registration (or `0`).
    pub fn clear_sprite_tracker(&mut self, token: u64) {
        if token != 0 && self.sprites_generation != token {
            return;
        }
        self.sprites = None;
    }

    pub fn enable_sprite_commandw_full_detail(&mut self) {
        if let Some(tracker) = self.sprites.as_mut() {
            tracker.enable_commandw_full_detail();
        }
    }

    pub fn sprite_groups_active(&self) -> bool {
        self.sprites
            .as_ref()
            .is_some_and(SpriteGroupTracker::groups_active)
    }

    pub fn sprite_summary(&self) -> String {
        self.sprites
            .as_ref()
            .map_or_else(String::new, |sprites| sprites.report().format_summary())
    }

    pub fn sprite_report(&self) -> String {
        self.sprites
            .as_ref()
            .map_or_else(String::new, |sprites| sprites.report().format_report())
    }

    pub fn raster_time(&self, pixels: u64) -> u64 {
        pixels
            .wrapping_mul(u64::from(MAIN_CLOCK))
            .wrapping_add(u64::from(PIXEL_CLOCK) - 1)
            / u64::from(PIXEL_CLOCK)
    }

    pub fn bind_cpu_windows(&mut self) {
        crate::cpu_abi::bind_cpu_windows(self);
    }

    pub fn reset_devices(&mut self) {
        self.cpu.dispatch_deadline = 0;
        self.audio_set_reset(true);
        self.eeprom.pins(0);
        self.pending_irqs = 0;
        self.irq3_at = u64::MAX;
        self.watchdog_at = self.time.wrapping_add(3 * u64::from(MAIN_CLOCK));
    }

    pub fn reset(&mut self) {
        if let Some(sprites) = self.sprites.as_mut() {
            sprites.reset();
        }
        self.native_pixels();
        *self.cpu = F3Cpu::default();
        self.bind_cpu_windows();
        self.eeprom.reset();
        self.frame = 0;
        self.time = 0;
        self.idle = false;
        // Reference beam time zero is VBSTART, not scanline zero.
        self.next_vblank = self.raster_time(u64::from(FRAME_PIXELS));
        self.reset_devices();
        self.audio_set_reset(true);
        if let Some(video) = self.game_video.as_mut() {
            video.reset(&self.graphics_assets);
        }
        self.clear_last_error();
        self.reset_main_cpu();
    }

    pub fn reset_main_cpu(&mut self) {
        // 68EC020 RESET, mirroring Musashi m68k_pulse_reset: supervisor mode with mask 7, T bits
        // clear, VBR 0, SSP and PC from vectors 0 and 4. CCR, data, address registers, CACR,
        // CAAR, SFC and DFC are preserved.
        f3_cc_flush(&mut self.cpu);
        self.cpu.stopped = 0;
        self.cpu.halted = 0;
        let sr = 0x2700 | (self.cpu.sr & 0x1f);
        f3_set_sr(&mut self.cpu, sr);
        self.cpu.vbr = 0;
        self.cpu.a[7] = self.read32(0);
        self.cpu.ssp = self.cpu.a[7];
        self.cpu.pc = self.read32(4);
        self.slice_end = self.cpu.steps.wrapping_add(SLICE_STEPS);
    }

    pub fn input_word(&self, index: usize) -> u32 {
        if index >= self.inputs.len() {
            return 0xffff_ffff;
        }
        let mut value = self.inputs[index];
        if index == 0 {
            let io = u32::from(self.system_inputs & 0xfe) | u32::from(self.eeprom.output());
            value = (value & 0xffff) | (io << 16) | (io << 24);
        } else if index == 1 || index == 5 {
            value = (value & 0xffff) | (u32::from(self.coin_word[usize::from(index == 5)]) << 16);
        }
        value
    }

    pub fn read8(&self, address: u32) -> u8 {
        let a = address & 0x00ff_ffff;
        if a < ROM_END {
            return if (a as usize) < self.roms.main.len() {
                self.roms.main[a as usize]
            } else {
                0xff
            };
        }
        if (RAM_BASE..RAM_END).contains(&a) {
            return self.ram[(a & RAM_MIRROR_MASK) as usize];
        }
        if (PALETTE_BASE..PALETTE_END).contains(&a) {
            return self.palette[(a - PALETTE_BASE) as usize];
        }
        if (IO_BASE..IO_END).contains(&a) {
            return (self.input_word(((a - IO_BASE) / 4) as usize) >> (24 - 8 * (a & 3))) as u8;
        }
        if (GRAPHICS_BASE..GRAPHICS_END).contains(&a) {
            return self.graphics[(a - GRAPHICS_BASE) as usize];
        }
        if (SHARED_BASE..SHARED_END).contains(&a) {
            return self.shared[(a - SHARED_BASE) as usize];
        }
        0xff // MAME unmapped bus value, not physical-board mirror speculation.
    }

    pub fn read16(&self, address: u32) -> u16 {
        if let Some((region, offset)) = self.direct_bytes(address, 2, false) {
            let bytes = self.region_bytes(region);
            return u16::from_be_bytes([bytes[offset], bytes[offset + 1]]);
        }
        u16::from_be_bytes([self.read8(address), self.read8(address.wrapping_add(1))])
    }

    pub fn read32(&self, address: u32) -> u32 {
        if let Some((region, offset)) = self.direct_bytes(address, 4, false) {
            let bytes = self.region_bytes(region);
            return u32::from_be_bytes([
                bytes[offset],
                bytes[offset + 1],
                bytes[offset + 2],
                bytes[offset + 3],
            ]);
        }
        (u32::from(self.read16(address)) << 16) | u32::from(self.read16(address.wrapping_add(2)))
    }

    pub fn coin_write(&mut self, bank: usize, value: u8) {
        let old = (self.coin_word[bank] >> 8) as u8;
        self.coin_word[bank] = u16::from(value) << 8 | (self.coin_word[bank] & 0xff);
        for index in 0..2 {
            self.coin_locked[bank * 2 + index] = value & (1u8 << index) == 0;
            if value & (4u8 << index) != 0 && old & (4u8 << index) == 0 {
                let count = &mut self.coin_count[bank * 2 + index];
                *count = count.wrapping_add(1);
            }
        }
    }

    /// Unlisted addresses, including ROM, ignore writes.
    pub fn write8(&mut self, address: u32, value: u8) {
        #[cfg(feature = "trace_stacked_sr")]
        self.invalidate_stacked_sr(address, 1);
        let a = address & 0x00ff_ffff;
        if (RAM_BASE..RAM_END).contains(&a) {
            self.ram[(a & RAM_MIRROR_MASK) as usize] = value;
            self.note_write(a, 1);
            return;
        }
        if (PALETTE_BASE..PALETTE_END).contains(&a) {
            self.palette[(a - PALETTE_BASE) as usize] = value;
            return;
        }
        if (GRAPHICS_BASE..GRAPHICS_END).contains(&a) {
            let offset = a - GRAPHICS_BASE;
            if let Some(writers) = self.sprite_writers.as_mut()
                && (offset as usize) < SPRITE_RAM_SIZE
            {
                writers[(offset >> 4) as usize] = self.cpu.pc;
            }
            self.graphics[offset as usize] = value;
            self.note_write(a, 1);
            return;
        }
        if (CONTROL_BASE..CONTROL_END).contains(&a) {
            self.control[(a - CONTROL_BASE) as usize] = value;
            return;
        }
        if (SHARED_BASE..SHARED_END).contains(&a) {
            let offset = a - SHARED_BASE;
            self.shared[offset as usize] = value;
            self.audio_shared_write(offset);
            return;
        }
        if (SOUND_RESET_RELEASE..SOUND_RESET_RELEASE + SOUND_RESET_WINDOW_SIZE).contains(&a)
            || (SOUND_RESET_ASSERT..SOUND_RESET_ASSERT + SOUND_RESET_WINDOW_SIZE).contains(&a)
        {
            self.audio_set_reset(a >= SOUND_RESET_ASSERT);
            return;
        }
        // Watchdog deadline: 3 seconds of device time.
        if (WATCHDOG..WATCHDOG + 4).contains(&a) {
            self.watchdog_at = self.time.wrapping_add(3 * u64::from(MAIN_CLOCK));
            return;
        }
        if a == COIN_BANK0 || a == COIN_BANK1 {
            self.coin_write(usize::from(a == COIN_BANK1), value);
            return;
        }
        if a == COIN_BANK0 + 1 || a == COIN_BANK1 + 1 {
            let word = &mut self.coin_word[usize::from(a == COIN_BANK1 + 1)];
            *word = (*word & 0xff00) | u16::from(value);
            return;
        }
        if a == EEPROM_PINS {
            self.eeprom.pins(value);
            return;
        }
        if self.sound_bankswitch
            && (MAIN_SOUND_BANKSWITCH_BASE..MAIN_SOUND_BANKSWITCH_END).contains(&a)
        {
            let offset = (a - MAIN_SOUND_BANKSWITCH_BASE) >> 2;
            let low16 = (a & 2) != 0;
            let mut index = (offset << 1) & 0x1e;
            if low16 {
                index += 1;
            }
            if index >= 8 {
                index -= 8;
            }
            self.audio.set_sound_bank(index);
            return;
        }
        if a == TIMER_CONTROL {
            self.timer_control = (self.timer_control & 0xff) | (u16::from(value) << 8);
        }
        if a == TIMER_CONTROL + 1 {
            self.timer_control = (self.timer_control & 0xff00) | u16::from(value);
        }
        // MAME records this timer control but does not assert timer IRQ5.
    }

    pub fn write16(&mut self, address: u32, value: u16) {
        if let Some((region, offset)) = self.direct_bytes(address, 2, true) {
            #[cfg(feature = "trace_stacked_sr")]
            self.invalidate_stacked_sr(address, 2);
            self.write_region(region, offset, &value.to_be_bytes());
            self.note_write(address, 2);
            return;
        }
        if self.sound_bankswitch
            && (MAIN_SOUND_BANKSWITCH_BASE..MAIN_SOUND_BANKSWITCH_END).contains(&address)
        {
            let offset = (address - MAIN_SOUND_BANKSWITCH_BASE) >> 2;
            let low16 = (address & 2) != 0;
            let mut index = (offset << 1) & 0x1e;
            if low16 {
                index += 1;
            }
            if index >= 8 {
                index -= 8;
            }
            self.audio.set_sound_bank(index);
            return;
        }
        self.write8(address, (value >> 8) as u8);
        self.write8(address.wrapping_add(1), value as u8);
    }

    pub fn write32(&mut self, address: u32, value: u32) {
        if let Some((region, offset)) = self.direct_bytes(address, 4, true) {
            #[cfg(feature = "trace_stacked_sr")]
            self.invalidate_stacked_sr(address, 4);
            self.write_region(region, offset, &value.to_be_bytes());
            self.note_write(address, 4);
            return;
        }
        if self.sound_bankswitch
            && (MAIN_SOUND_BANKSWITCH_BASE..MAIN_SOUND_BANKSWITCH_END).contains(&address)
        {
            let offset = (address - MAIN_SOUND_BANKSWITCH_BASE) >> 2;
            let mut index = ((offset << 1) & 0x1e) + 1;
            if index >= 8 {
                index -= 8;
            }
            self.audio.set_sound_bank(index);
            return;
        }
        self.write16(address, (value >> 16) as u16);
        self.write16(address.wrapping_add(2), value as u16);
    }

    pub fn write_stacked_sr(&mut self, address: u32, value: u16) {
        self.write16(address, value);
        #[cfg(feature = "trace_stacked_sr")]
        {
            let a = address & 0x00ff_ffff;
            if a.wrapping_sub(RAM_BASE) < RAM_END - RAM_BASE - 1 {
                self.stacked_sr_low_bytes
                    .set(((a + 1) & RAM_MIRROR_MASK) as usize);
            }
        }
    }

    #[cfg(feature = "trace_stacked_sr")]
    fn invalidate_stacked_sr(&mut self, address: u32, width: u32) {
        let a = address & 0x00ff_ffff;
        if a.wrapping_sub(RAM_BASE) >= RAM_END - RAM_BASE {
            return;
        }
        for step in 0..=width {
            self.stacked_sr_low_bytes
                .reset((a.wrapping_add(step) & RAM_MIRROR_MASK) as usize);
        }
    }

    /// An idle loop is waiting for an interrupt: end the slice at the next boundary.
    pub fn idle(&mut self) {
        self.idle = true;
        self.cpu.dispatch_deadline = 0;
    }

    /// Advance device time to the next event and raise it. The watchdog is checked whenever time
    /// moves, so it fires at the first event past its deadline.
    pub fn next_event(&mut self) {
        let at = self.next_vblank.min(self.irq3_at);
        self.audio.advance(at.wrapping_sub(self.time) as u32);
        self.time = at;
        if self.time == self.next_vblank {
            if self.game_video.is_some() {
                self.render_game_frame();
            } else if let Some(scanout) = self.inspect_scanout.as_mut() {
                scanout.call(
                    &self.palette[..],
                    &self.graphics[..],
                    &self.control[..],
                    &mut self.pixels,
                );
            }
            self.pending_irqs |= 1 << 2;
            self.irq3_at = self.next_vblank.wrapping_add(IRQ3_DELAY);
            self.frame = self.frame.wrapping_add(1);
            self.next_vblank = self.raster_time(
                self.frame
                    .wrapping_add(1)
                    .wrapping_mul(u64::from(FRAME_PIXELS)),
            );
            if let Some(sprites) = self.sprites.as_mut() {
                sprites.frame_end();
            }
        } else {
            self.pending_irqs |= 1 << 3;
            self.irq3_at = u64::MAX;
        }
        if self.time >= self.watchdog_at {
            self.reset_devices();
            self.audio_set_reset(true);
            self.reset_main_cpu();
        }
        self.slice_end = self.cpu.steps.wrapping_add(SLICE_STEPS);
    }

    fn render_game_frame(&mut self) {
        let Self {
            game_video,
            sprites,
            graphics,
            control,
            palette,
            frame,
            graphics_assets,
            snapshot_target,
            video_probe,
            ram,
            roms,
            ..
        } = self;
        let Some(video) = game_video.as_mut() else {
            return;
        };
        if let Some(tracker) = sprites.as_mut()
            && tracker.groups_active()
        {
            tracker.count_ambiguity();
        }
        let presentation = match sprites.as_ref() {
            Some(tracker) if tracker.groups_active() => SpritePresentation {
                groups: tracker.slots(),
            },
            _ => SpritePresentation::default(),
        };
        let groups = sprites
            .as_ref()
            .filter(|tracker| tracker.groups_active())
            .map(|tracker| SpriteGroupsView::new(tracker, &ram.0, &roms.main));
        let vram =
            VideoRam::with_palette(&graphics[..], control, frame.wrapping_add(1), &palette[..]);
        let mut stage_cb = video_probe
            .as_mut()
            .map(|probe| move |stage: VideoStage| probe.call(stage));
        let stage_cb = stage_cb
            .as_mut()
            .map(|callback| callback as &mut dyn FnMut(VideoStage));
        let target = snapshot_target.as_mut().and_then(SnapshotSlot::get_mut);
        video.render_frame_with(
            &vram,
            graphics_assets,
            FrameSpritePresentation {
                decode: presentation,
                enhancements: None,
                groups,
            },
            stage_cb,
            target,
        );
    }

    pub fn boundary(&mut self) -> i32 {
        self.cpu.dispatch_deadline = 0;
        if self.cpu.halted != 0 {
            return 1;
        }
        let idle = std::mem::replace(&mut self.idle, false);
        let mask = i32::from((self.cpu.sr >> 8) & 7);
        let mut level = 7i32;
        while level > mask {
            if self.pending_irqs & (1u8 << level) != 0 {
                self.pending_irqs &= !(1u8 << level);
                f3_cc_flush(&mut self.cpu);
                let old_sr = self.cpu.sr;
                let old_pc = self.cpu.pc;
                self.raise_exception(24 + level as u32, old_pc);
                if old_sr & 0x1000 != 0 {
                    // 68020 interrupt from master mode: additional format-1 frame on ISP.
                    let sr = self.cpu.sr & !0x1000;
                    f3_set_sr(&mut self.cpu, sr);
                    let sp = self.cpu.a[7].wrapping_sub(8);
                    self.cpu.a[7] = sp;
                    self.write_stacked_sr(sp, old_sr | 0x2000);
                    self.write32(sp.wrapping_add(2), old_pc);
                    self.write16(
                        sp.wrapping_add(6),
                        0x1000 | ((24 + level as u32) * 4) as u16,
                    );
                }
                let sr = (self.cpu.sr & !0x0700) | ((level as u16) << 8);
                f3_set_sr(&mut self.cpu, sr);
                if self.cpu.pc == 0 {
                    self.cpu.pc = self.read32(self.cpu.vbr.wrapping_add(15 * 4));
                }
                return 1;
            }
            level -= 1;
        }
        // A waiting, stopped or long-running CPU moves time to the next device event.
        if idle || self.cpu.stopped != 0 || self.cpu.steps >= self.slice_end {
            self.next_event();
            return 1;
        }
        self.cpu.dispatch_deadline = self.slice_end;
        0
    }

    /// `f3_exception`: stack the frame and enter the vector. C++ throws on a fatal fallback; here
    /// the failure is recorded in `last_error`.
    pub fn raise_exception(&mut self, vector: u32, return_pc: u32) {
        if vector > 255 {
            self.cpu.halted = 1;
            return;
        }
        f3_cc_flush(&mut self.cpu);
        let old_sr = self.cpu.sr;
        let instruction_pc = self.cpu.pc;
        let format2 = matches!(vector, 5 | 6 | 7 | 9);
        let sr = (old_sr | 0x2000) & !0xc000;
        f3_set_sr(&mut self.cpu, sr);
        self.cpu.stopped = 0;
        let size = if format2 { 12 } else { 8 };
        let sp = self.cpu.a[7].wrapping_sub(size);
        self.cpu.a[7] = sp;
        self.write_stacked_sr(sp, old_sr);
        self.write32(sp.wrapping_add(2), return_pc);
        self.write16(
            sp.wrapping_add(6),
            (if format2 { 0x2000 } else { 0 }) | (vector * 4) as u16,
        );
        if format2 {
            self.write32(sp.wrapping_add(8), instruction_pc);
        }
        self.cpu.pc = self.read32(self.cpu.vbr.wrapping_add(vector * 4));
    }

    pub fn fallback(&mut self) -> i32 {
        if self.cpu.halted != 0 {
            return 0;
        }
        let physical_pc = self.cpu.pc & 0x00ff_ffff;
        for range in &self.excluded_code {
            if physical_pc < range.start {
                break;
            }
            if physical_pc < range.end {
                self.last_error = Some(format!(
                    "Excluded main CPU instruction at PC 0x{:x} in [0x{:x}, 0x{:x}): {}; evidence: {}",
                    self.cpu.pc, range.start, range.end, range.reason, range.evidence
                ));
                self.cpu.halted = 1;
                return 0;
            }
        }
        self.last_error = Some(format!(
            "Untranslated main CPU instruction at PC 0x{:x}",
            self.cpu.pc
        ));
        0
    }

    pub fn validate_main_rom(&mut self, size: usize, crc: u32) -> bool {
        let actual = crc32(&self.roms.main);
        if self.roms.main.len() != size || actual != crc {
            self.last_error = Some(format!(
                "Generated main ROM mismatch: loaded {} bytes / {:08x}, expected {} / {:08x}",
                self.roms.main.len(),
                actual,
                size,
                crc
            ));
            return false;
        }
        true
    }

    pub(crate) fn register_blocks(&mut self, blocks: &[F3Block]) -> bool {
        for (index, block) in blocks.iter().enumerate() {
            if block.execute.is_none()
                || (block.address & 1) != 0
                || (index != 0 && blocks[index - 1].address >= block.address)
            {
                return false;
            }
        }
        for range in &self.excluded_code {
            let entry = blocks.partition_point(|block| block.address < range.start);
            if entry < blocks.len() && blocks[entry].address < range.end {
                return false;
            }
        }
        // Commit only after all validation succeeds: failed re-registration must leave both the
        // original table and its derived lookup unchanged.
        let count = blocks.len();
        let mut pages = [NativePage::default(); PAGE_COUNT];
        let mut index = 0usize;
        for (page, lookup) in pages.iter_mut().enumerate() {
            let first = index;
            let end = (page as u32 + 1) * PAGE_SIZE;
            while index < count && blocks[index].address < end {
                index += 1;
            }
            let page_count = index - first;
            let address = if page_count != 0 {
                blocks[first].address
            } else {
                0
            };
            *lookup = NativePage {
                first: if count != 0 { first as u32 } else { 0 },
                count: page_count as u16,
                dense: page_count != 0
                    && blocks[index - 1].address.wrapping_sub(address)
                        == 2 * (page_count as u32 - 1),
                address,
            };
        }
        self.blocks = blocks.to_vec();
        self.native_pages = pages;
        true
    }

    /// Replace the instruction-exclusion table. `ranges` must be ordered by `start`.
    pub fn set_exclusions(&mut self, ranges: Vec<ExcludedRange>) -> bool {
        for (index, range) in ranges.iter().enumerate() {
            if (range.start & 1) != 0 || (range.end & 1) != 0 || range.start >= range.end {
                return false;
            }
            if range.end > ROM_END {
                return false;
            }
            if index != 0 && ranges[index - 1].end > range.start {
                return false;
            }
            if !self.blocks.is_empty() {
                let entry = self
                    .blocks
                    .partition_point(|block| block.address < range.start);
                if entry < self.blocks.len() && self.blocks[entry].address < range.end {
                    return false;
                }
            }
        }
        self.excluded_code = ranges;
        true
    }

    /// Replace the translated RAM-code table. `ranges` must be ordered by `destination`.
    pub fn set_ram_code(&mut self, ranges: Vec<RamCode>) -> bool {
        let mut previous_end: u32 = 0;
        for range in &ranges {
            let length = range.bytes.len() as u32;
            let end = u64::from(range.destination) + u64::from(length);
            let work_ram = range.destination >= RAM_BASE && end <= u64::from(RAM_END);
            let sprite_ram = range.destination >= GRAPHICS_BASE
                && end <= u64::from(GRAPHICS_BASE) + SPRITE_RAM_SIZE as u64;
            if !work_ram && !sprite_ram {
                return false;
            }
            if range.bytes.is_empty() {
                return false;
            }
            if ((range.destination | length) & 1) != 0 {
                return false;
            }
            if previous_end > range.destination {
                return false;
            }
            previous_end = end as u32;
        }
        self.ram_code = ranges;
        true
    }

    pub(crate) fn prepare_dispatch(&mut self) -> DispatchStep {
        if self.cpu.halted != 0 {
            return DispatchStep::Done(0);
        }
        if self.boundary() != 0 {
            return DispatchStep::Done(i32::from(self.cpu.halted == 0));
        }
        // Trace must execute instruction by instruction; never defer T0/T1 in a block.
        if (self.cpu.sr & 0xc000) == 0 && self.cpu.pc < ROM_END && !self.blocks.is_empty() {
            let page = self.native_pages[(self.cpu.pc >> 12) as usize];
            if page.count != 0 {
                let mut entry = None;
                if page.dense {
                    let offset = self.cpu.pc.wrapping_sub(page.address);
                    if offset & 1 == 0 && offset < 2 * u32::from(page.count) {
                        entry = Some(page.first as usize + (offset >> 1) as usize);
                    }
                } else {
                    let first = page.first as usize;
                    let end = first + usize::from(page.count);
                    let index = first
                        + self.blocks[first..end]
                            .partition_point(|block| block.address < self.cpu.pc);
                    if index != end && self.blocks[index].address == self.cpu.pc {
                        entry = Some(index);
                    }
                }
                if let Some(index) = entry {
                    return self.prepare_block(index);
                }
            }
        }
        if self.cpu.pc >= ROM_END && !self.ram_code.is_empty() {
            let pc = self.cpu.pc;
            let mut matched = None;
            for (index, range) in self.ram_code.iter().enumerate() {
                if pc < range.destination {
                    break;
                }
                if pc.wrapping_sub(range.destination) < range.bytes.len() as u32 {
                    matched = Some(index);
                    break;
                }
            }
            if let Some(index) = matched {
                if (self.cpu.sr & 0xc000) != 0 || self.blocks.is_empty() {
                    return DispatchStep::Done(self.fallback());
                }
                let entry = self.blocks.partition_point(|block| block.address < pc);
                if entry == self.blocks.len() || self.blocks[entry].address != pc {
                    return DispatchStep::Done(self.fallback());
                }
                // RAM remains writable. Recheck the whole payload after every scheduling boundary
                // and before executing another RAM instruction.
                let destination = self.ram_code[index].destination;
                for (offset, expected) in self.ram_code[index].bytes.iter().enumerate() {
                    if self.read8(destination.wrapping_add(offset as u32)) != *expected {
                        return DispatchStep::Done(self.fallback());
                    }
                }
                return self.prepare_block(entry);
            }
        }
        #[cfg(feature = "profile_slim")]
        {
            // ABI 3 exclusions take precedence over opt-in slim misses, including odd PCs and
            // 24-bit aliases; fallback rejects them as an untranslated instruction.
            let physical_pc = self.cpu.pc & 0x00ff_ffff;
            let excluded = self
                .excluded_code
                .iter()
                .any(|range| physical_pc >= range.start && physical_pc < range.end);
            if !excluded {
                let message =
                    crate::ffi::profile_cold_record(0, crc32(&self.roms.main), self.cpu.pc);
                self.last_error = Some(message);
                self.cpu.halted = 1;
                return DispatchStep::Done(0);
            }
        }
        DispatchStep::Done(self.fallback())
    }

    fn prepare_block(&mut self, index: usize) -> DispatchStep {
        self.native_blocks = self.native_blocks.wrapping_add(1);
        let execute = self.blocks[index].execute.expect("validated block entry");
        DispatchStep::Execute(execute)
    }

    pub fn load_eeprom(&mut self, path: &Path) -> Result<(), String> {
        match self.eeprom.load(path) {
            Ok(()) => Ok(()),
            Err(LoadError::InvalidFile) => Err(format!("Invalid EEPROM file: {}", path.display())),
            Err(LoadError::Io) => Err("EEPROM read failed".to_owned()),
        }
    }

    pub fn save_eeprom(&self, path: &Path) -> Result<(), String> {
        self.eeprom
            .save(path)
            .map_err(|_| "EEPROM write failed".to_owned())
    }

    pub fn set_input(&mut self, port: usize, mask: u32, pressed: bool) -> Result<(), String> {
        let Some(input) = self.inputs.get_mut(port) else {
            return Err("Input port index".to_owned());
        };
        if pressed {
            *input &= !mask;
        } else {
            *input |= mask;
        }
        Ok(())
    }

    pub fn audio_render(&mut self, interleaved_stereo: &mut [i16], max_frames: usize) -> usize {
        self.audio.render(interleaved_stereo, max_frames)
    }

    pub fn audio_render_ready(
        &mut self,
        interleaved_stereo: &mut [i16],
        max_frames: usize,
    ) -> usize {
        self.audio.render_ready(interleaved_stereo, max_frames)
    }

    pub fn audio_sample_rate(&self) -> u32 {
        SAMPLE_RATE
    }

    pub fn audio_performance_stats(&self) -> AudioPerformanceStats {
        self.audio.performance_stats()
    }

    pub fn audio_finish_frame(&mut self) {
        self.audio.finish_frame();
    }

    pub fn audio_set_reset(&mut self, asserted: bool) {
        self.audio.set_reset(&self.shared, asserted);
    }

    fn audio_shared_write(&mut self, offset: u32) {
        self.audio.shared_write(&mut self.shared, offset);
    }

    pub fn audio_clock_ticks(&self) -> u64 {
        self.audio.clock_ticks()
    }

    pub fn state_size(&self) -> usize {
        let base = CANONICAL_F3CPU_BYTES
            + CANONICAL_MACHINE_CLOCKS_BYTES
            + self.ram.len()
            + self.palette.len()
            + self.graphics.len()
            + self.control.len()
            + self.shared.len()
            + size_of::<u32>() * self.pixels.len()
            + STATE_BYTES
            + F3RT_AUDIO_STATE_SIZE as usize;
        base + self.game_video.as_ref().map_or(0, GameVideo::state_size)
    }

    pub fn save_state(&mut self, dst: &mut [u8]) -> Result<(), String> {
        let expected = self.state_size();
        if dst.len() != expected {
            return Err(format!(
                "Machine snapshot save size mismatch: expected {expected}, got {}",
                dst.len()
            ));
        }
        let mut writer = StateWriter::new(dst);

        // 1. Native CPU
        let mut cpu_bytes = [0u8; CANONICAL_F3CPU_BYTES];
        CanonicalF3Cpu::from_cpu(&self.cpu).encode(&mut cpu_bytes);
        writer.write_bytes(&cpu_bytes)?;

        // 2. Machine clocks, scheduler, inputs & coins
        let clocks = CanonicalMachineClocks {
            time: self.time,
            next_vblank: self.next_vblank,
            irq3_at: self.irq3_at,
            watchdog_at: self.watchdog_at,
            slice_end: self.slice_end,
            idle: u8::from(self.idle),
            frame: self.frame,
            pending_irqs: self.pending_irqs,
            timer_control: self.timer_control,
            inputs: self.inputs,
            system_inputs: self.system_inputs,
            coin_count: self.coin_count,
            coin_locked: self.coin_locked.map(u8::from),
            coin_word: self.coin_word,
        };
        let mut clock_bytes = [0u8; CANONICAL_MACHINE_CLOCKS_BYTES];
        clocks.encode(&mut clock_bytes);
        writer.write_bytes(&clock_bytes)?;

        // 3. RAM regions
        writer.write_bytes(&self.ram.0)?;
        writer.write_bytes(&self.palette[..])?;
        writer.write_bytes(&self.graphics[..])?;
        writer.write_bytes(&self.control)?;
        writer.write_bytes(&self.shared)?;
        self.native_pixels();
        {
            let out = writer.current_mut();
            for (index, pixel) in self.pixels.iter().enumerate() {
                out[index * 4..index * 4 + 4].copy_from_slice(&pixel.to_le_bytes());
            }
        }
        writer.advance(size_of::<u32>() * self.pixels.len())?;

        // 4. EEPROM
        let mut eeprom_bytes = [0u8; STATE_BYTES];
        self.eeprom.save_state(&mut eeprom_bytes);
        writer.write_bytes(&eeprom_bytes)?;

        // 5. Audio
        let mut audio_bytes = [0u8; F3RT_AUDIO_STATE_SIZE as usize];
        self.audio.save_state(&mut audio_bytes);
        writer.write_bytes(&audio_bytes)?;

        if let Some(video) = self.game_video.as_mut() {
            let size = video.state_size();
            video.save_state(&mut writer.current_mut()[..size], &self.graphics_assets)?;
            writer.advance(size)?;
        }

        if writer.remaining() != 0 {
            return Err("Machine::save_state remaining unwritten bytes".to_owned());
        }
        Ok(())
    }

    pub fn load_state(&mut self, src: &[u8]) -> Result<(), String> {
        let expected = self.state_size();
        if src.len() != expected {
            return Err(format!(
                "Machine snapshot load size mismatch: expected {expected}, got {}",
                src.len()
            ));
        }

        // Validate every section before mutating any state or resetting derived trackers.
        let mut reader = StateReader::new(src);
        let mut cpu_bytes = [0u8; CANONICAL_F3CPU_BYTES];
        cpu_bytes.copy_from_slice(reader.read_bytes(CANONICAL_F3CPU_BYTES)?);
        let cpu_state = CanonicalF3Cpu::decode(&cpu_bytes);
        validate_canonical_cpu(&cpu_state)?;

        let mut clock_bytes = [0u8; CANONICAL_MACHINE_CLOCKS_BYTES];
        clock_bytes.copy_from_slice(reader.read_bytes(CANONICAL_MACHINE_CLOCKS_BYTES)?);
        let clocks = CanonicalMachineClocks::decode(&clock_bytes);

        let ram_bytes = reader.read_bytes(RAM_SIZE)?;
        let palette_bytes = reader.read_bytes(PALETTE_RAM_SIZE)?;
        let graphics_bytes = reader.read_bytes(GRAPHICS_RAM_SIZE)?;
        let control_bytes = reader.read_bytes(CONTROL_REGISTERS)?;
        let shared_bytes = reader.read_bytes(SHARED_RAM_SIZE)?;
        let pixel_bytes = reader.read_bytes(size_of::<u32>() * self.pixels.len())?;

        let mut eeprom_bytes = [0u8; STATE_BYTES];
        eeprom_bytes.copy_from_slice(reader.read_bytes(STATE_BYTES)?);
        if CanonicalEeprom::parse(&eeprom_bytes).is_err() {
            return Err("Invalid EEPROM snapshot".to_owned());
        }

        let mut audio_bytes = [0u8; F3RT_AUDIO_STATE_SIZE as usize];
        audio_bytes.copy_from_slice(reader.read_bytes(F3RT_AUDIO_STATE_SIZE as usize)?);
        if AudioSnapshot::parse(&audio_bytes).is_err() {
            return Err("Invalid audio snapshot".to_owned());
        }

        let video_bytes = if let Some(video) = self.game_video.as_ref() {
            let remaining = reader.current();
            video.validate_state(remaining)?;
            reader.skip(remaining.len())?;
            Some(remaining)
        } else {
            None
        };

        if reader.remaining() != 0 {
            return Err("Machine::load_state remaining unread bytes".to_owned());
        }

        // All sections validated; commit atomically.
        if let Some(sprites) = self.sprites.as_mut() {
            sprites.reset();
        }
        cpu_state.apply_to(&mut self.cpu);
        self.bind_cpu_windows();

        self.time = clocks.time;
        self.next_vblank = clocks.next_vblank;
        self.irq3_at = clocks.irq3_at;
        self.watchdog_at = clocks.watchdog_at;
        self.slice_end = clocks.slice_end;
        self.idle = clocks.idle != 0;
        self.frame = clocks.frame;
        self.pending_irqs = clocks.pending_irqs;
        self.timer_control = clocks.timer_control;
        self.inputs = clocks.inputs;
        self.system_inputs = clocks.system_inputs;
        self.coin_count = clocks.coin_count;
        self.coin_locked = clocks.coin_locked.map(|locked| locked != 0);
        self.coin_word = clocks.coin_word;

        self.ram.0.copy_from_slice(ram_bytes);
        #[cfg(feature = "trace_stacked_sr")]
        self.stacked_sr_low_bytes.clear();
        self.palette.copy_from_slice(palette_bytes);
        self.graphics.copy_from_slice(graphics_bytes);
        self.control.copy_from_slice(control_bytes);
        self.shared.copy_from_slice(shared_bytes);
        for (index, pixel) in self.pixels.iter_mut().enumerate() {
            let offset = index * 4;
            *pixel = u32::from_le_bytes([
                pixel_bytes[offset],
                pixel_bytes[offset + 1],
                pixel_bytes[offset + 2],
                pixel_bytes[offset + 3],
            ]);
        }

        self.eeprom
            .load_state(&eeprom_bytes)
            .map_err(|_| "Invalid EEPROM snapshot".to_owned())?;
        self.audio
            .load_state(&audio_bytes)
            .map_err(|_| "Invalid audio snapshot".to_owned())?;

        let target = self
            .snapshot_target
            .as_mut()
            .and_then(SnapshotSlot::get_mut);
        if let (Some(video), Some(bytes)) = (self.game_video.as_mut(), video_bytes) {
            video.set_native_pixels(&self.pixels);
            video.load_state(bytes, target)?;
        }
        Ok(())
    }

    pub fn state_crc(&mut self) -> u32 {
        let size = self.state_size();
        if self.state_scratch.len() != size {
            self.state_scratch.resize(size, 0);
        }
        let mut scratch = std::mem::take(&mut self.state_scratch);
        self.save_state(&mut scratch)
            .expect("Machine::state_crc: size-correct save_state");
        let crc = crc32(&scratch);
        self.state_scratch = scratch;
        crc
    }

    fn note_write(&mut self, address: u32, width: u32) {
        if let Some(sprites) = self.sprites.as_mut() {
            let regs = CpuRegs {
                pc: self.cpu.pc,
                d: self.cpu.d,
                a: {
                    let mut a = [0u32; 7];
                    a.copy_from_slice(&self.cpu.a[..7]);
                    a
                },
            };
            let ram = MachineRam::new(&self.ram.0);
            sprites.note_write(address, width, &regs, ram, self.frame);
        }
    }

    fn region_bytes(&self, region: Region) -> &[u8] {
        match region {
            Region::Main => &self.roms.main,
            Region::Graphics => &self.graphics[..],
            Region::Ram => &self.ram.0,
            Region::Palette => &self.palette[..],
            Region::Shared => &self.shared,
        }
    }

    fn write_region(&mut self, region: Region, offset: usize, bytes: &[u8]) {
        match region {
            Region::Main => {}
            Region::Graphics => self.graphics[offset..offset + bytes.len()].copy_from_slice(bytes),
            Region::Ram => self.ram.0[offset..offset + bytes.len()].copy_from_slice(bytes),
            Region::Palette => self.palette[offset..offset + bytes.len()].copy_from_slice(bytes),
            Region::Shared => self.shared[offset..offset + bytes.len()].copy_from_slice(bytes),
        }
    }

    /// `direct_bytes`: decode once only when every byte is contiguous and has no observable bus
    /// side effect. All boundary/mirror-wrap cases retain ordered byte accesses.
    fn direct_bytes(&self, address: u32, width: usize, write: bool) -> Option<(Region, usize)> {
        let a = address & 0x00ff_ffff;
        let width = width as u32;
        if !write && (a as usize) + width as usize <= self.roms.main.len() {
            return Some((Region::Main, a as usize));
        }
        let video = || -> Option<usize> {
            let relative = a.wrapping_sub(GRAPHICS_BASE);
            if relative > u32::try_from(GRAPHICS_RAM_SIZE).unwrap() - width {
                return None;
            }
            if write && self.sprite_writers.is_some() && relative < SPRITE_RAM_SIZE as u32 {
                return None;
            }
            Some(relative as usize)
        };
        if write && a.wrapping_sub(GRAPHICS_BASE) < GRAPHICS_END - GRAPHICS_BASE {
            return video().map(|offset| (Region::Graphics, offset));
        }
        if a.wrapping_sub(RAM_BASE) < RAM_END - RAM_BASE {
            let offset = (a & RAM_MIRROR_MASK) as usize;
            if offset + width as usize <= RAM_SIZE {
                return Some((Region::Ram, offset));
            }
        }
        if a.wrapping_sub(PALETTE_BASE) <= PALETTE_RAM_SIZE as u32 - width {
            return Some((Region::Palette, a.wrapping_sub(PALETTE_BASE) as usize));
        }
        if !write {
            if let Some(offset) = video() {
                return Some((Region::Graphics, offset));
            }
            if a.wrapping_sub(SHARED_BASE) <= SHARED_RAM_SIZE as u32 - width {
                return Some((Region::Shared, a.wrapping_sub(SHARED_BASE) as usize));
            }
        }
        None
    }
}
