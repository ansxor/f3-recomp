use std::cell::RefCell;

use f3rt_audio::bytes::{
    read_be16_at, read_be32_at, read_be64_at, s16, write_be16_at, write_be32_at,
};
use f3rt_machine::cpu_abi::{F3Block, F3Cpu, F3ExcludedRange, F3RamCodeRange};
use f3rt_machine::machine::{
    FRAME_PIXELS, IRQ3_DELAY, MAIN_CLOCK, Machine, PIXEL_CLOCK, SLICE_STEPS,
};
use f3rt_machine::memory_map::{
    COIN_BANK0, CONTROL_BASE, EEPROM_PINS, GRAPHICS_BASE, GRAPHICS_END, PALETTE_END, RAM_BASE,
    RAM_END, RAM_PHYSICAL_END, ROM_END, SHARED_BASE, SHARED_END, SOUND_RAM_HIGH_END,
    SOUND_RESET_ASSERT, SOUND_RESET_RELEASE, TIMER_CONTROL, WATCHDOG,
};

const NATIVE_SPARSE_0: u32 = 0x100;
const NATIVE_SPARSE_1: u32 = 0x104;
const NATIVE_SPARSE_2: u32 = 0xffe;
const NATIVE_SPARSE_3: u32 = 0x1000;
const NATIVE_SPARSE_4: u32 = 0x1ffffe;
const NATIVE_SPARSE_5: u32 = 0x200000;
const NATIVE_ALIAS_OF_0: u32 = 0xff000100;
const NATIVE_ODD_PC: u32 = 0x101;
const DENSE_0: u32 = 0x200;
const DENSE_1: u32 = 0x202;
const DENSE_2: u32 = 0x204;
const DENSE_PAGE_PRE: u32 = 0x1fe;
const DENSE_ODD_PC: u32 = 0x201;
const DENSE_PAGE_POST: u32 = 0x206;
const NATIVE_MISS_BETWEEN_0_AND_1: u32 = 0x102;
const NATIVE_MISS_BEFORE_SPARSE_2: u32 = 0xffc;
const NATIVE_MISS_AFTER_SPARSE_3: u32 = 0x1002;
const NATIVE_MISS_HIGH_PAGE: u32 = 0x1100;
const NATIVE_MISS_BEFORE_SPARSE_4: u32 = 0x1ffffc;
const NATIVE_MISS_PCS: [u32; 8] = [
    NATIVE_ODD_PC,
    NATIVE_MISS_BETWEEN_0_AND_1,
    NATIVE_MISS_BEFORE_SPARSE_2,
    NATIVE_MISS_AFTER_SPARSE_3,
    NATIVE_MISS_HIGH_PAGE,
    NATIVE_MISS_BEFORE_SPARSE_4,
    NATIVE_SPARSE_5,
    NATIVE_ALIAS_OF_0,
];
const WIDE_BUS_BOUNDARIES: [u32; 17] = [
    0,
    ROM_END,
    RAM_BASE,
    RAM_PHYSICAL_END,
    RAM_END,
    PALETTE_END,
    COIN_BANK0,
    EEPROM_PINS,
    TIMER_CONTROL,
    GRAPHICS_BASE,
    GRAPHICS_END,
    CONTROL_BASE,
    SHARED_BASE,
    SHARED_END,
    SOUND_RESET_RELEASE,
    SOUND_RESET_ASSERT,
    SOUND_RAM_HIGH_END,
];
const BUS_ALIAS_HIGH: u32 = 0x5a00_0000;
const ROM_PROBE_OFFSET: usize = 0x104;
const TEST_RESET_PC: u32 = 0x100;
const WORK_USP: u32 = RAM_BASE + 0x800;
const WORK_STACK_TOP: u32 = RAM_BASE + 0x1000;
const WORK_EXCEPTION_SP: u32 = RAM_BASE + 0xff8;
const WORK_TRAP_CODE: u32 = RAM_BASE + 0x700;
const WORK_TRAP_HANDLER: u32 = RAM_BASE + 0x720;
const WORK_IRQ_HANDLER: u32 = RAM_BASE + 0x300;
const WORK_RTE_HANDLER: u32 = RAM_BASE + 0x310;
const ROM_WRITE_PROBE: u32 = 0x100;
const EXCLUDED_START: u32 = 0x200;
const EXCLUDED_END: u32 = 0x204;
const EXCLUDED_ALIAS_BASE: u32 = 0xff000200;

