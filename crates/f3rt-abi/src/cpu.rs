use f3rt_machine::cpu_abi::{self as ca, F3Block, F3Cpu, F3ExcludedRange, F3RamCodeRange};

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
