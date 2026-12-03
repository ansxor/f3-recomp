//! `include/f3rt/cpu_abi.h` and `runtime/cpu_abi.cpp`: the generated-code ABI.
//!
//! `F3Cpu` is `struct f3_cpu` field for field, and the entry points have the C signatures the
//! generated blocks call. Nothing here carries `#[unsafe(no_mangle)]`: `crates/f3rt-abi` owns the
//! exported symbols (Wave 3), and this crate builds alongside the C++ runtime until then.
//!
//! # Attached-CPU contract
//! A non-null CPU must be live and exclusively accessible for the call. Its runtime must be
//! null (a sandbox) or point to the same exclusively accessible machine that owns the CPU.
//! Rust callers obtain both pointers together with `MachineState::cpu_ptr`, then call the
//! ABI without intervening machine borrows. Native code must not retain these pointers.

use std::ffi::{CStr, c_char, c_void};
use std::mem::offset_of;
use std::ptr;
use std::slice;

use crate::machine::{DispatchStep, ExcludedRange, MachineState, RamCode};
use crate::memory_map::{RAM_BASE, RAM_END, RAM_MIRROR_MASK};

/// Condition code operations for lazy evaluation.
pub const F3_CC_OP_NONE: u8 = 0;
pub const F3_CC_OP_LOGIC: u8 = 1;
pub const F3_CC_OP_ADD: u8 = 2;
pub const F3_CC_OP_SUB: u8 = 3;
pub const F3_CC_OP_CMP: u8 = 4;

/// CCR flag bits in `sr`.
pub const F3_CCR_C: u16 = 0x01;
pub const F3_CCR_V: u16 = 0x02;
pub const F3_CCR_Z: u16 = 0x04;
pub const F3_CCR_N: u16 = 0x08;
pub const F3_CCR_X: u16 = 0x10;

/// `struct f3_cpu`.
///
/// `a[7]` is the active stack. `usp`/`ssp`/`msp` store the inactive user/interrupt/master stacks.
/// All addresses and registers are host integers; bus accesses are big-endian. `cc_*` is part of
/// CPU state; any code outside generated blocks that reads CCR bits of `sr` must call
/// [`f3_cc_flush`] first. `steps` counts completed instructions.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct F3Cpu {
    pub d: [u32; 8],
    pub a: [u32; 8],
    pub pc: u32,
    pub usp: u32,
    pub ssp: u32,
    pub msp: u32,
    pub vbr: u32,
    pub sfc: u32,
    pub dfc: u32,
    pub cacr: u32,
    pub caar: u32,
    pub sr: u16,
    pub stopped: u8,
    pub halted: u8,
    pub cc_src: u32,
    pub cc_dst: u32,
    pub cc_result: u32,
    pub cc_op: u8,
    pub cc_width: u8,
    pub cc_mask: u8,
    pub cc_pad: u8,
    pub steps: u64,
    /// Step count at which native code must return to the dispatcher. Zero forces a boundary
    /// recheck. Native blocks yield between instructions when due.
    pub dispatch_deadline: u64,
    pub runtime: *mut c_void,
    /// Direct memory windows for generated main-CPU code. A null pointer or zero size sends every
    /// access through the bus callbacks, as for replay sandboxes and synthetic test CPUs.
    /// `ram`: 128 KiB main work RAM, 4-byte aligned, mirrored across 0x400000..0x43ffff.
    /// `ram_writer`: last-writer pc per RAM halfword (offset >> 1), or null.
    /// `rom`: program ROM, readable below `rom_size`.
    pub ram: *mut u8,
    pub ram_writer: *mut u32,
    pub rom: *const u8,
    pub rom_size: u32,
}

