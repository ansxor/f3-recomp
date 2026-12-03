//! C++ runtime boundary for the F3 machine and its generated-code ABI.
//!
//! The C++ `f3rt::Machine` is a thin façade: it binds its public fields to the pinned storage of
//! one `rust_machine::Machine` and forwards every method. This module also exports the
//! `include/f3rt/cpu_abi.h` entry points the generated 68EC020 blocks call.
//!
//! The exported functions mirror that header, which states the attached-CPU contract; the raw
//! pointer arguments and the `unsafe` blocks below implement it.

use f3rt_machine as rm;
use f3rt_machine::cpu_abi::{self as ca, F3Block, F3Cpu, F3ExcludedRange, F3RamCodeRange};
use f3rt_machine::machine::{InputConfig, MachineConfig, MachineState};
use f3rt_sprites::groups as rg;
use f3rt_sprites::presentation::{MachineRam, SpriteGroupSlot as RSlot};
use f3rt_video::config::VideoConfig as RVideoConfig;

#[cxx::bridge(namespace = "f3rt::rust_machine")]
mod ffi {
    /// `f3rt::VideoConfig`.
    struct VideoConfig {
        rotation: u32,
        sprite_lag: u32,
        visible_y: u32,
        visible_height: u32,
        extend: bool,
        extended_alt_maps: bool,
        full_resolution_alt_maps: bool,
    }

    /// `f3rt::RomSet`, consumed once by the machine constructor.
    struct RomSet {
        name: String,
        video: VideoConfig,
        dial: bool,
        six_button: bool,
        sound_bankswitch: bool,
        sound_driver_layout: u8,
        main: Vec<u8>,
        sprites: Vec<u8>,
        sprites_hi: Vec<u8>,
        tiles: Vec<u8>,
        tiles_hi: Vec<u8>,
        sound: Vec<u8>,
        samples: Vec<u8>,
        factory_eeprom: Vec<u8>,
    }

    /// `f3rt::SpriteGroupWrite`.
    struct SpriteGroupWrite {
        pc: u32,
        base: u8,
        lane: u8,
        group_class: u8,
        shift: u8,
        x_offset: u16,
        y_offset: u16,
    }

    /// `f3rt::SpriteGroupReset`.
    struct SpriteGroupReset {
        pc: u32,
        base: u8,
        pad: u8,
        offset: u16,
    }

    /// `f3rt::SpriteGroupSlot`.
    #[derive(Clone, Copy, Default)]
    struct SpriteGroupSlot {
        key: u64,
        x: i32,
        y: i32,
        pc: u32,
    }

    /// `f3rt_audio_stats`.
    #[derive(Clone, Copy, Default)]
    struct AudioStats {
        commands: u64,
        rendered_frames: u64,
        voices_started: u64,
        voices_active: u32,
        render_ns: u64,
    }