fn cpu_of(machine: &mut Machine) -> *mut F3Cpu {
    f3rt_machine::cpu_abi::cpu_ptr(machine)
}

fn dispatch_abi(machine: &mut Machine) -> i32 {
    let cpu = cpu_of(machine);
    // SAFETY: `cpu` belongs to `machine` and is valid for this call.
    unsafe { crate::cpu::f3_dispatch(cpu) }
}

fn boundary_abi(machine: &mut Machine) -> i32 {
    let cpu = cpu_of(machine);
    // SAFETY: `cpu` belongs to `machine` and is valid for this call.
    unsafe { crate::cpu::f3_boundary(cpu) }
}

fn fallback_abi(machine: &mut Machine) -> i32 {
    let cpu = cpu_of(machine);
    // SAFETY: `cpu` belongs to `machine` and is valid for this call.
    unsafe { crate::cpu::f3_fallback(cpu) }
}

fn idle_abi(machine: &mut Machine) {
    let cpu = cpu_of(machine);
    // SAFETY: `cpu` belongs to `machine` and is valid for this call.
    unsafe { crate::cpu::f3_idle(cpu) };
}

fn exception_abi(machine: &mut Machine, vector: u32, return_pc: u32) {
    let cpu = cpu_of(machine);
    // SAFETY: `cpu` belongs to `machine` and is valid for this call.
    unsafe { crate::cpu::f3_exception(cpu, vector, return_pc) };
}

fn set_sr_abi(machine: &mut Machine, sr: u16) {
    let cpu = cpu_of(machine);
    // SAFETY: `cpu` belongs to `machine` and is valid for this call.
    unsafe { crate::cpu::f3_set_sr(cpu, sr) };
}

fn validate_main_rom_abi(machine: &mut Machine, size: usize, crc: u32) -> i32 {
    let cpu = cpu_of(machine);
    // SAFETY: `cpu` belongs to `machine` and is valid for this call.
    unsafe { crate::cpu::f3_validate_main_rom(cpu, size, crc) }
}

fn register_blocks_abi(machine: &mut Machine, blocks: *const F3Block, count: usize) -> i32 {
    let cpu = cpu_of(machine);
    // SAFETY: `blocks` holds `count` valid entries, or is null when `count` is zero.
    unsafe { crate::cpu::f3_register_blocks(cpu, blocks, count) }
}

fn register_exclusions_abi(
    machine: &mut Machine,
    ranges: *const F3ExcludedRange,
    count: usize,
) -> i32 {
    let cpu = cpu_of(machine);
    // SAFETY: `ranges` holds `count` valid entries with static metadata, or is null when zero.
    unsafe { crate::cpu::f3_register_exclusions(cpu, ranges, count) }
}

fn register_ram_code_abi(
    machine: &mut Machine,
    ranges: *const F3RamCodeRange,
    count: usize,
) -> i32 {
    let cpu = cpu_of(machine);
    // SAFETY: `ranges` holds `count` valid entries backed by live payload bytes.
    unsafe { crate::cpu::f3_register_ram_code(cpu, ranges, count) }
}

fn read8_abi(machine: &mut Machine, address: u32) -> u8 {
    let cpu = cpu_of(machine);
    // SAFETY: `cpu` belongs to `machine` and is valid for this call.
    unsafe { crate::cpu::f3_read8(cpu, address) }
}

fn read16_abi(machine: &mut Machine, address: u32) -> u16 {
    let cpu = cpu_of(machine);
    // SAFETY: `cpu` belongs to `machine` and is valid for this call.
    unsafe { crate::cpu::f3_read16(cpu, address) }
}

fn read32_abi(machine: &mut Machine, address: u32) -> u32 {
    let cpu = cpu_of(machine);
    // SAFETY: `cpu` belongs to `machine` and is valid for this call.
    unsafe { crate::cpu::f3_read32(cpu, address) }
}

fn write32_abi(machine: &mut Machine, address: u32, value: u32) {
    let cpu = cpu_of(machine);
    // SAFETY: `cpu` belongs to `machine` and is valid for this call.
    unsafe { crate::cpu::f3_write32(cpu, address, value) };
}

unsafe extern "C" fn native(cpu: *mut F3Cpu) {
    // SAFETY: dispatch supplies the live CPU for this callback.
    unsafe {
        (*cpu).d[0] = 99;
        (*cpu).pc += 2;
        (*cpu).steps += 1;
    }
}