impl Default for F3Cpu {
    fn default() -> F3Cpu {
        F3Cpu {
            d: [0; 8],
            a: [0; 8],
            pc: 0,
            usp: 0,
            ssp: 0,
            msp: 0,
            vbr: 0,
            sfc: 0,
            dfc: 0,
            cacr: 0,
            caar: 0,
            sr: 0,
            stopped: 0,
            halted: 0,
            cc_src: 0,
            cc_dst: 0,
            cc_result: 0,
            cc_op: 0,
            cc_width: 0,
            cc_mask: 0,
            cc_pad: 0,
            steps: 0,
            dispatch_deadline: 0,
            runtime: ptr::null_mut(),
            ram: ptr::null_mut(),
            ram_writer: ptr::null_mut(),
            rom: ptr::null(),
            rom_size: 0,
        }
    }
}

// Pinned layout: `f3_cpu` is handed to generated C++ code, so the offsets are contract.
const _: () = assert!(offset_of!(F3Cpu, pc) == 64);
const _: () = assert!(offset_of!(F3Cpu, usp) == 68);
const _: () = assert!(offset_of!(F3Cpu, ssp) == 72);
const _: () = assert!(offset_of!(F3Cpu, msp) == 76);
const _: () = assert!(offset_of!(F3Cpu, vbr) == 80);
const _: () = assert!(offset_of!(F3Cpu, sfc) == 84);
const _: () = assert!(offset_of!(F3Cpu, dfc) == 88);
const _: () = assert!(offset_of!(F3Cpu, cacr) == 92);
const _: () = assert!(offset_of!(F3Cpu, caar) == 96);
const _: () = assert!(offset_of!(F3Cpu, sr) == 100);
const _: () = assert!(offset_of!(F3Cpu, stopped) == 102);
const _: () = assert!(offset_of!(F3Cpu, halted) == 103);
const _: () = assert!(offset_of!(F3Cpu, cc_src) == 104);
const _: () = assert!(offset_of!(F3Cpu, cc_dst) == 108);
const _: () = assert!(offset_of!(F3Cpu, cc_result) == 112);
const _: () = assert!(offset_of!(F3Cpu, cc_op) == 116);
const _: () = assert!(offset_of!(F3Cpu, cc_width) == 117);
const _: () = assert!(offset_of!(F3Cpu, cc_mask) == 118);
const _: () = assert!(offset_of!(F3Cpu, cc_pad) == 119);
const _: () = assert!(offset_of!(F3Cpu, steps) == 120);
const _: () = assert!(offset_of!(F3Cpu, dispatch_deadline) == 128);
#[cfg(target_pointer_width = "64")]
const _: () = {
    assert!(size_of::<F3Cpu>() == 176);
    assert!(offset_of!(F3Cpu, runtime) == 136);
    assert!(offset_of!(F3Cpu, ram) == 144);
    assert!(offset_of!(F3Cpu, ram_writer) == 152);
    assert!(offset_of!(F3Cpu, rom) == 160);
    assert!(offset_of!(F3Cpu, rom_size) == 168);
};

pub type F3BlockFn = unsafe extern "C" fn(*mut F3Cpu);

/// `struct f3_block`: one native entry point.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct F3Block {
    pub address: u32,
    pub execute: Option<F3BlockFn>,
}

#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<F3Block>() == 16);

/// `struct f3_excluded_range`. Immutable instruction-start exclusions; `end` is exclusive. ROM data
/// reads remain legal. Metadata and strings must outlive the CPU.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct F3ExcludedRange {
    pub start: u32,
    pub end: u32,
    pub reason: *const c_char,
    pub evidence: *const c_char,
}

/// `struct f3_ram_code_range`: immutable expected bytes for translated RAM code.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct F3RamCodeRange {
    pub destination: u32,
    pub length: u32,
    pub bytes: *const u8,
}

const _: () = assert!(size_of::<F3ExcludedRange>() == 2 * size_of::<usize>() + 8);
const _: () = assert!(size_of::<F3RamCodeRange>() == size_of::<usize>() + 8);

