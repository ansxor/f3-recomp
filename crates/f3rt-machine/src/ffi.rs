//! Thin FFI seam: every raw pointer, C callback and zeroed heap allocation the host hands across
//! the ABI is wrapped here, so the machine and CPU modules stay safe Rust.

use std::ptr::NonNull;

use f3rt_video::game::scene_snapshot::SceneSnapshot;

use crate::cpu_abi::{self, F3Cpu};
use crate::machine::{AlignedRam, Machine, MachineState};

/// Zeroed, 8-byte-aligned work RAM on the heap.
pub fn boxed_zeroed_ram() -> Box<AlignedRam> {
    // SAFETY: `AlignedRam` is `#[repr(C, align(8))]` over `[u8; RAM_SIZE]`, whose all-zero bit
    // pattern is valid; `new_zeroed` allocates directly on the heap without a stack copy.
    unsafe { Box::<AlignedRam>::new_zeroed().assume_init() }
}

/// Separately heap-allocated `F3Cpu` owned by `MachineState`.
///
/// Storing `F3Cpu` behind a raw `NonNull` rather than inline or in a `Box` keeps its allocation
/// disjoint from `&mut MachineState` borrows taken by reentrant bus callbacks (`f3_read*`,
/// `f3_write*`) while generated C code holds `cpu: *mut F3Cpu`.
pub struct OwnedCpu(NonNull<F3Cpu>);

// SAFETY: `OwnedCpu` uniquely owns its heap-allocated `F3Cpu` and is never shared across threads.
unsafe impl Send for OwnedCpu {}

impl OwnedCpu {
    pub fn new() -> OwnedCpu {
        let raw = Box::into_raw(Box::new(F3Cpu::default()));
        // SAFETY: `Box::into_raw` never returns null.
        OwnedCpu(unsafe { NonNull::new_unchecked(raw) })
    }

    /// Raw pointer to the owned `F3Cpu` without creating an `&mut F3Cpu` retag.
    pub fn as_ptr(&self) -> *mut F3Cpu {
        self.0.as_ptr()
    }
}

impl Default for OwnedCpu {
    fn default() -> OwnedCpu {
        OwnedCpu::new()
    }
}

impl std::ops::Deref for OwnedCpu {
    type Target = F3Cpu;

    fn deref(&self) -> &F3Cpu {
        // SAFETY: uniquely owned for the lifetime of `MachineState`.
        unsafe { self.0.as_ref() }
    }
}

impl std::ops::DerefMut for OwnedCpu {
    fn deref_mut(&mut self) -> &mut F3Cpu {
        // SAFETY: uniquely owned for the lifetime of `MachineState`.
        unsafe { self.0.as_mut() }
    }
}

impl Drop for OwnedCpu {
    fn drop(&mut self) {
        // SAFETY: allocated by `Box::into_raw` in `OwnedCpu::new` and dropped once here.
        unsafe {
            drop(Box::from_raw(self.0.as_ptr()));
        }
    }
}

/// Pinned heap storage for [`MachineState`] behind a raw `NonNull` so reentrant C block execution
/// never holds a live `Box`/`&mut MachineState` borrow across generated-code callbacks.
pub(crate) struct OwnedMachineState(NonNull<MachineState>);

// SAFETY: `OwnedMachineState` uniquely owns its `MachineState` allocation.
unsafe impl Send for OwnedMachineState {}

impl OwnedMachineState {
    pub(crate) fn new(state: MachineState) -> OwnedMachineState {
        let raw = Box::into_raw(Box::new(state));
        // SAFETY: `Box::into_raw` never returns null.
        OwnedMachineState(unsafe { NonNull::new_unchecked(raw) })
    }

    pub(crate) fn as_ref(&self) -> &MachineState {
        // SAFETY: uniquely owned and no reentrant C block is live during normal Rust borrows.
        unsafe { self.0.as_ref() }
    }