unsafe extern "C" fn native_other(cpu: *mut F3Cpu) {
    // SAFETY: dispatch supplies the live CPU for this callback.
    unsafe {
        (*cpu).d[0] = 17;
        (*cpu).pc += 2;
        (*cpu).steps += 1;
    }
}

fn block(address: u32, execute: unsafe extern "C" fn(*mut F3Cpu)) -> F3Block {
    F3Block {
        address,
        execute: Some(execute),
    }
}

fn on(machine: &mut Machine, state: &mut [u8], access: impl FnOnce(&mut Machine)) {
    machine.load_state(state).expect("load state");
    access(machine);
    machine.save_state(state).expect("save state");
}

thread_local! {
    static SHARED_MACHINE: RefCell<Option<Box<Machine>>> = const { RefCell::new(None) };
}

fn with_shared_machine<R>(body: impl FnOnce(&mut Machine) -> R) -> R {
    SHARED_MACHINE.with(|slot| {
        let mut slot = slot.borrow_mut();
        if slot.is_none() {
            let mut machine = super::test_machine();
            for (index, byte) in machine.ram.0.iter_mut().enumerate() {
                *byte = (index as u8).wrapping_mul(37).wrapping_add(11);
            }
            *slot = Some(machine);
        }
        body(slot.as_mut().expect("fixture machine"))
    })
}

#[test]
fn native_lookup() {
    let mut machine = super::test_machine();
    let m = &mut *machine;
    let hit = |m: &mut Machine, pc: u32, value: u32| {
        m.cpu.pc = pc;
        m.cpu.sr = 0x2700;
        m.cpu.d[0] = 0;
        let count = m.native_blocks;
        assert_eq!(
            dispatch_abi(m),
            1,
            "Indexed dispatch executes the correct registered entry"
        );
        assert_eq!(m.cpu.pc, pc + 2);
        assert_eq!(m.cpu.d[0], value);
        assert_eq!(m.native_blocks, count + 1);
    };
    let miss = |m: &mut Machine, pc: u32| {
        m.cpu.pc = pc;
        m.cpu.sr = 0x2700;
        let count = m.native_blocks;
        let _ = m.take_last_error();
        assert_eq!(
            dispatch_abi(m),
            0,
            "Page gaps, odd PCs and aliases must not execute a nearby entry"
        );
        assert!(
            m.last_error()
                .is_some_and(|error| error.contains("Untranslated"))
        );
        assert_eq!(m.cpu.pc, pc);
        assert_eq!(m.native_blocks, count);
    };

    let sparse = [
        block(NATIVE_SPARSE_0, native),
        block(NATIVE_SPARSE_1, native_other),
        block(NATIVE_SPARSE_2, native),
        block(NATIVE_SPARSE_3, native_other),
        block(NATIVE_SPARSE_4, native),
        block(NATIVE_SPARSE_5, native_other),
    ];
    assert_ne!(
        register_blocks_abi(m, sparse.as_ptr(), sparse.len()),
        0,
        "Sparse ROM table registers"
    );
    hit(m, NATIVE_SPARSE_0, 99);
    hit(m, NATIVE_SPARSE_1, 17);
    hit(m, NATIVE_SPARSE_2, 99);
    hit(m, NATIVE_SPARSE_3, 17);
    hit(m, NATIVE_SPARSE_4, 99);
    for pc in NATIVE_MISS_PCS {
        miss(m, pc);
    }

    let duplicate = [
        block(NATIVE_SPARSE_0, native),
        block(NATIVE_SPARSE_0, native_other),
    ];
    let unsorted = [
        block(NATIVE_SPARSE_1, native),
        block(NATIVE_SPARSE_0, native_other),
    ];
    let odd = [block(NATIVE_ODD_PC, native)];
    let missing = [F3Block {
        address: NATIVE_SPARSE_0,
        execute: None,
    }];
    assert_eq!(register_blocks_abi(m, duplicate.as_ptr(), 2), 0);
    assert_eq!(register_blocks_abi(m, unsorted.as_ptr(), 2), 0);
    assert_eq!(register_blocks_abi(m, odd.as_ptr(), 1), 0);
    assert_eq!(register_blocks_abi(m, missing.as_ptr(), 1), 0);
    hit(m, NATIVE_SPARSE_1, 17);

    let dense = [
        block(DENSE_0, native),
        block(DENSE_1, native_other),
        block(DENSE_2, native),
    ];
    assert_ne!(
        register_blocks_abi(m, dense.as_ptr(), dense.len()),
        0,
        "Dense partial page replaces sparse table"
    );
    hit(m, DENSE_0, 99);
    hit(m, DENSE_1, 17);
    hit(m, DENSE_2, 99);
    miss(m, NATIVE_SPARSE_0);
    miss(m, DENSE_PAGE_PRE);
    miss(m, DENSE_ODD_PC);
    miss(m, DENSE_PAGE_POST);

    m.reset();
    hit(m, DENSE_1, 17);
    let mut saved = vec![0u8; m.state_size()];
    m.save_state(&mut saved).expect("save state");
    hit(m, DENSE_2, 99);
    m.load_state(&saved).expect("load state");
    hit(m, DENSE_1, 17);

    m.cpu.pc = DENSE_1;
    m.cpu.sr = 0xa700;
    let _ = m.take_last_error();
    assert_eq!(dispatch_abi(m), 0);
    assert!(m.last_error().is_some_and(|error| !error.is_empty()));
    assert_eq!(m.cpu.pc, DENSE_1);

    assert_ne!(
        register_blocks_abi(m, std::ptr::null(), 0),
        0,
        "Empty table replaces indexed registration"
    );
    miss(m, DENSE_1);
}