    extern "Rust" {
        type Machine;

        fn new_machine(roms: RomSet) -> Result<Box<Machine>>;

        // Scoped storage views and scalar accessors (never retained across Rust calls).
        fn cpu_addr(&mut self) -> usize;
        fn ram(&self) -> &[u8];
        fn ram_mut(&mut self) -> &mut [u8];
        fn palette(&self) -> &[u8];
        fn palette_mut(&mut self) -> &mut [u8];
        fn graphics(&self) -> &[u8];
        fn graphics_mut(&mut self) -> &mut [u8];
        fn control(&self) -> &[u8];
        fn control_mut(&mut self) -> &mut [u8];
        fn shared(&self) -> &[u8];
        fn shared_mut(&mut self) -> &mut [u8];
        fn inputs(&self) -> &[u32];
        fn inputs_mut(&mut self) -> &mut [u32];
        fn system_inputs(&self) -> u8;
        fn set_system_inputs(&mut self, value: u8);
        fn coin_count(&self) -> &[u64];
        fn timer_control(&self) -> u16;
        fn set_timer_control(&mut self, value: u16);
        fn frame(&self) -> u64;
        fn set_frame(&mut self, value: u64);
        fn pending_irqs(&self) -> u8;
        fn set_pending_irqs(&mut self, value: u8);
        fn native_blocks(&self) -> u64;
        fn graphics_assets_addr(&self) -> usize;
        fn main_rom(&self) -> &[u8];
        fn main_rom_mut(&mut self) -> &mut [u8];
        fn sound_rom(&self) -> &[u8];
        fn rom_region_crcs(&self) -> Vec<u32>;

        fn reset(&mut self);
        fn bind_cpu_windows(&mut self);
        fn reset_devices(&mut self);
        fn reset_main_cpu(&mut self);
        fn run_frame(&mut self) -> Result<bool>;
        fn boundary(&mut self) -> i32;
        fn idle(&mut self);
        fn fallback_result(&mut self) -> Result<i32>;
        fn read8(&self, address: u32) -> u8;
        fn read16(&self, address: u32) -> u16;
        fn read32(&self, address: u32) -> u32;
        fn write8(&mut self, address: u32, value: u8);
        fn write16(&mut self, address: u32, value: u16);
        fn write32(&mut self, address: u32, value: u32);
        fn write_stacked_sr(&mut self, address: u32, value: u16);
        fn load_eeprom(&mut self, path: &str) -> Result<()>;
        fn save_eeprom(&self, path: &str) -> Result<()>;
        fn set_input(&mut self, port: usize, mask: u32, pressed: bool) -> Result<()>;
        fn state_size(&self) -> usize;
        fn save_state(&mut self, dst: &mut [u8]) -> Result<()>;
        fn load_state(&mut self, src: &[u8]) -> Result<()>;
        fn state_crc(&mut self) -> u32;
        fn native_pixels(&mut self) -> &[u32];
        fn last_error(&self) -> String;
        fn take_last_error(&mut self) -> String;
        fn stacked_sr_contains(&self, offset: usize) -> bool;

        fn audio_render(&mut self, interleaved_stereo: &mut [i16], max_frames: usize) -> usize;
        fn audio_render_ready(
            &mut self,
            interleaved_stereo: &mut [i16],
            max_frames: usize,
        ) -> usize;
        fn audio_sample_rate(&self) -> u32;
        fn audio_performance_stats(&self) -> AudioStats;
        fn audio_finish_frame(&mut self);
        fn audio_set_reset(&mut self, asserted: bool);

        fn enable_sprite_writers(&mut self);
        fn sprite_writers(&self) -> &[u32];
        fn install_sprite_tracker(
            &mut self,
            writes: &[SpriteGroupWrite],
            resets: &[SpriteGroupReset],
            full_detail: bool,
        ) -> u64;
        fn clear_sprite_tracker(&mut self, token: u64);
        fn sprite_enable_commandw_full_detail(&mut self);
        fn sprite_groups_active(&self) -> bool;
        fn sprite_slots(&self, out: &mut [SpriteGroupSlot]);
        fn sprite_current_root(&self, key: u64) -> SpriteGroupSlot;
        fn sprite_tracker_addr(&mut self) -> usize;
        fn sprite_count_ambiguity(&mut self);
        fn sprite_frame_end(&mut self);
        fn sprite_reset(&mut self);
        fn sprite_summary(&self) -> String;
        fn sprite_report(&self) -> String;

        fn install_video(&mut self, video: VideoConfig, enhancements: usize) -> u64;
        fn clear_video(&mut self, token: u64);
        fn reset_video(&mut self);
        fn render_frame_now(&mut self);
        fn game_video_addr(&mut self) -> usize;
        fn set_snapshot_target(&mut self, target: usize);
        fn set_video_probe(&mut self, callback: usize, userdata: usize);
        fn set_inspect_scanout(&mut self, callback: usize, userdata: usize);
    }
}

/// The Rust-owned machine behind the C++ façade.
pub struct Machine {
    state: rm::Machine,
}

fn video_config(value: &ffi::VideoConfig) -> RVideoConfig {
    RVideoConfig {
        rotation: value.rotation,
        sprite_lag: value.sprite_lag,
        visible_y: value.visible_y,
        visible_height: value.visible_height,
        extend: value.extend,
        extended_alt_maps: value.extended_alt_maps,
        full_resolution_alt_maps: value.full_resolution_alt_maps,
    }
}

fn new_machine(roms: ffi::RomSet) -> Result<Box<Machine>, String> {
    let config = MachineConfig {
        name: roms.name,
        video: video_config(&roms.video),
        input: InputConfig {
            dial: roms.dial,
            six_button: roms.six_button,
        },
        sound_bankswitch: roms.sound_bankswitch,
        sound_driver_layout: roms.sound_driver_layout,
        main: roms.main,
        sprites: roms.sprites,
        sprites_hi: roms.sprites_hi,
        tiles: roms.tiles,
        tiles_hi: roms.tiles_hi,
        sound: roms.sound,
        samples: roms.samples,
        factory_eeprom: roms.factory_eeprom,
    };
    Ok(Box::new(Machine {
        state: rm::Machine::new(config)?,
    }))
}

