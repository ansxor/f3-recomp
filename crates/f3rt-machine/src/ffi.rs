//! Thin FFI seam: every raw pointer, C callback and zeroed heap allocation the host hands across
//! the ABI is wrapped here, so the machine and CPU modules stay safe Rust.

use std::ffi::c_void;

use f3rt_video::game::VideoStage;
use f3rt_video::game::scene_snapshot::SceneSnapshot;

use crate::machine::AlignedRam;

/// Zeroed, 8-byte-aligned work RAM on the heap.
pub fn boxed_zeroed_ram() -> Box<AlignedRam> {
    // SAFETY: `AlignedRam` is `#[repr(C, align(8))]` over `[u8; RAM_SIZE]`, whose all-zero bit
    // pattern is valid; `new_zeroed` allocates directly on the heap without a stack copy.
    unsafe { Box::<AlignedRam>::new_zeroed().assume_init() }
}

/// Tool-only scanout at VBSTART, when no `GameVideo` is installed. C++ installs a trampoline so
/// the host callback stays its `std::function`, never an opaque trait object across the ABI.
pub struct ScanoutHook {
    function: unsafe extern "C" fn(*mut c_void, *mut u32, usize),
    userdata: *mut c_void,
}

impl ScanoutHook {
    /// # Safety
    /// `callback` must be a `void (*)(void *, uint32_t *, size_t)` trampoline and `userdata` must
    /// be its argument; both must outlive the hook.
    pub unsafe fn from_usize(callback: usize, userdata: usize) -> ScanoutHook {
        ScanoutHook {
            // SAFETY: the caller guarantees the trampoline's signature.
            function: unsafe {
                std::mem::transmute::<usize, unsafe extern "C" fn(*mut c_void, *mut u32, usize)>(
                    callback,
                )
            },
            userdata: userdata as *mut c_void,
        }
    }

    pub fn call(&mut self, pixels: &mut [u32]) {
        // SAFETY: the trampoline and its userdata outlive the machine that holds the hook.
        unsafe { (self.function)(self.userdata, pixels.as_mut_ptr(), pixels.len()) };
    }
}

/// Pipeline-stage observer installed by the C++ `VideoProbe`.
pub struct ProbeHook {
    function: unsafe extern "C" fn(*mut c_void, u8),
    userdata: *mut c_void,
}

impl ProbeHook {
    /// # Safety
    /// `callback` must be a `void (*)(void *, uint8_t)` trampoline and `userdata` must be its
    /// argument; both must outlive the hook.
    pub unsafe fn from_usize(callback: usize, userdata: usize) -> ProbeHook {
        ProbeHook {
            // SAFETY: the caller guarantees the trampoline's signature.
            function: unsafe {
                std::mem::transmute::<usize, unsafe extern "C" fn(*mut c_void, u8)>(callback)
            },
            userdata: userdata as *mut c_void,
        }
    }

    pub fn call(&mut self, stage: VideoStage) {
        // SAFETY: the trampoline and its userdata outlive the installed game video.
        unsafe { (self.function)(self.userdata, stage as u8) };
    }
}

/// External `SceneSnapshot` capture slot installed by the C++ `GameVideo::set_snapshot_target`.
pub struct SnapshotSlot(*mut SceneSnapshot);

impl SnapshotSlot {
    /// `None` for the null slot that selects the game video's internal snapshot.
    pub fn from_usize(target: usize) -> Option<SnapshotSlot> {
        (target != 0).then_some(SnapshotSlot(target as *mut SceneSnapshot))
    }

    pub fn get(&self) -> Option<&SceneSnapshot> {
        // SAFETY: the C++ slot outlives every machine call until it is replaced or cleared.
        unsafe { self.0.as_ref() }
    }

    pub fn get_mut(&mut self) -> Option<&mut SceneSnapshot> {
        // SAFETY: the host installs the slot exclusively; the machine borrows it for one call.
        unsafe { self.0.as_mut() }
    }
}

/// `runtime/debug/profile.cpp`: record a cold main/sound region hit, then abort.
#[cfg(feature = "profile_slim")]
pub fn profile_cold_abort(region: u32, crc: u32, address: u32) {
    unsafe extern "C" {
        fn f3_profile_cold_abort(region: u32, crc: u32, address: u32);
    }
    // SAFETY: the profile collector is linked into every build that turns this feature on, and it
    // never returns.
    unsafe { f3_profile_cold_abort(region, crc, address) };
}