#[test]
fn wide_bus_boundaries() {
    let mut machine = super::test_machine();
    let m = &mut *machine;
    let seed = |region: &mut [u8]| {
        for (index, byte) in region.iter_mut().enumerate() {
            *byte = (index as u8).wrapping_mul(37).wrapping_add(11);
        }
    };
    seed(&mut m.roms.main[..]);
    seed(&mut m.ram.0[..]);
    seed(&mut m.palette[..]);
    seed(&mut m.graphics[..]);
    seed(&mut m.shared[..]);
    let mut wide_state = vec![0u8; m.state_size()];
    m.save_state(&mut wide_state).expect("save wide state");
    let mut bytes_state = wide_state.clone();

    for boundary in WIDE_BUS_BOUNDARIES {
        for alias in [0u32, BUS_ALIAS_HIGH] {
            for delta in 0u32..7 {
                let a = boundary
                    .wrapping_sub(3)
                    .wrapping_add(delta)
                    .wrapping_add(alias);
                let mut expected16 = 0u16;
                let mut expected32 = 0u32;
                on(m, &mut bytes_state, |m| {
                    expected16 = u16::from_be_bytes([m.read8(a), m.read8(a.wrapping_add(1))]);
                    for index in 0..4 {
                        expected32 = (expected32 << 8) | u32::from(m.read8(a.wrapping_add(index)));
                    }
                });
                let mut wide16 = 0u16;
                let mut wide32 = 0u32;
                on(m, &mut wide_state, |m| {
                    wide16 = m.read16(a);
                    wide32 = m.read32(a);
                });
                assert_eq!(
                    wide16, expected16,
                    "Wide reads preserve byte order at {a:#010x}"
                );
                assert_eq!(
                    wide32, expected32,
                    "Wide reads preserve byte order at {a:#010x}"
                );
                on(m, &mut wide_state, |m| {
                    m.write16(a, 0xa1b2);
                    m.write32(a, 0x3141_5926);
                });
                on(m, &mut bytes_state, |m| {
                    m.write8(a, 0xa1);
                    m.write8(a.wrapping_add(1), 0xb2);
                    for index in 0..4 {
                        m.write8(
                            a.wrapping_add(index),
                            (0x3141_5926u32 >> (24 - index * 8)) as u8,
                        );
                    }
                });
                assert_eq!(
                    wide_state, bytes_state,
                    "Wide writes preserve ordered byte effects at {a:#010x}"
                );
            }
        }
    }
    assert_eq!(
        wide_state, bytes_state,
        "Wide access preserves complete device state including reset and EEPROM side effects"
    );
}