    pub(crate) fn as_mut(&mut self) -> &mut MachineState {
        // SAFETY: uniquely owned and no reentrant C block is live during normal Rust borrows.
        unsafe { self.0.as_mut() }
    }

    pub(crate) fn dispatch(&mut self) -> i32 {
        // SAFETY: `self.0` is live, pinned, and exclusively accessible; `dispatch_raw` drops its
        // short `&mut MachineState` borrow before calling into generated C.
        unsafe { cpu_abi::dispatch_raw(self.0.as_ptr()) }
    }

    pub(crate) fn run_frame(&mut self) -> Result<bool, String> {
        // SAFETY: `self.0` is live, pinned, and exclusively accessible; `run_frame_raw` never
        // holds `&mut MachineState` across reentrant C execution.
        unsafe { cpu_abi::run_frame_raw(self.0.as_ptr()) }
    }
}

impl Drop for OwnedMachineState {
    fn drop(&mut self) {
        // SAFETY: allocated by `Box::into_raw` in `OwnedMachineState::new` and dropped once here.
        unsafe {
            drop(Box::from_raw(self.0.as_ptr()));
        }
    }
}

/// Pinned capture slot borrowed for the duration of a frame or state restore.
pub struct SnapshotSlot(NonNull<SceneSnapshot>);

impl SnapshotSlot {
    pub fn get(&self) -> &SceneSnapshot {
        // SAFETY: SnapshotCapture borrows this slot until it removes it from the machine.
        unsafe { self.0.as_ref() }
    }

    pub(crate) fn get_mut(&mut self) -> &mut SceneSnapshot {
        // SAFETY: SnapshotCapture holds the exclusive borrow while the slot is present.
        unsafe { self.0.as_mut() }
    }
}

struct SnapshotCapture<'a> {
    machine: &'a mut Machine,
    _target: std::marker::PhantomData<&'a mut SceneSnapshot>,
}

impl<'a> SnapshotCapture<'a> {
    fn new(machine: &'a mut Machine, target: &'a mut SceneSnapshot) -> Self {
        machine.snapshot_target = Some(SnapshotSlot(NonNull::from(target)));
        Self {
            machine,
            _target: std::marker::PhantomData,
        }
    }
}

impl Drop for SnapshotCapture<'_> {
    fn drop(&mut self) {
        self.machine.snapshot_target = None;
    }
}

impl Machine {
    pub fn run_frame_into(&mut self, target: Option<&mut SceneSnapshot>) -> Result<bool, String> {
        match target {
            Some(target) => SnapshotCapture::new(self, target).machine.run_frame(),
            None => self.run_frame(),
        }
    }

    pub fn load_state_into(
        &mut self,
        bytes: &[u8],
        target: Option<&mut SceneSnapshot>,
    ) -> Result<(), String> {
        match target {
            Some(target) => SnapshotCapture::new(self, target).machine.load_state(bytes),
            None => self.load_state(bytes),
        }
    }
}

/// `runtime/debug/profile.cpp`: record a cold main/sound region hit without unwinding across FFI,
/// returning the formatted diagnostic message so Rust can halt and surface it cleanly.
#[cfg(feature = "profile_slim")]
pub fn profile_cold_record(region: u32, crc: u32, address: u32) -> String {
    unsafe extern "C" {
        fn f3_profile_cold_record(
            region: u32,
            crc: u32,
            address: u32,
            message: *mut std::ffi::c_char,
            capacity: usize,
        ) -> usize;
    }
    let mut buf = [0u8; 384];
    // SAFETY: `f3_profile_cold_record` is `noexcept` and writes at most `buf.len() - 1` bytes plus
    // a trailing NUL byte into `buf`.
    let written = unsafe {
        f3_profile_cold_record(
            region,
            crc,
            address,
            buf.as_mut_ptr().cast::<std::ffi::c_char>(),
            buf.len(),
        )
    };
    let len = written.min(buf.len() - 1);
    String::from_utf8_lossy(&buf[..len]).into_owned()
}