fn state(machine: &Machine) -> &MachineState {
    &machine.state
}

fn state_mut(machine: &mut Machine) -> &mut MachineState {
    &mut machine.state
}

fn out_slot(value: RSlot) -> ffi::SpriteGroupSlot {
    ffi::SpriteGroupSlot {
        key: value.key,
        x: value.x,
        y: value.y,
        pc: value.pc,
    }
}

impl Machine {
    fn cpu_addr(&mut self) -> usize {
        ca::cpu_ptr(state_mut(self)) as usize
    }

    fn ram(&self) -> &[u8] {
        &state(self).ram.0
    }

    fn ram_mut(&mut self) -> &mut [u8] {
        &mut state_mut(self).ram.0
    }

    fn palette(&self) -> &[u8] {
        &state(self).palette[..]
    }

    fn palette_mut(&mut self) -> &mut [u8] {
        &mut state_mut(self).palette[..]
    }

    fn graphics(&self) -> &[u8] {
        &state(self).graphics[..]
    }

    fn graphics_mut(&mut self) -> &mut [u8] {
        &mut state_mut(self).graphics[..]
    }

    fn control(&self) -> &[u8] {
        &state(self).control
    }

    fn control_mut(&mut self) -> &mut [u8] {
        &mut state_mut(self).control
    }

    fn shared(&self) -> &[u8] {
        &state(self).shared
    }

    fn shared_mut(&mut self) -> &mut [u8] {
        &mut state_mut(self).shared
    }

    fn inputs(&self) -> &[u32] {
        &state(self).inputs
    }

    fn inputs_mut(&mut self) -> &mut [u32] {
        &mut state_mut(self).inputs
    }

    fn system_inputs(&self) -> u8 {
        state(self).system_inputs
    }

    fn set_system_inputs(&mut self, value: u8) {
        state_mut(self).system_inputs = value;
    }

    fn coin_count(&self) -> &[u64] {
        &state(self).coin_count
    }

    fn timer_control(&self) -> u16 {
        state(self).timer_control
    }

    fn set_timer_control(&mut self, value: u16) {
        state_mut(self).timer_control = value;
    }

    fn frame(&self) -> u64 {
        state(self).frame
    }

    fn set_frame(&mut self, value: u64) {
        state_mut(self).frame = value;
    }

    fn pending_irqs(&self) -> u8 {
        state(self).pending_irqs
    }

    fn set_pending_irqs(&mut self, value: u8) {
        state_mut(self).pending_irqs = value;
    }

    fn native_blocks(&self) -> u64 {
        state(self).native_blocks
    }

    fn graphics_assets_addr(&self) -> usize {
        crate::video::GraphicsAssets::from_domain_ptr(&state(self).graphics_assets) as usize
    }

    fn main_rom(&self) -> &[u8] {
        &state(self).roms.main
    }

    fn main_rom_mut(&mut self) -> &mut [u8] {
        &mut state_mut(self).roms.main
    }

    fn sound_rom(&self) -> &[u8] {
        &state(self).roms.sound
    }

    fn rom_region_crcs(&self) -> Vec<u32> {
        state(self).rom_region_crcs().to_vec()
    }

    fn reset(&mut self) {
        MachineState::reset(state_mut(self));
    }

    fn bind_cpu_windows(&mut self) {
        MachineState::bind_cpu_windows(state_mut(self));
    }

    fn reset_devices(&mut self) {
        MachineState::reset_devices(state_mut(self));
    }

    fn reset_main_cpu(&mut self) {
        MachineState::reset_main_cpu(state_mut(self));
    }

    fn run_frame(&mut self) -> Result<bool, String> {
        self.state.run_frame()
    }

    fn boundary(&mut self) -> i32 {
        MachineState::boundary(state_mut(self))
    }

    fn idle(&mut self) {
        MachineState::idle(state_mut(self));
    }

    fn fallback_result(&mut self) -> Result<i32, String> {
        let state = state_mut(self);
        let result = state.fallback();
        state.take_last_error().map_or(Ok(result), Err)
    }

    fn read8(&self, address: u32) -> u8 {
        state(self).read8(address)
    }

    fn read16(&self, address: u32) -> u16 {
        state(self).read16(address)
    }

    fn read32(&self, address: u32) -> u32 {
        state(self).read32(address)
    }