#[test]
fn main_rom_binding_and_cold_reset() {
    let mut machine = super::test_machine();
    let m = &mut *machine;
    let main_crc = f3rt_machine::crc32::crc32(&m.roms.main);
    let main_len = m.roms.main.len();
    assert_ne!(
        validate_main_rom_abi(m, main_len, main_crc),
        0,
        "Native main image binding accepts the loaded revision"
    );
    m.roms.main[ROM_PROBE_OFFSET] = 1;
    assert_eq!(
        validate_main_rom_abi(m, main_len, main_crc),
        0,
        "Wrong native image is rejected before dispatch registration"
    );
    assert!(
        m.last_error()
            .is_some_and(|error| error.contains("mismatch"))
    );
    m.roms.main[ROM_PROBE_OFFSET] = 0;
    assert_eq!(
        validate_main_rom_abi(m, 0x100000, main_crc),
        0,
        "Native image length is bound even when its CRC matches"
    );
    assert!(
        m.last_error()
            .is_some_and(|error| error.contains("mismatch"))
    );
    m.reset();
    assert!(
        m.cpu.steps == 0 && m.cpu.pc == TEST_RESET_PC && m.cpu.d[0] == 0,
        "Cold reset does not execute the first opcode"
    );
    assert_eq!(
        m.cpu.dispatch_deadline, 0,
        "Reset requires a fresh scheduling boundary"
    );
}

#[test]
fn event_schedule() {
    let mut machine = super::test_machine();
    let m = &mut *machine;
    m.cpu.sr = 0x2700;
    assert!(
        m.boundary() == 0 && m.cpu.dispatch_deadline == m.cpu.steps + SLICE_STEPS,
        "A running CPU gets one slice of steps before the next event"
    );
    assert!(
        m.frame == 0 && m.pending_irqs == 0,
        "Running code does not move device time"
    );
    idle_abi(m);
    assert_eq!(
        m.cpu.dispatch_deadline, 0,
        "An idle loop ends the slice at once"
    );
    assert_ne!(m.boundary(), 0, "An idle CPU advances to the next event");
    assert!(
        m.frame == 1 && m.pending_irqs == (1 << 2),
        "The first event is vblank: it renders and requests IRQ2"
    );
    assert_eq!(m.boundary(), 0, "Idling is consumed by one event");
    idle_abi(m);
    m.boundary();
    assert!(
        m.frame == 1 && m.pending_irqs == ((1 << 2) | (1 << 3)),
        "The next event after vblank is IRQ3"
    );
    m.pending_irqs = 0;
    m.cpu.steps = 0;
    m.cpu.dispatch_deadline = 0;
    m.boundary();
    m.cpu.steps = m.cpu.dispatch_deadline;
    assert_ne!(m.boundary(), 0, "An exhausted slice forces the next event");
    assert!(m.frame == 2 && m.pending_irqs == (1 << 2), "Second vblank");
    m.cpu.stopped = 1;
    assert_ne!(m.boundary(), 0, "STOP advances to the next event");
    assert_eq!(m.pending_irqs, (1 << 2) | (1 << 3), "STOP waits for IRQ3");
}

#[test]
fn idle_yields_to_pending_irq() {
    let mut machine = super::test_machine();
    let m = &mut *machine;
    m.cpu.usp = WORK_USP;
    m.cpu.ssp = WORK_STACK_TOP;
    m.cpu.a[7] = WORK_USP;
    m.cpu.vbr = RAM_BASE;
    m.write32(RAM_BASE + 26 * 4, WORK_IRQ_HANDLER);
    m.cpu.sr = 0;
    m.cpu.pc = TEST_RESET_PC;
    idle_abi(m);
    assert_ne!(m.boundary(), 0, "Idle reaches vblank");
    assert_eq!(m.frame, 1);
    assert_ne!(
        m.boundary(),
        0,
        "The requested IRQ2 is taken at the next boundary"
    );
    assert!(
        m.cpu.pc == WORK_IRQ_HANDLER && m.frame == 1,
        "Taking the interrupt does not advance device time"
    );
}

#[test]
fn trap_frames() {
    let mut machine = super::test_machine();
    let m = &mut *machine;
    let old_vbr = m.cpu.vbr;
    for trap in 0u32..16 {
        m.cpu.pc = WORK_TRAP_CODE;
        m.cpu.sr = 0x2700;
        m.cpu.a[7] = WORK_STACK_TOP;
        m.cpu.vbr = RAM_BASE;
        m.write16(WORK_TRAP_CODE, (0x4e40 | trap) as u16);
        m.write32(RAM_BASE + (32 + trap) * 4, WORK_TRAP_HANDLER);
        exception_abi(m, 32 + trap, WORK_TRAP_CODE + 2);
        assert_eq!(m.cpu.pc, WORK_TRAP_HANDLER, "TRAP #n enters its vector");
        assert!(
            m.cpu.a[7] == WORK_EXCEPTION_SP
                && m.read16(m.cpu.a[7]) == 0x2700
                && m.read32(m.cpu.a[7] + 2) == WORK_TRAP_CODE + 2
                && m.read16(m.cpu.a[7] + 6) == ((32 + trap) * 4) as u16,
            "TRAP #n stacks the resume PC in a format-0 frame"
        );
    }
    m.cpu.vbr = old_vbr;
}