#[derive(Clone, Copy, PartialEq, Eq)]
enum StackSlot {
    Usp,
    Ssp,
    Msp,
}

fn stack_slot(sr: u16) -> StackSlot {
    if sr & 0x2000 == 0 {
        StackSlot::Usp
    } else if sr & 0x1000 != 0 {
        StackSlot::Msp
    } else {
        StackSlot::Ssp
    }
}

fn stack_get(cpu: &F3Cpu, slot: StackSlot) -> u32 {
    match slot {
        StackSlot::Usp => cpu.usp,
        StackSlot::Ssp => cpu.ssp,
        StackSlot::Msp => cpu.msp,
    }
}

fn stack_set(cpu: &mut F3Cpu, slot: StackSlot, value: u32) {
    match slot {
        StackSlot::Usp => cpu.usp = value,
        StackSlot::Ssp => cpu.ssp = value,
        StackSlot::Msp => cpu.msp = value,
    }
}

/// Materialize pending condition codes into canonical `cpu.sr`.
pub fn f3_cc_flush(cpu: &mut F3Cpu) {
    let op = cpu.cc_op;
    if op == F3_CC_OP_NONE {
        return;
    }
    let res = cpu.cc_result;
    let width = cpu.cc_width;
    let mask: u32 = match width {
        1 => 0xff,
        2 => 0xffff,
        _ => 0xffff_ffff,
    };
    let sign: u32 = match width {
        1 => 0x80,
        2 => 0x8000,
        _ => 0x8000_0000,
    };
    let mut ccr: u16 = 0;

    match op {
        F3_CC_OP_LOGIC => {
            ccr = cpu.sr & F3_CCR_X; // X preserved
            if res & mask == 0 {
                ccr |= F3_CCR_Z;
            }
            if res & sign != 0 {
                ccr |= F3_CCR_N;
            }
            // V = 0, C = 0
        }
        F3_CC_OP_ADD => {
            let src = cpu.cc_src;
            let dst = cpu.cc_dst;
            let c = (res & mask) < (src & mask);
            let v = ((src ^ res) & (dst ^ res) & sign) != 0;
            let z = (res & mask) == 0;
            let n = (res & sign) != 0;
            if c {
                ccr |= F3_CCR_X | F3_CCR_C;
            }
            if n {
                ccr |= F3_CCR_N;
            }
            if z {
                ccr |= F3_CCR_Z;
            }
            if v {
                ccr |= F3_CCR_V;
            }
        }
        F3_CC_OP_SUB => {
            let src = cpu.cc_src;
            let dst = cpu.cc_dst;
            let c = (dst & mask) < (src & mask);
            let v = ((dst ^ src) & (dst ^ res) & sign) != 0;
            let z = (res & mask) == 0;
            let n = (res & sign) != 0;
            if c {
                ccr |= F3_CCR_X | F3_CCR_C;
            }
            if n {
                ccr |= F3_CCR_N;
            }
            if z {
                ccr |= F3_CCR_Z;
            }
            if v {
                ccr |= F3_CCR_V;
            }
        }
        F3_CC_OP_CMP => {
            let src = cpu.cc_src;
            let dst = cpu.cc_dst;
            ccr = cpu.sr & F3_CCR_X; // X preserved
            let c = (dst & mask) < (src & mask);
            let v = ((dst ^ src) & (dst ^ res) & sign) != 0;
            let z = (res & mask) == 0;
            let n = (res & sign) != 0;
            if c {
                ccr |= F3_CCR_C;
            }
            if n {
                ccr |= F3_CCR_N;
            }
            if z {
                ccr |= F3_CCR_Z;
            }
            if v {
                ccr |= F3_CCR_V;
            }
        }
        _ => {}
    }

    cpu.sr = (cpu.sr & !0x1f) | ccr;
    cpu.cc_op = F3_CC_OP_NONE;
}