    fn write8(&mut self, address: u32, value: u8) {
        state_mut(self).write8(address, value);
    }

    fn write16(&mut self, address: u32, value: u16) {
        state_mut(self).write16(address, value);
    }

    fn write32(&mut self, address: u32, value: u32) {
        state_mut(self).write32(address, value);
    }

    fn write_stacked_sr(&mut self, address: u32, value: u16) {
        state_mut(self).write_stacked_sr(address, value);
    }

    fn load_eeprom(&mut self, path: &str) -> Result<(), String> {
        state_mut(self).load_eeprom(std::path::Path::new(path))
    }

    fn save_eeprom(&self, path: &str) -> Result<(), String> {
        state(self).save_eeprom(std::path::Path::new(path))
    }

    fn set_input(&mut self, port: usize, mask: u32, pressed: bool) -> Result<(), String> {
        state_mut(self).set_input(port, mask, pressed)
    }

    fn state_size(&self) -> usize {
        state(self).state_size()
    }

    fn save_state(&mut self, dst: &mut [u8]) -> Result<(), String> {
        state_mut(self).save_state(dst)
    }

    fn load_state(&mut self, src: &[u8]) -> Result<(), String> {
        state_mut(self).load_state(src)
    }

    fn state_crc(&mut self) -> u32 {
        state_mut(self).state_crc()
    }

    fn native_pixels(&mut self) -> &[u32] {
        state_mut(self).native_pixels()
    }

    fn last_error(&self) -> String {
        state(self).last_error().unwrap_or_default().to_owned()
    }

    fn take_last_error(&mut self) -> String {
        state_mut(self).take_last_error().unwrap_or_default()
    }

    fn stacked_sr_contains(&self, offset: usize) -> bool {
        #[cfg(feature = "trace_stacked_sr")]
        {
            state(self).stacked_sr_low_bytes.contains(offset)
        }
        #[cfg(not(feature = "trace_stacked_sr"))]
        {
            let _ = offset;
            false
        }
    }

    fn audio_render(&mut self, interleaved_stereo: &mut [i16], max_frames: usize) -> usize {
        state_mut(self).audio_render(interleaved_stereo, max_frames)
    }

    fn audio_render_ready(&mut self, interleaved_stereo: &mut [i16], max_frames: usize) -> usize {
        state_mut(self).audio_render_ready(interleaved_stereo, max_frames)
    }

    fn audio_sample_rate(&self) -> u32 {
        state(self).audio_sample_rate()
    }

    fn audio_performance_stats(&self) -> ffi::AudioStats {
        let stats = state(self).audio_performance_stats();
        ffi::AudioStats {
            commands: stats.commands,
            rendered_frames: stats.rendered_frames,
            voices_started: stats.voices_started,
            voices_active: stats.voices_active,
            render_ns: stats.render_ns,
        }
    }

    fn audio_finish_frame(&mut self) {
        MachineState::audio_finish_frame(state_mut(self));
    }

    fn audio_set_reset(&mut self, asserted: bool) {
        MachineState::audio_set_reset(state_mut(self), asserted);
    }

    fn enable_sprite_writers(&mut self) {
        state_mut(self).enable_sprite_writers();
    }

    fn sprite_writers(&self) -> &[u32] {
        state(self).installed_sprite_writers()
    }

    fn install_sprite_tracker(
        &mut self,
        writes: &[ffi::SpriteGroupWrite],
        resets: &[ffi::SpriteGroupReset],
        full_detail: bool,
    ) -> u64 {
        let writes: Vec<rg::SpriteGroupWrite> = writes
            .iter()
            .map(|write| rg::SpriteGroupWrite {
                pc: write.pc,
                base: write.base,
                lane: write.lane,
                group_class: write.group_class,
                shift: write.shift,
                x_offset: write.x_offset,
                y_offset: write.y_offset,
            })
            .collect();
        let resets: Vec<rg::SpriteGroupReset> = resets
            .iter()
            .map(|reset| rg::SpriteGroupReset {
                pc: reset.pc,
                base: reset.base,
                offset: reset.offset,
            })
            .collect();
        state_mut(self).install_sprite_tracker(&writes, &resets, full_detail)
    }

    fn clear_sprite_tracker(&mut self, token: u64) {
        state_mut(self).clear_sprite_tracker(token);
    }

    fn sprite_enable_commandw_full_detail(&mut self) {
        state_mut(self).enable_sprite_commandw_full_detail();
    }