#[test]
fn work_ram_and_rom_memory() {
    let mut machine = super::test_machine();
    let m = &mut *machine;
    m.write32(RAM_BASE + 1, 0x1234_5678);
    assert_eq!(
        m.read32(RAM_PHYSICAL_END + 1),
        0x1234_5678,
        "BE misaligned work RAM mirror"
    );
    m.write32(RAM_PHYSICAL_END - 2, 0xaabb_ccdd);
    assert!(
        m.read16(RAM_BASE) == 0xccdd && m.read16(RAM_PHYSICAL_END - 2) == 0xaabb,
        "Work RAM wrap across mirror"
    );
    m.write8(ROM_WRITE_PROBE, 0xff);
    assert_eq!(m.read16(ROM_WRITE_PROBE), 0x702a, "ROM is read-only");
}

#[test]
fn sr_mask_and_watchdog_arming() {
    let mut machine = super::test_machine();
    let m = &mut *machine;
    m.cpu.usp = WORK_USP;
    m.cpu.a[7] = WORK_STACK_TOP;
    m.cpu.sr = 0x2600;
    assert!(
        m.boundary() == 0 && m.cpu.dispatch_deadline > m.cpu.steps,
        "Runnable boundary publishes a future deadline"
    );
    let masked_deadline = m.cpu.dispatch_deadline;
    set_sr_abi(m, 0x2715);
    assert_eq!(
        m.cpu.dispatch_deadline, masked_deadline,
        "Raising the IRQ mask preserves the event deadline"
    );
    set_sr_abi(m, 0);
    assert!(
        m.cpu.a[7] == WORK_USP && m.cpu.ssp == WORK_STACK_TOP,
        "Supervisor to user stack switch"
    );
    assert_eq!(
        m.cpu.dispatch_deadline, 0,
        "Lowering the IRQ mask invalidates the cached deadline"
    );
    m.write8(WATCHDOG, 0);
    assert_eq!(
        m.cpu.dispatch_deadline, 0,
        "Watchdog strobe cannot suppress an outstanding IRQ recheck"
    );
}

#[test]
fn irq_redirect_and_frame() {
    let mut machine = super::test_machine();
    let m = &mut *machine;
    m.cpu.usp = WORK_USP;
    m.cpu.ssp = WORK_STACK_TOP;
    m.cpu.a[7] = WORK_USP;
    m.cpu.sr = 0;
    m.write32(RAM_BASE + 26 * 4, WORK_IRQ_HANDLER);
    m.cpu.vbr = RAM_BASE;
    m.cpu.pc = TEST_RESET_PC;
    m.cpu.stopped = 1;
    m.pending_irqs = 1 << 2;
    assert_ne!(boundary_abi(m), 0, "IRQ redirects boundary");
    assert!(
        m.cpu.pc == WORK_IRQ_HANDLER && m.cpu.stopped == 0 && (m.cpu.sr & 0x2700) == 0x2200,
        "IRQ releases STOP and raises mask"
    );
    assert_eq!(
        m.cpu.dispatch_deadline, 0,
        "IRQ redirect requires lookup through a fresh boundary"
    );
    assert!(
        m.cpu.a[7] == WORK_EXCEPTION_SP
            && m.read32(m.cpu.a[7] + 2) == TEST_RESET_PC
            && m.read16(m.cpu.a[7] + 6) == 104,
        "68020 interrupt frame"
    );
}

#[test]
fn exception_frames() {
    let mut machine = super::test_machine();
    let m = &mut *machine;
    m.cpu.vbr = RAM_BASE;
    m.cpu.a[7] = WORK_EXCEPTION_SP;
    m.write32(RAM_BASE + 5 * 4, WORK_RTE_HANDLER);
    m.cpu.pc = TEST_RESET_PC;
    m.cpu.sr = 0x2700;
    exception_abi(m, 5, TEST_RESET_PC + 2);
    assert!(
        m.read16(m.cpu.a[7] + 6) == 0x2014 && m.read32(m.cpu.a[7] + 8) == TEST_RESET_PC,
        "Divide-by-zero format-2 frame and instruction PC"
    );
}