/// `f3_set_sr`: writable status bits only, with the inactive stack bank swap.
pub fn f3_set_sr(cpu: &mut F3Cpu, sr: u16) {
    let sr = sr & 0xf71f; // 68EC020 writable status bits.
    if (sr & 0x0700) < (cpu.sr & 0x0700) {
        cpu.dispatch_deadline = 0;
    }
    let old_slot = stack_slot(cpu.sr);
    let new_slot = stack_slot(sr);
    if old_slot != new_slot {
        let old_value = cpu.a[7];
        let new_value = stack_get(cpu, new_slot);
        stack_set(cpu, old_slot, old_value);
        cpu.a[7] = new_value;
    }
    cpu.sr = sr;
    cpu.cc_op = F3_CC_OP_NONE;
}

/// # Safety
/// `cpu` must be valid and exclusively accessible for the call.
pub unsafe fn cc_flush_c(cpu: *mut F3Cpu) {
    unsafe { f3_cc_flush(&mut *cpu) };
}

/// # Safety
/// `cpu` must be valid and exclusively accessible for the call.
pub unsafe fn set_sr_c(cpu: *mut F3Cpu, sr: u16) {
    unsafe { f3_set_sr(&mut *cpu, sr) };
}

/// Point the generated code's direct memory windows at `machine` and attach it to the CPU.
pub fn bind_cpu_windows(machine: &mut MachineState) {
    let runtime = (machine as *mut MachineState).cast();
    let ram_ptr = if cfg!(feature = "trace_stacked_sr") {
        // Route generated RAM writes through Machine so overwrites retire SR marks.
        ptr::null_mut()
    } else {
        machine.ram.as_mut_ptr()
    };
    let rom_ptr = machine.roms.main.as_ptr();
    let rom_size = machine.roms.main.len() as u32;
    let cpu = machine.cpu.as_ptr();
    // SAFETY: `machine` is exclusively borrowed and `cpu` is its uniquely owned `F3Cpu`.
    unsafe {
        (*cpu).ram = ram_ptr;
        (*cpu).rom = rom_ptr;
        (*cpu).rom_size = rom_size;
        (*cpu).ram_writer = ptr::null_mut();
        (*cpu).runtime = runtime;
    }
}

/// The CPU pointer generated code and the C ABI see, preserving caller-configured windows
/// (including `ram_writer` or deliberately disabled direct windows).
pub fn cpu_ptr(machine: &mut MachineState) -> *mut F3Cpu {
    let address = machine as *mut MachineState;
    let cpu = machine.cpu.as_ptr();
    // SAFETY: `cpu` is uniquely owned by `machine`, which is exclusively borrowed here.
    unsafe {
        (*cpu).runtime = address.cast();
    }
    cpu
}

/// Dispatch one block without holding an `&mut MachineState` borrow across the reentrant C call.
///
/// # Safety
/// `machine` must point to a live, pinned, exclusively accessible `MachineState`.
pub(crate) unsafe fn dispatch_raw(machine: *mut MachineState) -> i32 {
    let step = {
        // SAFETY: no other borrow of `machine` is live here; this borrow ends before `execute`.
        let m = unsafe { &mut *machine };
        m.prepare_dispatch()
    };
    match step {
        DispatchStep::Done(result) => result,
        DispatchStep::Execute(execute) => {
            // SAFETY: `OwnedCpu` lives in its own heap allocation disjoint from `MachineState`,
            // and no `&mut MachineState` is live while `execute` runs and makes reentrant C ABI
            // callbacks through `(*cpu).runtime`.
            unsafe {
                let cpu = (*machine).cpu.as_ptr();
                (*cpu).runtime = machine.cast();
                execute(cpu);
                i32::from((*cpu).halted == 0)
            }
        }
    }
}