    fn sprite_groups_active(&self) -> bool {
        state(self).sprite_groups_active()
    }

    fn sprite_slots(&self, out: &mut [ffi::SpriteGroupSlot]) {
        let Some(tracker) = state(self).sprites.as_ref() else {
            out.fill(ffi::SpriteGroupSlot::default());
            return;
        };
        for (dst, src) in out.iter_mut().zip(tracker.slots().iter()) {
            *dst = out_slot(*src);
        }
    }

    fn sprite_current_root(&self, key: u64) -> ffi::SpriteGroupSlot {
        state(self)
            .sprites
            .as_ref()
            .map_or_else(ffi::SpriteGroupSlot::default, |tracker| {
                out_slot(tracker.current_root(key, MachineRam::new(&state(self).ram.0)))
            })
    }

    fn sprite_tracker_addr(&mut self) -> usize {
        state_mut(self)
            .sprites
            .as_mut()
            .map_or(0, |tracker| (&raw mut *tracker) as usize)
    }

    fn sprite_count_ambiguity(&mut self) {
        if let Some(tracker) = state_mut(self).sprites.as_mut() {
            tracker.count_ambiguity();
        }
    }

    fn sprite_frame_end(&mut self) {
        if let Some(tracker) = state_mut(self).sprites.as_mut() {
            tracker.frame_end();
        }
    }

    fn sprite_reset(&mut self) {
        if let Some(tracker) = state_mut(self).sprites.as_mut() {
            tracker.reset();
        }
    }

    fn sprite_summary(&self) -> String {
        state(self).sprite_summary()
    }

    fn sprite_report(&self) -> String {
        state(self).sprite_report()
    }

    fn install_video(&mut self, video: ffi::VideoConfig, enhancements: usize) -> u64 {
        let enhancements: Option<Box<dyn f3rt_video::game::SpriteEnhancements>> =
            if enhancements == 0 {
                None
            } else {
                // SAFETY: the handle came from `release_render_enhancements` and is consumed once.
                let boxed =
                    unsafe { Box::from_raw(enhancements as *mut crate::video::RenderEnhancements) };
                Some(Box::new(boxed.into_inner()))
            };
        state_mut(self).install_game_video(video_config(&video), enhancements)
    }

    fn clear_video(&mut self, token: u64) {
        state_mut(self).clear_game_video(token);
    }

    fn reset_video(&mut self) {
        state_mut(self).reset_game_video();
    }

    fn render_frame_now(&mut self) {
        state_mut(self).render_frame_now();
    }

    fn game_video_addr(&mut self) -> usize {
        state_mut(self).game_video_handle()
    }

    fn set_snapshot_target(&mut self, target: usize) {
        let domain_ptr = crate::video::SceneSnapshot::into_domain_ptr(
            target as *mut crate::video::SceneSnapshot,
        );
        // SAFETY: `target` is either 0 or the pinned `rust_video::SceneSnapshot` of a C++
        // `SceneSnapshot` whose copy-assignment mutates in place and whose destructor detaches it.
        state_mut(self).snapshot_target = unsafe { rm::ffi::SnapshotSlot::from_raw(domain_ptr) };
    }

    fn set_video_probe(&mut self, callback: usize, userdata: usize) {
        state_mut(self).video_probe = if callback == 0 {
            None
        } else {
            // SAFETY: the C++ probe trampoline and its userdata outlive the installed video.
            Some(unsafe { rm::ffi::ProbeHook::from_usize(callback, userdata) })
        };
    }

    fn set_inspect_scanout(&mut self, callback: usize, userdata: usize) {
        state_mut(self).inspect_scanout = if callback == 0 {
            None
        } else {
            // SAFETY: the C++ trampoline and its userdata outlive the machine.
            Some(unsafe { rm::ffi::ScanoutHook::from_usize(callback, userdata) })
        };
    }
}

/// # Safety
/// `cpu` must satisfy the attached-CPU contract in `include/f3rt/cpu_abi.h`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn f3_read8(cpu: *mut F3Cpu, address: u32) -> u8 {
    unsafe { ca::read8_c(cpu, address) }
}

/// # Safety
/// `cpu` must satisfy the attached-CPU contract.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn f3_read16(cpu: *mut F3Cpu, address: u32) -> u16 {
    unsafe { ca::read16_c(cpu, address) }
}

/// # Safety
/// `cpu` must satisfy the attached-CPU contract.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn f3_read32(cpu: *mut F3Cpu, address: u32) -> u32 {
    unsafe { ca::read32_c(cpu, address) }
}