#[test]
fn native_ram_dispatch_requires_matching_payload() {
    let mut machine = super::test_machine();
    let m = &mut *machine;
    let destination = GRAPHICS_BASE;
    let entry = destination + 2;
    let payload = [0xab, 0xcd, 0x4e, 0x75];
    let ranges = [F3RamCodeRange {
        destination,
        length: payload.len() as u32,
        bytes: payload.as_ptr(),
    }];
    let blocks = [block(entry, native)];
    m.cpu.sr = 0x2700;
    assert_ne!(register_blocks_abi(m, blocks.as_ptr(), 1), 0);
    assert_ne!(register_ram_code_abi(m, ranges.as_ptr(), 1), 0);
    for (index, byte) in payload.iter().enumerate() {
        m.write8(destination + index as u32, *byte);
    }
    m.cpu.pc = entry;
    assert_ne!(dispatch_abi(m), 0);
    assert_eq!(m.cpu.d[0], 99);

    m.write8(destination, 0);
    m.cpu.pc = entry;
    m.cpu.d[0] = 42;
    let _ = m.take_last_error();
    assert_eq!(dispatch_abi(m), 0);
    assert!(
        m.last_error()
            .is_some_and(|error| error.contains("Untranslated"))
    );
    assert_eq!(m.cpu.d[0], 42);
}

#[test]
fn native_dispatch_fallback_and_exclusions() {
    let mut machine = super::test_machine();
    let m = &mut *machine;
    let blocks = [block(TEST_RESET_PC, native)];
    assert_eq!(
        register_blocks_abi(m, blocks.as_ptr(), 1),
        1,
        "Valid block table"
    );
    m.cpu.pc = TEST_RESET_PC;
    m.cpu.sr = 0x2700;
    assert_eq!(dispatch_abi(m), 1);
    assert_eq!(m.cpu.d[0], 99);

    m.cpu.d[0] = 0xdead_beef;
    m.cpu.sr = 0x2015;
    m.reset_main_cpu();
    assert!(
        m.cpu.d[0] == 0xdead_beef && m.cpu.sr == 0x2715 && m.cpu.pc == TEST_RESET_PC,
        "Reset preserves canonical native D/CCR"
    );

    let _ = m.take_last_error();
    assert_eq!(fallback_abi(m), 0);
    assert!(
        m.last_error().is_some_and(|error| error.contains("0x100"))
            && m.cpu.pc == TEST_RESET_PC
            && m.cpu.d[0] == 0xdead_beef,
        "An untranslated instruction is rejected with its PC and does not execute"
    );

    let bad = [block(TEST_RESET_PC, native), block(TEST_RESET_PC, native)];
    assert_eq!(
        register_blocks_abi(m, bad.as_ptr(), 2),
        0,
        "Duplicate PCs rejected"
    );

    let excluded = [F3ExcludedRange {
        start: EXCLUDED_START,
        end: EXCLUDED_END,
        reason: c"synthetic data".as_ptr(),
        evidence: c"fixture-owned words".as_ptr(),
    }];
    assert_ne!(
        register_exclusions_abi(m, excluded.as_ptr(), 1),
        0,
        "Exclusion complement registers"
    );
    let overlapping = [block(EXCLUDED_START, native)];
    assert_eq!(
        register_blocks_abi(m, overlapping.as_ptr(), 1),
        0,
        "Native entries cannot bypass exclusions"
    );

    for pc in [
        EXCLUDED_START,
        EXCLUDED_START + 1,
        EXCLUDED_START + 2,
        EXCLUDED_START + 3,
        EXCLUDED_ALIAS_BASE,
        EXCLUDED_ALIAS_BASE + 3,
    ] {
        m.cpu.pc = pc;
        m.cpu.halted = 0;
        let _ = m.take_last_error();
        fallback_abi(m);
        assert!(
            m.last_error()
                .is_some_and(|error| error.contains("Excluded main CPU"))
                && m.cpu.halted != 0,
            "Even, odd and physical-alias excluded targets fail as excluded code"
        );
    }
    m.cpu.pc = EXCLUDED_END;
    m.cpu.halted = 0;
    let _ = m.take_last_error();
    fallback_abi(m);
    assert!(
        m.last_error()
            .is_some_and(|error| error.contains("Untranslated main CPU")),
        "Exclusive end is not excluded code"
    );
    assert_eq!(
        read16_abi(m, EXCLUDED_START),
        0,
        "Excluded instruction bytes remain readable as data"
    );
    assert_ne!(
        register_exclusions_abi(m, std::ptr::null(), 0),
        0,
        "Clearing immutable exclusion metadata"
    );
    let cleared_overlap = [block(TEST_RESET_PC, native), block(EXCLUDED_START, native)];
    assert_ne!(register_blocks_abi(m, cleared_overlap.as_ptr(), 2), 0);
}