/// Run until the next frame boundary without holding `&mut MachineState` across reentrant C blocks.
///
/// # Safety
/// `machine` must point to a live, pinned, exclusively accessible `MachineState`.
pub(crate) unsafe fn run_frame_raw(machine: *mut MachineState) -> Result<bool, String> {
    let (target, mut running) = {
        // SAFETY: exclusive short borrow of `machine`.
        let m = unsafe { &mut *machine };
        (m.frame.wrapping_add(1), m.cpu.halted == 0)
    };
    loop {
        let should_step = {
            // SAFETY: exclusive short borrow of `machine`.
            let m = unsafe { &*machine };
            m.frame < target && running && m.last_error().is_none()
        };
        if !should_step {
            break;
        }
        // SAFETY: no borrow of `machine` is live across `dispatch_raw`.
        running = unsafe { dispatch_raw(machine) } != 0;
    }
    // SAFETY: exclusive short borrow of `machine` after all C execution returned.
    let m = unsafe { &mut *machine };
    if let Some(error) = m.take_last_error() {
        return Err(error);
    }
    m.audio_finish_frame();
    Ok(running)
}

/// The `Machine` a CPU is bound to, or `None` for a null pointer / replay sandbox.
///
/// # Safety
/// A non-null `cpu` must point to a live `F3Cpu`. A non-null `runtime` must refer to its
/// exclusively accessible `MachineState` for the duration of the call.
unsafe fn machine_of<'a>(cpu: *mut F3Cpu) -> Option<&'a mut MachineState> {
    if cpu.is_null() {
        return None;
    }
    let runtime = unsafe { (*cpu).runtime }.cast::<MachineState>();
    if runtime.is_null() {
        None
    } else {
        Some(unsafe { &mut *runtime })
    }
}

/// # Safety
/// `cpu` must satisfy the module's attached-CPU contract.
pub unsafe fn read8_c(cpu: *mut F3Cpu, address: u32) -> u8 {
    match unsafe { machine_of(cpu) } {
        Some(machine) => machine.read8(address),
        None => 0xff,
    }
}

/// # Safety
/// `cpu` must satisfy the module's attached-CPU contract.
pub unsafe fn read16_c(cpu: *mut F3Cpu, address: u32) -> u16 {
    match unsafe { machine_of(cpu) } {
        Some(machine) => machine.read16(address),
        None => 0xffff,
    }
}

/// # Safety
/// `cpu` must satisfy the module's attached-CPU contract.
pub unsafe fn read32_c(cpu: *mut F3Cpu, address: u32) -> u32 {
    match unsafe { machine_of(cpu) } {
        Some(machine) => machine.read32(address),
        None => 0xffff_ffff,
    }
}

/// # Safety
/// `cpu` must satisfy the module's attached-CPU contract.
pub unsafe fn write8_c(cpu: *mut F3Cpu, address: u32, value: u8) {
    if let Some(machine) = unsafe { machine_of(cpu) } {
        machine.write8(address, value);
    }
}

/// # Safety
/// `cpu` must satisfy the module's attached-CPU contract.
pub unsafe fn write16_c(cpu: *mut F3Cpu, address: u32, value: u16) {
    if let Some(machine) = unsafe { machine_of(cpu) } {
        machine.write16(address, value);
    }
}

/// # Safety
/// `cpu` must satisfy the module's attached-CPU contract.
pub unsafe fn write32_c(cpu: *mut F3Cpu, address: u32, value: u32) {
    if let Some(machine) = unsafe { machine_of(cpu) } {
        machine.write32(address, value);
    }
}

/// `f3_ram`: direct work-RAM window for idle-loop fast-forward.
///
/// # Safety
/// `cpu` must satisfy the module's attached-CPU contract.
pub unsafe fn ram_c(cpu: *mut F3Cpu, address: u32, size: u32) -> *mut u8 {
    let Some(machine) = (unsafe { machine_of(cpu) }) else {
        return ptr::null_mut();
    };
    let address = address & 0x00ff_ffff;
    if address.wrapping_sub(RAM_BASE) >= RAM_END - RAM_BASE {
        return ptr::null_mut();
    }
    let offset = (address & RAM_MIRROR_MASK) as usize;
    if size as usize <= machine.ram.len() && offset <= machine.ram.len() - size as usize {
        unsafe { machine.ram.as_mut_ptr().add(offset) }
    } else {
        ptr::null_mut()
    }
}