/// # Safety
/// `cpu` must satisfy the attached-CPU contract.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn f3_write8(cpu: *mut F3Cpu, address: u32, value: u8) {
    unsafe { ca::write8_c(cpu, address, value) }
}

/// # Safety
/// `cpu` must satisfy the attached-CPU contract.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn f3_write16(cpu: *mut F3Cpu, address: u32, value: u16) {
    unsafe { ca::write16_c(cpu, address, value) }
}

/// # Safety
/// `cpu` must satisfy the attached-CPU contract.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn f3_write32(cpu: *mut F3Cpu, address: u32, value: u32) {
    unsafe { ca::write32_c(cpu, address, value) }
}

/// # Safety
/// `cpu` must satisfy the attached-CPU contract.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn f3_ram(cpu: *mut F3Cpu, address: u32, size: u32) -> *mut u8 {
    unsafe { ca::ram_c(cpu, address, size) }
}

/// # Safety
/// `cpu` must satisfy the attached-CPU contract.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn f3_set_sr(cpu: *mut F3Cpu, sr: u16) {
    unsafe { ca::set_sr_c(cpu, sr) }
}

/// # Safety
/// `cpu` must satisfy the attached-CPU contract.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn f3_exception(cpu: *mut F3Cpu, vector: u32, return_pc: u32) {
    unsafe { ca::exception_c(cpu, vector, return_pc) }
}

/// # Safety
/// `cpu` must satisfy the attached-CPU contract.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn f3_reset_devices(cpu: *mut F3Cpu) {
    unsafe { ca::reset_devices_c(cpu) }
}

/// # Safety
/// `cpu` must satisfy the attached-CPU contract.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn f3_idle(cpu: *mut F3Cpu) {
    unsafe { ca::idle_c(cpu) }
}

/// # Safety
/// `cpu` must satisfy the attached-CPU contract.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn f3_boundary(cpu: *mut F3Cpu) -> i32 {
    unsafe { ca::boundary_c(cpu) }
}

/// # Safety
/// `cpu` must satisfy the attached-CPU contract.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn f3_validate_main_rom(cpu: *mut F3Cpu, size: usize, crc: u32) -> i32 {
    unsafe { ca::validate_main_rom_c(cpu, size, crc) }
}

/// # Safety
/// `cpu` must satisfy the attached-CPU contract; `blocks` must hold `count` entries whose
/// functions accept this machine's live CPU and never unwind.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn f3_register_blocks(
    cpu: *mut F3Cpu,
    blocks: *const F3Block,
    count: usize,
) -> i32 {
    unsafe { ca::register_blocks_c(cpu, blocks, count) }
}

/// # Safety
/// `cpu` must satisfy the attached-CPU contract; `ranges` must hold `count` entries whose
/// metadata and strings stay NUL-terminated for the CPU's lifetime.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn f3_register_exclusions(
    cpu: *mut F3Cpu,
    ranges: *const F3ExcludedRange,
    count: usize,
) -> i32 {
    unsafe { ca::register_exclusions_c(cpu, ranges, count) }
}

/// # Safety
/// `cpu` must satisfy the attached-CPU contract; `ranges` must hold `count` entries whose
/// `bytes` stay readable for `length` bytes for the CPU's lifetime.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn f3_register_ram_code(
    cpu: *mut F3Cpu,
    ranges: *const F3RamCodeRange,
    count: usize,
) -> i32 {
    unsafe { ca::register_ram_code_c(cpu, ranges, count) }
}

/// # Safety
/// `cpu` must satisfy the attached-CPU contract.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn f3_dispatch(cpu: *mut F3Cpu) -> i32 {
    unsafe { ca::dispatch_c(cpu) }
}

/// # Safety
/// `cpu` must satisfy the attached-CPU contract.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn f3_fallback(cpu: *mut F3Cpu) -> i32 {
    unsafe { ca::fallback_c(cpu) }
}

/// # Safety
/// `cpu` must satisfy the attached-CPU contract.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn f3_unit_enter(cpu: *mut F3Cpu, unit: u32) {
    unsafe { ca::unit_enter_c(cpu, unit) }
}

/// # Safety
/// `cpu` must satisfy the attached-CPU contract.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn f3_unit_exit(cpu: *mut F3Cpu, unit: u32) -> i32 {
    unsafe { ca::unit_exit_c(cpu, unit) }
}