#[test]
fn watchdog_whole_board_reset() {
    let mut machine = super::test_machine();
    let m = &mut *machine;
    m.cpu.sr = 0x2700;
    m.write8(WATCHDOG, 0);
    let vblank = |frame: u64| {
        (frame * u64::from(FRAME_PIXELS) * u64::from(MAIN_CLOCK) + u64::from(PIXEL_CLOCK) - 1)
            / u64::from(PIXEL_CLOCK)
    };
    let deadline = 3u64 * u64::from(MAIN_CLOCK);
    let mut expected_frame = 1u64;
    while vblank(expected_frame) < deadline && vblank(expected_frame) + IRQ3_DELAY < deadline {
        expected_frame += 1;
    }
    m.audio_set_reset(false);
    m.cpu.pc = WORK_IRQ_HANDLER;
    while m.cpu.pc != TEST_RESET_PC && m.frame <= expected_frame {
        idle_abi(m);
        m.boundary();
    }
    assert!(
        m.cpu.pc == TEST_RESET_PC && m.frame == expected_frame,
        "Watchdog expiry resets the board at the first event past its deadline"
    );
    assert_eq!(
        m.cpu.dispatch_deadline, 0,
        "Watchdog reset invalidates the native deadline"
    );
}

#[test]
fn bytes_helper_read_write_be() {
    let data = [0x12, 0x34, 0x56, 0x78, 0x9a, 0xbc, 0xde, 0xf0];
    assert_eq!(read_be16_at(&data, 0), 0x1234);
    assert_eq!(read_be16_at(&data, 1), 0x3456);
    assert_eq!(read_be32_at(&data, 0), 0x1234_5678);
    assert_eq!(read_be32_at(&data, 2), 0x5678_9abc);
    assert_eq!(read_be64_at(&data, 0), 0x1234_5678_9abc_def0);

    let mut out = [0u8; 8];
    write_be16_at(&mut out, 0, 0x1234);
    assert_eq!(out[0], 0x12);
    assert_eq!(out[1], 0x34);

    write_be32_at(&mut out, 2, 0xaabb_ccdd);
    assert_eq!(out[2], 0xaa);
    assert_eq!(out[3], 0xbb);
    assert_eq!(out[4], 0xcc);
    assert_eq!(out[5], 0xdd);

    assert_eq!(s16(0x10000), 0);
    assert_eq!(s16(0xffff), -1);
    assert_eq!(s16(0x7fff), 0x7fff);
    assert_eq!(s16(0x8000), -0x8000);
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(16))]

    // RapidCheck property: Work RAM 32-bit writes are identically readable from the mirror offset.
    #[test]
    fn work_ram_mirror_round_trip(offset in 0u32..(0x20000u32 / 4), value in proptest::prelude::any::<u32>()) {
        with_shared_machine(|m| -> proptest::test_runner::TestCaseResult {
            let offset = offset * 4;
            write32_abi(m, RAM_BASE + offset, value);
            let mirror_read = read32_abi(m, RAM_PHYSICAL_END + offset);
            proptest::prop_assert_eq!(mirror_read, value);
            Ok(())
        })?;
    }

    // RapidCheck property: Wide 16/32-bit reads match the byte-lane concatenation in RAM.
    #[test]
    fn wide_bus_reads_match_byte_lanes(offset in 0u32..(0x1ff00u32 / 4)) {
        with_shared_machine(|m| -> proptest::test_runner::TestCaseResult {
            let a = RAM_BASE + offset * 4;
            let expected16 = u16::from_be_bytes([read8_abi(m, a), read8_abi(m, a + 1)]);
            let expected32 = (u32::from(read8_abi(m, a)) << 24)
                | (u32::from(read8_abi(m, a + 1)) << 16)
                | (u32::from(read8_abi(m, a + 2)) << 8)
                | u32::from(read8_abi(m, a + 3));
            proptest::prop_assert_eq!(read16_abi(m, a), expected16);
            proptest::prop_assert_eq!(read32_abi(m, a), expected32);
            Ok(())
        })?;
    }
}