/// # Safety
/// `cpu` must satisfy the module's attached-CPU contract.
pub unsafe fn exception_c(cpu: *mut F3Cpu, vector: u32, return_pc: u32) {
    if let Some(machine) = unsafe { machine_of(cpu) } {
        machine.raise_exception(vector, return_pc);
    }
}

/// # Safety
/// `cpu` must satisfy the module's attached-CPU contract.
pub unsafe fn reset_devices_c(cpu: *mut F3Cpu) {
    if let Some(machine) = unsafe { machine_of(cpu) } {
        machine.reset_devices();
    }
}

/// # Safety
/// `cpu` must satisfy the module's attached-CPU contract.
pub unsafe fn idle_c(cpu: *mut F3Cpu) {
    if let Some(machine) = unsafe { machine_of(cpu) } {
        machine.idle();
    }
}

/// # Safety
/// `cpu` must satisfy the module's attached-CPU contract.
pub unsafe fn boundary_c(cpu: *mut F3Cpu) -> i32 {
    match unsafe { machine_of(cpu) } {
        Some(machine) => machine.boundary(),
        None => 0,
    }
}

/// # Safety
/// `cpu` must satisfy the module's attached-CPU contract.
pub unsafe fn validate_main_rom_c(cpu: *mut F3Cpu, size: usize, crc: u32) -> i32 {
    match unsafe { machine_of(cpu) } {
        Some(machine) => i32::from(machine.validate_main_rom(size, crc)),
        None => 0,
    }
}

/// # Safety
/// `cpu` must satisfy the module's attached-CPU contract. A non-null `blocks` must have `count`
/// readable entries. Registered functions must accept this machine's live CPU, may call these
/// ABI routines, and must not retain pointers or unwind.
pub unsafe fn register_blocks_c(cpu: *mut F3Cpu, blocks: *const F3Block, count: usize) -> i32 {
    let Some(machine) = (unsafe { machine_of(cpu) }) else {
        return 0;
    };
    if count != 0 && blocks.is_null() {
        return 0;
    }
    let blocks = if count == 0 {
        &[][..]
    } else {
        unsafe { slice::from_raw_parts(blocks, count) }
    };
    i32::from(machine.register_blocks(blocks))
}

/// # Safety
/// `cpu` must satisfy the module's attached-CPU contract; `count` ranges at `ranges` must be valid, or
/// `count` is zero. `reason`/`evidence` must be NUL-terminated strings that outlive the CPU.
pub unsafe fn register_exclusions_c(
    cpu: *mut F3Cpu,
    ranges: *const F3ExcludedRange,
    count: usize,
) -> i32 {
    let Some(machine) = (unsafe { machine_of(cpu) }) else {
        return 0;
    };
    if count != 0 && ranges.is_null() {
        return 0;
    }
    let ranges = if count == 0 {
        &[][..]
    } else {
        unsafe { slice::from_raw_parts(ranges, count) }
    };
    let mut parsed = Vec::with_capacity(ranges.len());
    for range in ranges {
        let (Some(reason), Some(evidence)) = (unsafe { c_string(range.reason) }, unsafe {
            c_string(range.evidence)
        }) else {
            return 0;
        };
        if reason.is_empty() || evidence.is_empty() {
            return 0;
        }
        parsed.push(ExcludedRange {
            start: range.start,
            end: range.end,
            reason,
            evidence,
        });
    }
    i32::from(machine.set_exclusions(parsed))
}

