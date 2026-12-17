use std::ffi::c_char;

use crate::cpu_abi::{F3Block, F3ExcludedRange, F3RamCodeRange, f3_set_sr};
use crate::machine::{FRAME_PIXELS, IRQ3_DELAY, MAIN_CLOCK, Machine, PIXEL_CLOCK, SLICE_STEPS};
use crate::memory_map::{
    COIN_BANK0, CONTROL_BASE, EEPROM_PINS, GRAPHICS_BASE, GRAPHICS_END, PALETTE_END, RAM_BASE,
    RAM_END, RAM_PHYSICAL_END, ROM_END, SHARED_BASE, SHARED_END, SOUND_RAM_HIGH_END,
    SOUND_RESET_ASSERT, SOUND_RESET_RELEASE, TIMER_CONTROL, WATCHDOG,
};

use super::{
    ROM_PROBE_OFFSET, TEST_RESET_PC, make_machine, native, native_other, with_shared_machine,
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

fn register_exclusions(m: &mut Machine, ranges: &[F3ExcludedRange]) -> bool {
    let cpu = crate::cpu_abi::cpu_ptr(m);
    // SAFETY: the ranges and their NUL-terminated metadata outlive the call.
    unsafe { crate::cpu_abi::register_exclusions_c(cpu, ranges.as_ptr(), ranges.len()) != 0 }
}

fn register_ram_code(m: &mut Machine, ranges: &[F3RamCodeRange]) -> bool {
    let cpu = crate::cpu_abi::cpu_ptr(m);
    // SAFETY: each range's bytes stay readable for its length.
    unsafe { crate::cpu_abi::register_ram_code_c(cpu, ranges.as_ptr(), ranges.len()) != 0 }
}

fn block(address: u32, execute: unsafe extern "C" fn(*mut crate::cpu_abi::F3Cpu)) -> F3Block {
    F3Block {
        address,
        execute: Some(execute),
    }
}

#[test]
fn native_lookup() {
    let mut m = make_machine();
    m.cpu.pc = 0;
    let hit = |m: &mut Machine, pc: u32, value: u32| {
        m.cpu.pc = pc;
        m.cpu.sr = 0x2700;
        m.cpu.d[0] = 0;
        let count = m.native_blocks;
        assert_eq!(m.dispatch(), 1, "dispatch succeeds");
        assert_eq!(m.cpu.pc, pc + 2, "indexed dispatch executes the entry");
        assert_eq!(m.cpu.d[0], value);
        assert_eq!(m.native_blocks, count + 1);
    };
    let miss = |m: &mut Machine, pc: u32| {
        m.cpu.pc = pc;
        m.cpu.sr = 0x2700;
        let count = m.native_blocks;
        let _ = m.take_last_error();
        assert_eq!(m.dispatch(), 0);
        let error = m.last_error().unwrap_or_default().to_owned();
        assert!(
            error.contains("Untranslated"),
            "page gaps, odd PCs and aliases must not execute a nearby entry: {error}"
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
    assert!(m.register_blocks(&sparse), "sparse ROM table registers");
    hit(&mut m, NATIVE_SPARSE_0, 99);
    hit(&mut m, NATIVE_SPARSE_1, 17);
    hit(&mut m, NATIVE_SPARSE_2, 99);
    hit(&mut m, NATIVE_SPARSE_3, 17);
    hit(&mut m, NATIVE_SPARSE_4, 99);
    for pc in NATIVE_MISS_PCS {
        miss(&mut m, pc);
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
    assert!(!m.register_blocks(&duplicate));
    assert!(!m.register_blocks(&unsorted));
    assert!(!m.register_blocks(&odd));
    assert!(!m.register_blocks(&missing));
    hit(&mut m, NATIVE_SPARSE_1, 17);

    let dense = [
        block(DENSE_0, native),
        block(DENSE_1, native_other),
        block(DENSE_2, native),
    ];
    assert!(
        m.register_blocks(&dense),
        "dense partial page replaces sparse table"
    );
    hit(&mut m, DENSE_0, 99);
    hit(&mut m, DENSE_1, 17);
    hit(&mut m, DENSE_2, 99);
    miss(&mut m, NATIVE_SPARSE_0);
    miss(&mut m, DENSE_PAGE_PRE);
    miss(&mut m, DENSE_ODD_PC);
    miss(&mut m, DENSE_PAGE_POST);

    m.reset();
    hit(&mut m, DENSE_1, 17);
    let mut saved = vec![0u8; m.state_size()];
    m.save_state(&mut saved).expect("save");
    hit(&mut m, DENSE_2, 99);
    m.load_state(&saved).expect("load");
    hit(&mut m, DENSE_1, 17);

    m.cpu.pc = DENSE_1;
    m.cpu.sr = 0xa700;
    let _ = m.take_last_error();
    assert_eq!(m.dispatch(), 0);
    assert!(m.last_error().unwrap_or_default().contains("Untranslated"));
    assert_eq!(m.cpu.pc, DENSE_1, "trace mode rejects strict-native blocks");

    assert!(
        m.register_blocks(&[]),
        "empty table replaces indexed registration"
    );
    miss(&mut m, DENSE_1);
}

fn on(m: &mut Machine, state: &mut [u8], access: impl FnOnce(&mut Machine)) {
    m.load_state(state).expect("load");
    access(m);
    m.save_state(state).expect("save");
}

#[test]
fn wide_bus_boundaries() {
    let mut m = make_machine();
    let seed = |region: &mut [u8]| {
        for (index, byte) in region.iter_mut().enumerate() {
            *byte = (index as u8).wrapping_mul(37).wrapping_add(11);
        }
    };
    seed(&mut m.roms.main);
    seed(&mut m.ram.0);
    seed(&mut m.palette[..]);
    seed(&mut m.graphics[..]);
    seed(&mut m.shared);
    let mut wide_state = vec![0u8; m.state_size()];
    m.save_state(&mut wide_state).expect("save");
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
                on(&mut m, &mut bytes_state, |m| {
                    expected16 = u16::from_be_bytes([m.read8(a), m.read8(a.wrapping_add(1))]);
                    for index in 0..4 {
                        expected32 = (expected32 << 8) | u32::from(m.read8(a.wrapping_add(index)));
                    }
                });
                let mut wide16 = 0u16;
                let mut wide32 = 0u32;
                on(&mut m, &mut wide_state, |m| {
                    wide16 = m.read16(a);
                    wide32 = m.read32(a);
                });
                assert_eq!(
                    (wide16, wide32),
                    (expected16, expected32),
                    "wide reads preserve byte order across regions, mirrors and rollover at {a:#010x}"
                );
                on(&mut m, &mut wide_state, |m| {
                    m.write16(a, 0xa1b2);
                    m.write32(a, 0x3141_5926);
                });
                on(&mut m, &mut bytes_state, |m| {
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
                    "wide writes preserve ordered byte effects at {a:#010x}"
                );
            }
        }
    }
    assert_eq!(wide_state, bytes_state);
}

#[test]
fn main_rom_binding_and_cold_reset() {
    let mut m = make_machine();
    let main_crc = crate::crc32::crc32(&m.roms.main);
    let main_len = m.roms.main.len();
    assert!(
        m.validate_main_rom(main_len, main_crc),
        "native main image binding accepts the loaded revision"
    );
    m.roms.main[ROM_PROBE_OFFSET] = 1;
    assert!(!m.validate_main_rom(main_len, main_crc));
    assert!(
        m.blocks.is_empty(),
        "wrong native image is rejected before dispatch registration"
    );
    m.roms.main[ROM_PROBE_OFFSET] = 0;
    let _ = m.take_last_error();
    assert!(
        !m.validate_main_rom(0x100000, main_crc),
        "native image length is bound even when its CRC matches"
    );
    assert!(m.cpu.steps == 0 && m.cpu.pc == TEST_RESET_PC && m.cpu.d[0] == 0);
    assert_eq!(
        m.cpu.dispatch_deadline, 0,
        "reset requires a fresh scheduling boundary"
    );
}

#[test]
fn event_schedule() {
    let mut m = make_machine();
    m.cpu.sr = 0x2700; // Masked: requested IRQs stay pending for inspection.
    assert_eq!(m.boundary(), 0);
    assert_eq!(m.cpu.dispatch_deadline, m.cpu.steps + SLICE_STEPS);
    assert!(m.frame == 0 && m.pending_irqs == 0);

    m.idle();
    assert_eq!(m.cpu.dispatch_deadline, 0);
    assert_ne!(m.boundary(), 0, "an idle CPU advances to the next event");
    assert_eq!(
        (m.frame, m.pending_irqs),
        (1, 1 << 2),
        "the first event is vblank"
    );
    assert_eq!(m.boundary(), 0, "idling is consumed by one event");
    m.idle();
    m.boundary();
    assert_eq!(
        (m.frame, m.pending_irqs),
        (1, (1 << 2) | (1 << 3)),
        "the next event after vblank is IRQ3"
    );

    m.pending_irqs = 0;
    m.cpu.steps = 0;
    m.cpu.dispatch_deadline = 0;
    m.boundary();
    m.cpu.steps = m.cpu.dispatch_deadline;
    assert_ne!(m.boundary(), 0, "an exhausted slice forces the next event");
    assert_eq!((m.frame, m.pending_irqs), (2, 1 << 2), "second vblank");

    m.cpu.stopped = 1;
    assert_ne!(m.boundary(), 0, "STOP advances to the next event");
    assert_eq!(m.pending_irqs, (1 << 2) | (1 << 3));
}

#[test]
fn idle_yields_to_pending_irq() {
    let mut m = make_machine();
    m.cpu.usp = WORK_USP;
    m.cpu.ssp = WORK_STACK_TOP;
    m.cpu.a[7] = WORK_USP;
    m.cpu.vbr = RAM_BASE;
    m.write32(RAM_BASE + 26 * 4, WORK_IRQ_HANDLER);
    m.cpu.sr = 0;
    m.cpu.pc = TEST_RESET_PC;
    m.idle();
    assert_ne!(m.boundary(), 0, "idle reaches vblank");
    assert_eq!(m.frame, 1);
    assert_ne!(
        m.boundary(),
        0,
        "the requested IRQ2 is taken at the next boundary"
    );
    assert_eq!(m.cpu.pc, WORK_IRQ_HANDLER);
    assert_eq!(
        m.frame, 1,
        "taking the interrupt does not advance device time"
    );
}

#[test]
fn trap_frames() {
    let mut m = make_machine();
    for trap in 0u32..16 {
        m.cpu.pc = WORK_TRAP_CODE;
        m.cpu.sr = 0x2700;
        m.cpu.a[7] = WORK_STACK_TOP;
        m.cpu.vbr = RAM_BASE;
        m.write16(WORK_TRAP_CODE, (0x4e40 | trap) as u16);
        let vector_at = m.cpu.vbr + (32 + trap) * 4;
        m.write32(vector_at, WORK_TRAP_HANDLER);
        let cpu = crate::cpu_abi::cpu_ptr(&mut m);
        // SAFETY: `cpu` is this machine's CPU and its runtime points back at the machine.
        unsafe { crate::cpu_abi::exception_c(cpu, 32 + trap, WORK_TRAP_CODE + 2) };
        assert_eq!(m.cpu.pc, WORK_TRAP_HANDLER, "TRAP #n enters its vector");
        assert_eq!(m.cpu.a[7], WORK_EXCEPTION_SP);
        assert_eq!(m.read16(m.cpu.a[7]), 0x2700);
        assert_eq!(m.read32(m.cpu.a[7] + 2), WORK_TRAP_CODE + 2);
        assert_eq!(m.read16(m.cpu.a[7] + 6), (32 + trap) as u16 * 4);
    }
}

#[test]
fn work_ram_and_rom_memory() {
    let mut m = make_machine();
    m.write32(RAM_BASE + 1, 0x1234_5678);
    assert_eq!(m.read32(RAM_PHYSICAL_END + 1), 0x1234_5678);
    m.write32(RAM_PHYSICAL_END - 2, 0xaabb_ccdd);
    assert_eq!(m.read16(RAM_BASE), 0xccdd);
    assert_eq!(m.read16(RAM_PHYSICAL_END - 2), 0xaabb);
    m.write8(ROM_WRITE_PROBE, 0xff);
    assert_eq!(m.read16(ROM_WRITE_PROBE), 0x702a, "ROM is read-only");
}

#[test]
fn sr_mask_and_watchdog_arming() {
    let mut m = make_machine();
    m.cpu.usp = WORK_USP;
    m.cpu.a[7] = WORK_STACK_TOP;
    m.cpu.sr = 0x2600;
    assert_eq!(m.boundary(), 0);
    assert!(m.cpu.dispatch_deadline > m.cpu.steps);
    let masked_deadline = m.cpu.dispatch_deadline;
    f3_set_sr(&mut m.cpu, 0x2715);
    assert_eq!(
        m.cpu.dispatch_deadline, masked_deadline,
        "raising the IRQ mask preserves the event deadline"
    );
    f3_set_sr(&mut m.cpu, 0);
    assert_eq!(m.cpu.a[7], WORK_USP);
    assert_eq!(m.cpu.ssp, WORK_STACK_TOP);
    assert_eq!(m.cpu.dispatch_deadline, 0);
    m.write8(WATCHDOG, 0);
    assert_eq!(m.cpu.dispatch_deadline, 0);
}

#[test]
fn irq_redirect_and_frame() {
    let mut m = make_machine();
    m.cpu.usp = WORK_USP;
    m.cpu.ssp = WORK_STACK_TOP;
    m.cpu.a[7] = WORK_USP;
    m.cpu.sr = 0;
    m.write32(RAM_BASE + 26 * 4, WORK_IRQ_HANDLER);
    m.cpu.vbr = RAM_BASE;
    m.cpu.pc = TEST_RESET_PC;
    m.cpu.stopped = 1;
    m.pending_irqs = 1 << 2;
    assert_ne!(m.boundary(), 0, "IRQ redirects boundary");
    assert_eq!(m.cpu.pc, WORK_IRQ_HANDLER);
    assert_eq!(m.cpu.stopped, 0);
    assert_eq!(m.cpu.sr & 0x2700, 0x2200);
    assert_eq!(m.cpu.dispatch_deadline, 0);
    assert_eq!(m.cpu.a[7], WORK_EXCEPTION_SP);
    assert_eq!(m.read32(m.cpu.a[7] + 2), TEST_RESET_PC);
    assert_eq!(m.read16(m.cpu.a[7] + 6), 104, "68020 interrupt frame");
}

#[test]
fn master_irq_stacks_both_frames() {
    let mut m = make_machine();
    m.cpu.sr = 0x3015;
    m.cpu.a[7] = WORK_STACK_TOP;
    m.cpu.ssp = WORK_STACK_TOP + 0x100;
    m.cpu.vbr = RAM_BASE;
    m.write32(RAM_BASE + 27 * 4, WORK_IRQ_HANDLER);
    m.pending_irqs = 1 << 3;
    assert_eq!(m.boundary(), 1);
    assert_eq!(m.cpu.pc, WORK_IRQ_HANDLER);
    assert_eq!(m.cpu.sr, 0x2315);
    assert_eq!(m.cpu.msp, WORK_EXCEPTION_SP);
    assert_eq!(m.cpu.a[7], WORK_EXCEPTION_SP + 0x100);
    for (sp, format) in [(m.cpu.msp, 0), (m.cpu.a[7], 0x1000)] {
        assert_eq!(m.read16(sp), 0x3015);
        assert_eq!(m.read32(sp + 2), TEST_RESET_PC);
        assert_eq!(m.read16(sp + 6), format | (27 * 4));
    }
}

#[test]
fn frame_runs_reentrant_native_block_and_propagates_fallback() {
    unsafe extern "C" fn idle_block(cpu: *mut crate::F3Cpu) {
        // SAFETY: dispatch supplies the live CPU for this callback.
        unsafe {
            (*cpu).steps += 1;
            crate::cpu_abi::idle_c(cpu);
        }
    }
    let mut m = make_machine();
    let blocks = [block(TEST_RESET_PC, idle_block)];
    // SAFETY: this block accepts the dispatcher's live CPU and retains no pointers.
    assert_eq!(
        unsafe {
            crate::cpu_abi::register_blocks_c(crate::cpu_abi::cpu_ptr(&mut m), blocks.as_ptr(), 1)
        },
        1
    );
    assert_eq!(m.run_frame(), Ok(true));
    assert_eq!((m.frame, m.cpu.steps), (1, 1));
    assert_eq!(
        m.audio_clock_ticks(),
        m.raster_time(u64::from(FRAME_PIXELS))
    );
    m.cpu.pc = 0x200;
    assert_eq!(
        m.run_frame().unwrap_err(),
        "Untranslated main CPU instruction at PC 0x200"
    );
    assert_eq!(m.frame, 1);
}

#[test]
fn exception_frames() {
    let mut m = make_machine();
    m.cpu.vbr = RAM_BASE;
    m.cpu.a[7] = WORK_EXCEPTION_SP;
    let vector_at = m.cpu.vbr + 5 * 4;
    m.write32(vector_at, WORK_RTE_HANDLER);
    m.cpu.pc = TEST_RESET_PC;
    m.cpu.sr = 0x2700;
    let cpu = crate::cpu_abi::cpu_ptr(&mut m);
    // SAFETY: `cpu` is this machine's CPU.
    unsafe { crate::cpu_abi::exception_c(cpu, 5, TEST_RESET_PC + 2) };
    assert_eq!(m.read16(m.cpu.a[7] + 6), 0x2014);
    assert_eq!(m.read32(m.cpu.a[7] + 8), TEST_RESET_PC);
}

#[test]
fn native_ram_dispatch_requires_matching_payload() {
    let destination = GRAPHICS_BASE;
    let entry = destination + 2;
    let payload = [0xab, 0xcd, 0x4e, 0x75];
    let ranges = [F3RamCodeRange {
        destination,
        length: payload.len() as u32,
        bytes: payload.as_ptr(),
    }];
    let blocks = [block(entry, native)];
    let mut m = make_machine();
    m.cpu.sr = 0x2700;
    assert!(m.register_blocks(&blocks));
    // SAFETY: the payload slice outlives the registration.
    assert!(register_ram_code(&mut m, &ranges));
    for (index, byte) in payload.iter().enumerate() {
        m.write8(destination + index as u32, *byte);
    }
    m.cpu.pc = entry;
    assert_eq!(m.dispatch(), 1);
    assert_eq!(m.cpu.d[0], 99);

    m.write8(destination, 0);
    m.cpu.pc = entry;
    m.cpu.d[0] = 42;
    let _ = m.take_last_error();
    assert_eq!(m.dispatch(), 0);
    assert!(m.last_error().unwrap_or_default().contains("Untranslated"));
    assert_eq!(m.cpu.d[0], 42);
}

#[test]
fn native_dispatch_fallback_and_exclusions() {
    let mut m = make_machine();
    let blocks = [block(TEST_RESET_PC, native)];
    assert!(m.register_blocks(&blocks));
    m.cpu.pc = TEST_RESET_PC;
    m.cpu.sr = 0x2700;
    assert_eq!(m.dispatch(), 1);
    assert_eq!(m.cpu.d[0], 99);

    m.cpu.d[0] = 0xdead_beef;
    m.cpu.sr = 0x2015;
    m.reset_main_cpu();
    assert_eq!(m.cpu.d[0], 0xdead_beef);
    assert_eq!(m.cpu.sr, 0x2715);
    assert_eq!(
        m.cpu.pc, TEST_RESET_PC,
        "reset preserves canonical native D/CCR"
    );

    let _ = m.take_last_error();
    assert_eq!(m.fallback(), 0);
    let error = m.last_error().unwrap_or_default().to_owned();
    assert!(error.contains("0x100"), "{error}");
    assert_eq!(m.cpu.pc, TEST_RESET_PC);
    assert_eq!(m.cpu.d[0], 0xdead_beef);

    let bad = [block(TEST_RESET_PC, native), block(TEST_RESET_PC, native)];
    assert!(!m.register_blocks(&bad), "duplicate PCs rejected");

    let excluded = [F3ExcludedRange {
        start: EXCLUDED_START,
        end: EXCLUDED_END,
        reason: c"synthetic data".as_ptr(),
        evidence: c"fixture-owned words".as_ptr(),
    }];
    // SAFETY: the reason/evidence literals are NUL-terminated and static.
    assert!(register_exclusions(&mut m, &excluded));
    let overlapping = [block(EXCLUDED_START, native)];
    assert!(
        !m.register_blocks(&overlapping),
        "native entries cannot bypass exclusions"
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
        m.fallback();
        let error = m.last_error().unwrap_or_default().to_owned();
        assert!(error.contains("Excluded main CPU"), "{error}");
        assert_eq!(m.cpu.halted, 1);
    }
    m.cpu.pc = EXCLUDED_END;
    m.cpu.halted = 0;
    let _ = m.take_last_error();
    m.fallback();
    assert!(
        m.last_error().unwrap_or_default().contains("Untranslated"),
        "exclusive end is not excluded code"
    );
    assert_eq!(m.read16(EXCLUDED_START), 0);
    // SAFETY: empty ranges never dereference metadata.
    assert!(register_exclusions(&mut m, &[]));
    assert!(m.excluded_code.is_empty());
}

#[test]
fn vblank_deadline_does_not_wrap_after_48_hours() {
    let m = make_machine();
    let pixels = 10_186_259 * u64::from(FRAME_PIXELS);
    assert_eq!(m.raster_time(pixels), 2_765_007_062_654);
}

#[test]
fn watchdog_whole_board_reset() {
    let mut m = make_machine();
    m.cpu.sr = 0x2700;
    m.write8(WATCHDOG, 0); // Kicked at device time zero.
    let vblank = |frame: u64| {
        (frame * u64::from(FRAME_PIXELS) * u64::from(MAIN_CLOCK)).div_ceil(u64::from(PIXEL_CLOCK))
    };
    let deadline = 3 * u64::from(MAIN_CLOCK);
    let mut expected_frame = 1u64;
    while vblank(expected_frame) < deadline && vblank(expected_frame) + IRQ3_DELAY < deadline {
        expected_frame += 1;
    }
    m.audio_set_reset(false);
    m.cpu.pc = WORK_IRQ_HANDLER;
    while m.cpu.pc != TEST_RESET_PC && m.frame <= expected_frame {
        m.idle();
        m.boundary();
    }
    assert_eq!(m.cpu.pc, TEST_RESET_PC);
    assert_eq!(m.frame, expected_frame);
    assert_eq!(m.cpu.dispatch_deadline, 0);
}

#[cfg(feature = "trace_stacked_sr")]
#[test]
fn stacked_sr_trace_follows_mirror_writes() {
    let mut m = make_machine();
    assert!(m.cpu.ram.is_null());
    m.write_stacked_sr(RAM_PHYSICAL_END - 1, 0x2715);
    assert!(m.stacked_sr_low_bytes.contains(0));
    assert_eq!(m.read8(RAM_BASE), 0x15);
    m.write8(RAM_BASE, 0);
    assert!(!m.stacked_sr_low_bytes.contains(0));
}

#[test]
fn f3_ram_window() {
    let mut m = make_machine();
    let cpu = crate::cpu_abi::cpu_ptr(&mut m);
    // SAFETY: `cpu` is this machine's CPU.
    let inside = unsafe { crate::cpu_abi::ram_c(cpu, RAM_BASE + 0x10, 4) };
    assert!(!inside.is_null());
    // SAFETY: the window is four valid work-RAM bytes.
    unsafe {
        for index in 0..4 {
            assert_eq!(*inside.add(index), m.read8(RAM_BASE + 0x10 + index as u32));
        }
    }
    // SAFETY: the same machine owns both address windows.
    let mirror = unsafe { crate::cpu_abi::ram_c(cpu, RAM_PHYSICAL_END + 0x10, 4) };
    assert_eq!(inside, mirror);
    // SAFETY: a noncontiguous window is rejected.
    assert!(unsafe { crate::cpu_abi::ram_c(cpu, RAM_PHYSICAL_END - 2, 4) }.is_null());
    // SAFETY: out-of-range requests never produce a pointer.
    assert!(unsafe { crate::cpu_abi::ram_c(cpu, GRAPHICS_BASE, 4) }.is_null());
}

#[test]
fn excluded_range_rejects_bad_metadata() {
    let mut m = make_machine();
    let nulls = [F3ExcludedRange {
        start: 0x200,
        end: 0x204,
        reason: std::ptr::null::<c_char>(),
        evidence: c"x".as_ptr(),
    }];
    // SAFETY: the null reason is checked before any dereference.
    assert!(!register_exclusions(&mut m, &nulls));
    let empty = [F3ExcludedRange {
        start: 0x200,
        end: 0x204,
        reason: c"".as_ptr(),
        evidence: c"x".as_ptr(),
    }];
    // SAFETY: both literals are NUL-terminated.
    assert!(!register_exclusions(&mut m, &empty));
    let odd = [F3ExcludedRange {
        start: 0x201,
        end: 0x204,
        reason: c"r".as_ptr(),
        evidence: c"e".as_ptr(),
    }];
    // SAFETY: both literals are NUL-terminated.
    assert!(!register_exclusions(&mut m, &odd));
}

#[test]
fn ram_code_validation() {
    let mut m = make_machine();
    let payload = [0u8; 4];
    let ok = [F3RamCodeRange {
        destination: RAM_BASE,
        length: 4,
        bytes: payload.as_ptr(),
    }];
    // SAFETY: the payload lives for the call.
    assert!(register_ram_code(&mut m, &ok));
    let odd = [F3RamCodeRange {
        destination: RAM_BASE,
        length: 3,
        bytes: payload.as_ptr(),
    }];
    // SAFETY: the payload lives for the call.
    assert!(!register_ram_code(&mut m, &odd));
    let outside = [F3RamCodeRange {
        destination: PALETTE_END,
        length: 4,
        bytes: payload.as_ptr(),
    }];
    // SAFETY: the payload lives for the call.
    assert!(!register_ram_code(&mut m, &outside));
    let unsorted = [
        F3RamCodeRange {
            destination: RAM_BASE + 8,
            length: 2,
            bytes: payload.as_ptr(),
        },
        F3RamCodeRange {
            destination: RAM_BASE,
            length: 4,
            bytes: payload.as_ptr(),
        },
    ];
    // SAFETY: the payload lives for the call.
    assert!(!register_ram_code(&mut m, &unsorted));
}

extern "C" fn reentrant_bus_and_window_block(cpu: *mut crate::F3Cpu) {
    // SAFETY: `cpu` is the live `F3Cpu` passed to a generated block by `dispatch_raw`.
    unsafe {
        assert!(
            (*cpu).ram.is_null(),
            "dispatch must not clobber deliberately nulled cpu.ram"
        );
        assert!(
            !(*cpu).ram_writer.is_null(),
            "dispatch must not clobber custom cpu.ram_writer"
        );
        crate::cpu_abi::write32_c(cpu, RAM_BASE + 0x80, 0xdead_beef);
        (*cpu).d[0] = crate::cpu_abi::read32_c(cpu, RAM_BASE + 0x80);
        (*cpu).halted = 1;
    }
}

#[test]
fn dispatch_preserves_ram_writer_and_supports_reentrant_bus_calls() {
    let mut m = make_machine();
    let block = [F3Block {
        address: TEST_RESET_PC,
        execute: Some(reentrant_bus_and_window_block),
    }];
    assert!(m.register_blocks(&block));
    let mut sentinel_writer_slot = 0u32;
    let sentinel_ptr = &raw mut sentinel_writer_slot;
    m.cpu.pc = TEST_RESET_PC;
    m.cpu.ram = std::ptr::null_mut();
    m.cpu.ram_writer = sentinel_ptr;

    let cpu = crate::cpu_abi::cpu_ptr(&mut m);
    // SAFETY: `cpu` belongs to `m` and is valid for this dispatch call.
    let status = unsafe { crate::cpu_abi::dispatch_c(cpu) };
    assert_eq!(status, 0);
    assert_eq!(m.cpu.d[0], 0xdead_beef);
    assert_eq!(m.read32(RAM_BASE + 0x80), 0xdead_beef);
    assert!(m.cpu.ram.is_null());
    assert_eq!(m.cpu.ram_writer, sentinel_ptr);
}

extern "C" fn clean_halt_block(cpu: *mut crate::F3Cpu) {
    // SAFETY: `cpu` is valid for the duration of the generated block call.
    unsafe {
        (*cpu).halted = 1;
    }
}

#[test]
fn run_frame_error_skips_audio_finish_while_normal_halt_finishes_audio() {
    let prime_one_held_frame = |m: &mut Machine| {
        m.audio_set_reset(false);
        m.next_event();
        m.audio_finish_frame();
        // Flush the audio worker without draining PCM so frame 0 sits generated-but-held-back.
        let mut none = [];
        assert_eq!(m.audio_render(&mut none, 0), 0);
        // Advance time for the next frame; still nothing released until a second finish_frame().
        m.next_event();
        let mut probe = [0i16; 64];
        assert_eq!(m.audio_render_ready(&mut probe, 32), 0);
    };

    // Fatal fallback error (no registered block at PC): must return Err without finishing audio.
    let mut err_machine = make_machine();
    prime_one_held_frame(&mut err_machine);
    assert!(err_machine.run_frame().is_err());
    let mut err_pcm = [0i16; 2048];
    assert_eq!(
        err_machine.audio_render_ready(&mut err_pcm, 1024),
        0,
        "failed run_frame must not call audio_finish_frame()"
    );

    // Clean halt via a registered block: returns Ok(false) and finishes the audio frame,
    // immediately releasing the previously held frame.
    let mut halt_machine = make_machine();
    let block = [F3Block {
        address: TEST_RESET_PC,
        execute: Some(clean_halt_block),
    }];
    assert!(halt_machine.register_blocks(&block));
    prime_one_held_frame(&mut halt_machine);
    assert_eq!(halt_machine.run_frame(), Ok(false));
    let mut halt_pcm = [0i16; 2048];
    assert!(
        halt_machine.audio_render_ready(&mut halt_pcm, 1024) > 0,
        "cleanly halted run_frame must still call audio_finish_frame()"
    );
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(16))]

    // RapidCheck property: Work RAM 32-bit writes are identically readable from the mirror offset.
    #[test]
    fn work_ram_mirror_round_trip(offset in 0u32..(0x20000u32 / 4), value in proptest::prelude::any::<u32>()) {
        with_shared_machine(|m| -> proptest::test_runner::TestCaseResult {
            let offset = offset * 4;
            m.write32(RAM_BASE + offset, value);
            proptest::prop_assert_eq!(m.read32(RAM_PHYSICAL_END + offset), value);
            Ok(())
        })?;
    }

    // RapidCheck property: Wide 16/32-bit reads match the byte-lane concatenation in RAM.
    #[test]
    fn wide_bus_reads_match_byte_lanes(offset in 0u32..(0x1ff00u32 / 4)) {
        with_shared_machine(|m| -> proptest::test_runner::TestCaseResult {
            let a = RAM_BASE + offset * 4;
            let expected16 = u16::from_be_bytes([m.read8(a), m.read8(a + 1)]);
            let expected32 = (u32::from(m.read8(a)) << 24)
                | (u32::from(m.read8(a + 1)) << 16)
                | (u32::from(m.read8(a + 2)) << 8)
                | u32::from(m.read8(a + 3));
            proptest::prop_assert_eq!(m.read16(a), expected16);
            proptest::prop_assert_eq!(m.read32(a), expected32);
            Ok(())
        })?;
    }
}