/// # Safety
/// `cpu` must satisfy the module's attached-CPU contract; `count` ranges at `ranges` must be valid, or
/// `count` is zero; each `bytes` must point to its `length` readable bytes for the CPU lifetime.
pub unsafe fn register_ram_code_c(
    cpu: *mut F3Cpu,
    ranges: *const F3RamCodeRange,
    count: usize,
) -> i32 {
    let Some(machine) = (unsafe { machine_of(cpu) }) else {
        return 0;
    };
    if count != 0 && ranges.is_null() {
        return 0;
    }
    let ranges = if count == 0 {
        &[][..]
    } else {
        unsafe { slice::from_raw_parts(ranges, count) }
    };
    let mut parsed = Vec::with_capacity(ranges.len());
    for range in ranges {
        if range.bytes.is_null() || range.length == 0 {
            return 0;
        }
        let bytes = unsafe { slice::from_raw_parts(range.bytes, range.length as usize) }.to_vec();
        parsed.push(RamCode {
            destination: range.destination,
            bytes,
        });
    }
    i32::from(machine.set_ram_code(parsed))
}

/// # Safety
/// `cpu` must satisfy the module's attached-CPU contract.
pub unsafe fn dispatch_c(cpu: *mut F3Cpu) -> i32 {
    if cpu.is_null() {
        return 0;
    }
    // SAFETY: caller guarantees `cpu` is live and its `runtime` is null or its live machine.
    let runtime = unsafe { (*cpu).runtime }.cast::<MachineState>();
    if runtime.is_null() {
        return 0;
    }
    unsafe { dispatch_raw(runtime) }
}

/// # Safety
/// `cpu` must satisfy the module's attached-CPU contract.
pub unsafe fn fallback_c(cpu: *mut F3Cpu) -> i32 {
    match unsafe { machine_of(cpu) } {
        Some(machine) => machine.fallback(),
        None => 0,
    }
}

/// # Safety
/// `cpu` must satisfy the module's attached-CPU contract.
pub unsafe fn unit_enter_c(_cpu: *mut F3Cpu, _unit: u32) {}

/// # Safety
/// `cpu` must satisfy the module's attached-CPU contract.
pub unsafe fn unit_exit_c(_cpu: *mut F3Cpu, _unit: u32) -> i32 {
    0
}

/// `CStr` -> owned `String` for exclusion metadata.
///
/// # Safety
/// A non-null `text` must be NUL-terminated.
pub(crate) unsafe fn c_string(text: *const c_char) -> Option<String> {
    if text.is_null() {
        return None;
    }
    Some(
        unsafe { CStr::from_ptr(text) }
            .to_string_lossy()
            .into_owned(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lazy_flags_materialize() {
        let mut cpu = F3Cpu {
            sr: 0x2710,
            cc_op: F3_CC_OP_ADD,
            cc_src: 0xffff_ffff,
            cc_dst: 2,
            cc_result: 1,
            cc_width: 4,
            ..F3Cpu::default()
        };
        f3_cc_flush(&mut cpu);
        // -1 + 2 produces unsigned carry, not signed overflow.
        assert_eq!(cpu.sr & 0x1f, F3_CCR_X | F3_CCR_C);
        assert_eq!(cpu.cc_op, F3_CC_OP_NONE);
    }

    #[test]
    fn set_sr_switches_stack_banks() {
        let mut cpu = F3Cpu {
            usp: 0x1000,
            ssp: 0x2000,
            msp: 0x3000,
            a: [0; 8],
            sr: 0x2700,
            ..F3Cpu::default()
        };
        cpu.a[7] = 0x2000;
        f3_set_sr(&mut cpu, 0); // supervisor -> user
        assert_eq!(cpu.a[7], 0x1000);
        assert_eq!(cpu.ssp, 0x2000);
        assert_eq!(cpu.sr, 0);
        f3_set_sr(&mut cpu, 0x3000); // -> master
        assert_eq!(cpu.a[7], 0x3000);
        assert_eq!(cpu.usp, 0x1000);
    }
}
