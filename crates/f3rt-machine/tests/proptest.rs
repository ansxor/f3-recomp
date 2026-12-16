//! Model-based property tests over the public `f3rt_machine` API.
//!
//! These extend the RapidCheck properties retired from `runtime/tests/cpu.cpp` to the bus map, the
//! lazy-CC ABI, stack banks, native block registration, exclusions, RAM code, canonical save state,
//! coin counters, and the event/IRQ/exception scheduler.

use std::cell::RefCell;
use std::collections::BTreeMap;

use proptest::prelude::*;

use f3rt_machine::cpu_abi::{
    F3_CC_OP_ADD, F3_CC_OP_CMP, F3_CC_OP_LOGIC, F3_CC_OP_NONE, F3_CC_OP_SUB, F3_CCR_C, F3_CCR_N,
    F3_CCR_V, F3_CCR_X, F3_CCR_Z, F3Cpu, f3_cc_flush, f3_set_sr, register_blocks_c,
};
use f3rt_machine::memory_map::{
    COIN_BANK0, COIN_BANK1, CONTROL_BASE, EEPROM_PINS, GRAPHICS_BASE, GRAPHICS_END,
    MAIN_SOUND_BANKSWITCH_BASE, MAIN_SOUND_BANKSWITCH_END, PALETTE_END, RAM_BASE, RAM_END,
    RAM_PHYSICAL_END, ROM_END, SHARED_BASE, SHARED_END, SOUND_RAM_HIGH_END, SOUND_RESET_ASSERT,
    SOUND_RESET_RELEASE, TIMER_CONTROL, WATCHDOG,
};
use f3rt_machine::state_io::{
    CANONICAL_F3CPU_BYTES, CANONICAL_MACHINE_CLOCKS_BYTES, CanonicalF3Cpu, CanonicalMachineClocks,
    validate_canonical_cpu,
};
use f3rt_machine::{ExcludedRange, F3Block, InputConfig, Machine, MachineConfig, RamCode};

#[path = "proptest/timeline.rs"]
mod timeline;

fn fixture() -> MachineConfig {
    let mut roms = MachineConfig {
        name: "proptest".to_owned(),
        input: InputConfig::default(),
        ..MachineConfig::default()
    };
    roms.main = vec![0; 0x200000];
    roms.sprites = vec![0; 128];
    roms.sprites_hi = vec![0; 64];
    roms.tiles = vec![0; 128];
    roms.tiles_hi = vec![0; 64];
    roms.sound = vec![0; 0x80000];
    roms.samples = vec![0; 0x100000];
    const SOUND_RESET: [u8; 4] = [0x00, 0xc1, 0x08, 0x9e];
    const ESP_POINTERS: [u8; 12] = [
        0x00, 0xc1, 0xc8, 0x36, 0x00, 0xc1, 0xc4, 0xe2, 0x00, 0xc1, 0xc4, 0xe2,
    ];
    roms.sound[4..8].copy_from_slice(&SOUND_RESET);
    roms.sound[0x1c3a2..0x1c3ae].copy_from_slice(&ESP_POINTERS);
    roms.main[1] = 0x41;
    roms.main[2] = 0xff;
    roms.main[3] = 0xf0;
    roms.main[6] = 1;
    roms.main[0x100] = 0x70;
    roms.main[0x101] = 0x2a;
    roms.sound[0x20002] = 0x10;
    roms.sound[0x21002] = 0x04;
    roms.samples[0x2468a] = 0x45;
    roms.samples[0x2468b] = 0x67;
    roms
}

struct SharedFixture {
    machine: Machine,
    pristine: Vec<u8>,
}

impl SharedFixture {
    fn new() -> Self {
        let mut machine = Machine::new(fixture()).expect("fixture machine");
        let mut pristine = vec![0u8; machine.state_size()];
        machine.save_state(&mut pristine).expect("pristine save");
        Self { machine, pristine }
    }

    fn restore_pristine(&mut self) {
        self.machine.sound_bankswitch = false;
        self.machine.sprite_writers = None;
        assert!(self.machine.set_exclusions(Vec::new()));
        assert!(self.machine.set_ram_code(Vec::new()));
        let cpu = f3rt_machine::cpu_abi::cpu_ptr(&mut self.machine);
        // SAFETY: empty block table is always valid and clears prior registrations.
        assert_eq!(unsafe { register_blocks_c(cpu, std::ptr::null(), 0) }, 1);
        self.machine
            .load_state(&self.pristine)
            .expect("pristine load");
        let _ = self.machine.take_last_error();
    }
}

thread_local! {
    static FIXTURE: RefCell<Option<SharedFixture>> = const { RefCell::new(None) };
}

/// Run `body` against a thread-local `Machine` restored to a pristine baseline snapshot before
/// every case so no state leaks between property cases or shrunk counterexamples.
fn with_machine<R>(body: impl FnOnce(&mut Machine) -> R) -> R {
    FIXTURE.with(|cell| {
        let mut slot = cell.borrow_mut();
        let shared = slot.get_or_insert_with(SharedFixture::new);
        shared.restore_pristine();
        body(&mut shared.machine)
    })
}

// ---------------------------------------------------------------------------
// 1. Lazy condition code materialization (independent widened-integer oracle).
// ---------------------------------------------------------------------------

fn arb_edge_u32() -> impl Strategy<Value = u32> {
    prop_oneof![
        any::<u32>(),
        prop::sample::select(vec![
            0x0000_0000u32,
            0x0000_0001,
            0x0000_007f,
            0x0000_0080,
            0x0000_00ff,
            0x0000_0100,
            0x0000_7fff,
            0x0000_8000,
            0x0000_ffff,
            0x0001_0000,
            0x7fff_ffff,
            0x8000_0000,
            0xffff_ffff,
        ]),
    ]
}

fn sign_extend(value: u32, bits: u32) -> i64 {
    let shift = 64 - bits;
    ((u64::from(value) << shift) as i64) >> shift
}

fn width_bounds(width: u8) -> (u32, u64, i64, i64) {
    let bits = match width {
        1 => 8u32,
        2 => 16u32,
        _ => 32u32,
    };
    let mask = (1u64 << bits) - 1;
    let smin = -(1i64 << (bits - 1));
    let smax = (1i64 << (bits - 1)) - 1;
    (bits, mask, smin, smax)
}

/// Compute 68EC020 N/Z/V/C/X from true mathematical widened signed/unsigned arithmetic rather than
/// reusing production bit-twiddling formulas.
fn math_oracle_ccr(sr: u16, op: u8, width: u8, src: u32, dst: u32) -> (u32, u16) {
    let (bits, mask, smin, smax) = width_bounds(width);
    let src_u = u64::from(src) & mask;
    let dst_u = u64::from(dst) & mask;
    let src_s = sign_extend(src, bits);
    let dst_s = sign_extend(dst, bits);
    let mut ccr = 0u16;

    let res = match op {
        F3_CC_OP_LOGIC => {
            let res = dst.wrapping_add(src ^ 0x5a5a_5a5a); // arbitrary value tested by LOGIC
            let res_u = u64::from(res) & mask;
            ccr = sr & F3_CCR_X;
            if res_u == 0 {
                ccr |= F3_CCR_Z;
            }
            if sign_extend(res, bits) < 0 {
                ccr |= F3_CCR_N;
            }
            res
        }
        F3_CC_OP_ADD => {
            let sum_u = dst_u + src_u;
            let sum_s = dst_s + src_s;
            let res = dst.wrapping_add(src);
            if sum_u > mask {
                ccr |= F3_CCR_C | F3_CCR_X;
            }
            if sum_s < smin || sum_s > smax {
                ccr |= F3_CCR_V;
            }
            if (sum_u & mask) == 0 {
                ccr |= F3_CCR_Z;
            }
            if sign_extend(res, bits) < 0 {
                ccr |= F3_CCR_N;
            }
            res
        }
        F3_CC_OP_SUB => {
            let diff_s = dst_s - src_s;
            let res = dst.wrapping_sub(src);
            if dst_u < src_u {
                ccr |= F3_CCR_C | F3_CCR_X;
            }
            if diff_s < smin || diff_s > smax {
                ccr |= F3_CCR_V;
            }
            if (u64::from(res) & mask) == 0 {
                ccr |= F3_CCR_Z;
            }
            if sign_extend(res, bits) < 0 {
                ccr |= F3_CCR_N;
            }
            res
        }
        F3_CC_OP_CMP => {
            let diff_s = dst_s - src_s;
            let res = dst.wrapping_sub(src);
            ccr = sr & F3_CCR_X;
            if dst_u < src_u {
                ccr |= F3_CCR_C;
            }
            if diff_s < smin || diff_s > smax {
                ccr |= F3_CCR_V;
            }
            if (u64::from(res) & mask) == 0 {
                ccr |= F3_CCR_Z;
            }
            if sign_extend(res, bits) < 0 {
                ccr |= F3_CCR_N;
            }
            res
        }
        _ => return (dst, sr),
    };
    (res, (sr & !0x1f) | ccr)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    #[test]
    fn cc_flush_matches_68ec020_arithmetic_oracle(
        op in 0u8..=4,
        width in prop_oneof![Just(1u8), Just(2u8), Just(4u8)],
        src in arb_edge_u32(),
        dst in arb_edge_u32(),
        sr in any::<u16>(),
    ) {
        let (res, expected_sr) = math_oracle_ccr(sr, op, width, src, dst);
        let mut cpu = F3Cpu {
            sr,
            cc_op: op,
            cc_width: width,
            cc_src: src,
            cc_dst: dst,
            cc_result: res,
            ..F3Cpu::default()
        };
        f3_cc_flush(&mut cpu);
        prop_assert_eq!(cpu.cc_op, F3_CC_OP_NONE);
        prop_assert_eq!(
            cpu.sr,
            expected_sr,
            "op={} width={} src={:#x} dst={:#x} res={:#x} sr={:#06x}",
            op,
            width,
            src,
            dst,
            res,
            sr
        );
        prop_assert_eq!(cpu.sr & !0x1f, sr & !0x1f, "upper SR bits must be preserved");

        let flushed = cpu;
        f3_cc_flush(&mut cpu);
        prop_assert_eq!(cpu.sr, flushed.sr, "f3_cc_flush must be idempotent");
        prop_assert_eq!(cpu.cc_op, F3_CC_OP_NONE);
    }
}

// ---------------------------------------------------------------------------
// 2. Stack bank switching and SR masking (independent 3-logical-stack model).
// ---------------------------------------------------------------------------

/// Models the 68EC020's three logical stack pointers (`[USP, ISP, MSP]`) selected by `(S, M)`.
/// `cpu.a[7]` always mirrors the active logical stack; inactive logical stacks live in their
/// shadow fields (`cpu.usp`, `cpu.ssp`, `cpu.msp`).
#[derive(Clone, Copy, Debug)]
struct LogicalStacks {
    stacks: [u32; 3],
    sr: u16,
    deadline: u64,
}

fn active_bank(sr: u16) -> usize {
    match (sr & 0x2000 != 0, sr & 0x1000 != 0) {
        (false, _) => 0,    // User (USP)
        (true, false) => 1, // Supervisor Interrupt (ISP / ssp)
        (true, true) => 2,  // Supervisor Master (MSP)
    }
}

impl LogicalStacks {
    fn from_cpu(cpu: &F3Cpu) -> Self {
        let mut stacks = [cpu.usp, cpu.ssp, cpu.msp];
        stacks[active_bank(cpu.sr)] = cpu.a[7];
        Self {
            stacks,
            sr: cpu.sr,
            deadline: cpu.dispatch_deadline,
        }
    }

    fn set_active_a7(&mut self, value: u32) {
        self.stacks[active_bank(self.sr)] = value;
    }

    fn set_shadow(&mut self, bank: usize, value: u32) {
        if active_bank(self.sr) != bank {
            self.stacks[bank] = value;
        }
    }

    fn set_sr(&mut self, new_sr: u16) {
        let masked = new_sr & 0xf71f;
        let old_ipl = (self.sr >> 8) & 7;
        let new_ipl = (masked >> 8) & 7;
        if new_ipl < old_ipl {
            self.deadline = 0;
        }
        self.sr = masked;
    }

    fn check_cpu(self, cpu: &F3Cpu) -> Result<(), TestCaseError> {
        let active = active_bank(self.sr);
        prop_assert_eq!(cpu.sr, self.sr);
        prop_assert_eq!(cpu.a[7], self.stacks[active], "active A7 mismatch");
        if active != 0 {
            prop_assert_eq!(cpu.usp, self.stacks[0], "inactive USP mismatch");
        }
        if active != 1 {
            prop_assert_eq!(cpu.ssp, self.stacks[1], "inactive ISP/SSP mismatch");
        }
        if active != 2 {
            prop_assert_eq!(cpu.msp, self.stacks[2], "inactive MSP mismatch");
        }
        prop_assert_eq!(cpu.dispatch_deadline, self.deadline);
        prop_assert_eq!(cpu.cc_op, F3_CC_OP_NONE);
        Ok(())
    }
}

#[derive(Clone, Copy, Debug)]
enum SrStep {
    WriteA7(u32),
    WriteInactiveShadow(usize, u32),
    SetSr(u16),
    SetDeadline(u64),
    SetPendingCc(u8),
}

fn arb_sr_step() -> impl Strategy<Value = SrStep> {
    prop_oneof![
        any::<u32>().prop_map(SrStep::WriteA7),
        (0usize..3, any::<u32>()).prop_map(|(b, v)| SrStep::WriteInactiveShadow(b, v)),
        any::<u16>().prop_map(SrStep::SetSr),
        any::<u64>().prop_map(SrStep::SetDeadline),
        (1u8..=4).prop_map(SrStep::SetPendingCc),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn set_sr_matches_logical_stack_model(
        usp in any::<u32>(),
        ssp in any::<u32>(),
        msp in any::<u32>(),
        a7 in any::<u32>(),
        sr in any::<u16>(),
        deadline in any::<u64>(),
        steps in proptest::collection::vec(arb_sr_step(), 1..32),
    ) {
        let mut cpu = F3Cpu {
            usp,
            ssp,
            msp,
            sr: sr & 0xf71f,
            dispatch_deadline: deadline,
            ..F3Cpu::default()
        };
        cpu.a[7] = a7;
        let mut model = LogicalStacks::from_cpu(&cpu);
        for step in steps {
            match step {
                SrStep::WriteA7(v) => {
                    cpu.a[7] = v;
                    model.set_active_a7(v);
                }
                SrStep::WriteInactiveShadow(bank, v) => {
                    match bank {
                        0 => cpu.usp = v,
                        1 => cpu.ssp = v,
                        _ => cpu.msp = v,
                    }
                    model.set_shadow(bank, v);
                }
                SrStep::SetDeadline(d) => {
                    cpu.dispatch_deadline = d;
                    model.deadline = d;
                }
                SrStep::SetPendingCc(op) => {
                    cpu.cc_op = op;
                    cpu.cc_width = 4;
                }
                SrStep::SetSr(new_sr) => {
                    f3_set_sr(&mut cpu, new_sr);
                    model.set_sr(new_sr);
                    model.check_cpu(&cpu)?;
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 3. Wide bus reads/writes versus ordered byte lanes (including side effects).
// ---------------------------------------------------------------------------

const BOUNDARIES: [u32; 19] = [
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
    MAIN_SOUND_BANKSWITCH_BASE,
    MAIN_SOUND_BANKSWITCH_END,
];

const UNMAPPED: [u32; 6] = [0x200000, 0x300000, 0x4a0020, 0x500000, 0x640000, 0xc00800];

fn arb_bus_address() -> impl Strategy<Value = u32> {
    prop_oneof![
        any::<u32>(),
        (0usize..BOUNDARIES.len(), -7i32..=7i32)
            .prop_map(|(index, delta)| BOUNDARIES[index].wrapping_add(delta as u32)),
        // Explicitly hit sprite RAM and sound bankswitch windows.
        (0u32..0x10000u32).prop_map(|off| GRAPHICS_BASE + off),
        (MAIN_SOUND_BANKSWITCH_BASE..MAIN_SOUND_BANKSWITCH_END),
    ]
}

fn lane16(m: &Machine, address: u32) -> u16 {
    u16::from_be_bytes([m.read8(address), m.read8(address.wrapping_add(1))])
}

fn lane32(m: &Machine, address: u32) -> u32 {
    (0..4).fold(0u32, |acc, index| {
        (acc << 8) | u32::from(m.read8(address.wrapping_add(index)))
    })
}

fn write_lanes16(m: &mut Machine, address: u32, value: u16) {
    m.write8(address, (value >> 8) as u8);
    m.write8(address.wrapping_add(1), value as u8);
}

fn write_lanes32(m: &mut Machine, address: u32, value: u32) {
    for index in 0..4 {
        m.write8(
            address.wrapping_add(index),
            (value >> (24 - index * 8)) as u8,
        );
    }
}

fn seed_regions(m: &mut Machine, mut state: u64) {
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state as u8
    };
    for byte in m.ram.iter_mut() {
        *byte = next();
    }
    for byte in m.palette.iter_mut() {
        *byte = next();
    }
    for byte in m.graphics.iter_mut() {
        *byte = next();
    }
    for byte in m.control.iter_mut() {
        *byte = next();
    }
    for byte in m.shared.iter_mut() {
        *byte = next();
    }
}

fn expected_sound_bank(address: u32) -> u32 {
    let a = address & 0x00ff_ffff;
    let word_index = ((a - MAIN_SOUND_BANKSWITCH_BASE) >> 1) & 0x1f;
    if word_index >= 8 {
        word_index - 8
    } else {
        word_index
    }
}

#[derive(Debug, PartialEq, Eq)]
struct BusOutcome {
    reads: Vec<(u16, u32)>,
    state: Vec<u8>,
    sprite_writers: Vec<u32>,
    #[cfg(feature = "trace_stacked_sr")]
    stacked_sr: Vec<bool>,
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    #[test]
    fn wide_bus_matches_byte_lanes_with_side_effects(
        ops in proptest::collection::vec(
            (arb_bus_address(), any::<u16>(), any::<u32>(), any::<u32>()),
            1..=8,
        ),
        seed in any::<u64>(),
        bankswitch in any::<bool>(),
        release_audio in any::<bool>(),
    ) {
        let (wide, bytes) = with_machine(|m| {
            seed_regions(m, seed);
            m.sound_bankswitch = bankswitch;
            for &address in &UNMAPPED {
                assert_eq!(m.read8(address), 0xff, "unmapped byte at {address:#010x}");
                assert_eq!(m.read16(address), 0xffff);
                assert_eq!(m.read32(address), 0xffff_ffff);
            }
            m.write8(0x100, 0xff);
            assert_eq!(m.read8(0x100), 0x70, "ROM writes are ignored");

            let size = m.state_size();
            let mut baseline = vec![0u8; size];
            m.save_state(&mut baseline).expect("baseline save");

            let run_pass = |m: &mut Machine, use_wide: bool| -> BusOutcome {
                m.load_state(&baseline).expect("baseline load");
                m.sound_bankswitch = bankswitch;
                m.sprite_writers = None;
                m.enable_sprite_writers();
                m.audio_set_reset(!release_audio);

                #[cfg(feature = "trace_stacked_sr")]
                let tracked_offsets: Vec<usize> = ops
                    .iter()
                    .map(|(a, _, _, _)| (a & 0x1fffe) as usize)
                    .collect();
                #[cfg(feature = "trace_stacked_sr")]
                for &off in &tracked_offsets {
                    m.write_stacked_sr(RAM_BASE + off as u32, 0x2700);
                }

                let mut reads = Vec::with_capacity(ops.len() * 3);
                for &(address, value16, value32, pc) in &ops {
                    m.cpu.pc = pc;
                    if use_wide {
                        reads.push((m.read16(address), m.read32(address)));
                        m.write16(address, value16);
                        reads.push((m.read16(address), m.read32(address)));
                        m.write32(address, value32);
                        let shifted = address.wrapping_add(1);
                        reads.push((m.read16(shifted), m.read32(shifted)));
                    } else {
                        reads.push((lane16(m, address), lane32(m, address)));
                        write_lanes16(m, address, value16);
                        reads.push((lane16(m, address), lane32(m, address)));
                        write_lanes32(m, address, value32);
                        let shifted = address.wrapping_add(1);
                        reads.push((lane16(m, shifted), lane32(m, shifted)));
                    }
                }
                let mut state = vec![0u8; size];
                m.save_state(&mut state).expect("pass save");
                let sprite_writers = m.installed_sprite_writers().to_vec();
                #[cfg(feature = "trace_stacked_sr")]
                let stacked_sr = tracked_offsets
                    .iter()
                    .map(|&off| m.stacked_sr_low_bytes.contains((off + 1) & 0x1ffff))
                    .collect();
                BusOutcome {
                    reads,
                    state,
                    sprite_writers,
                    #[cfg(feature = "trace_stacked_sr")]
                    stacked_sr,
                }
            };

            let wide = run_pass(m, true);
            let bytes = run_pass(m, false);
            (wide, bytes)
        });

        prop_assert_eq!(&wide.reads, &bytes.reads, "wide and byte-lane reads diverge");
        prop_assert_eq!(
            &wide.sprite_writers,
            &bytes.sprite_writers,
            "sprite_writers attribution diverged between wide and byte-lane writes"
        );
        #[cfg(feature = "trace_stacked_sr")]
        prop_assert_eq!(
            &wide.stacked_sr,
            &bytes.stacked_sr,
            "trace_stacked_sr invalidation diverged between wide and byte-lane writes"
        );
        prop_assert!(
            wide.state == bytes.state,
            "wide and byte-lane writes leave different machine state"
        );
    }

    #[test]
    fn sound_bankswitch_addresses_match_bank_index_oracle(
        addr_a in MAIN_SOUND_BANKSWITCH_BASE..MAIN_SOUND_BANKSWITCH_END,
        addr_b in MAIN_SOUND_BANKSWITCH_BASE..MAIN_SOUND_BANKSWITCH_END,
        val in any::<u16>(),
    ) {
        let bank_a = expected_sound_bank(addr_a);
        let bank_b = expected_sound_bank(addr_b);
        with_machine(|m| {
            m.sound_bankswitch = true;
            m.audio_set_reset(false);
            let mut baseline = vec![0u8; m.state_size()];
            m.save_state(&mut baseline).expect("baseline save");

            // Same logical bank must produce identical audio snapshot regardless of alias offset.
            m.load_state(&baseline).unwrap();
            m.write8(addr_a, val as u8);
            let mut state_a = vec![0u8; baseline.len()];
            m.save_state(&mut state_a).unwrap();

            m.load_state(&baseline).unwrap();
            m.write8(addr_b, val as u8);
            let mut state_b = vec![0u8; baseline.len()];
            m.save_state(&mut state_b).unwrap();

            if bank_a == bank_b {
                assert_eq!(state_a, state_b, "aliases mapping to bank {bank_a} must agree");
            }
            // Wide 16-bit write at even bankswitch address must match byte-lane write.
            let even = addr_a & !1;
            m.load_state(&baseline).unwrap();
            m.write16(even, val);
            let mut wide16 = vec![0u8; baseline.len()];
            m.save_state(&mut wide16).unwrap();

            m.load_state(&baseline).unwrap();
            write_lanes16(m, even, val);
            let mut lanes16 = vec![0u8; baseline.len()];
            m.save_state(&mut lanes16).unwrap();
            assert_eq!(wide16, lanes16);
        });
    }
}

// ---------------------------------------------------------------------------
// 4. Native block registration, dense/sparse/multi-page runs, exclusions & RAM code.
// ---------------------------------------------------------------------------

unsafe extern "C" fn block_hit_a(cpu: *mut F3Cpu) {
    // SAFETY: dispatch supplies the live CPU for this machine.
    unsafe {
        (*cpu).d[0] = 0xa1;
        (*cpu).pc = (*cpu).pc.wrapping_add(2);
        (*cpu).steps = (*cpu).steps.wrapping_add(1);
    }
}

unsafe extern "C" fn block_hit_b(cpu: *mut F3Cpu) {
    // SAFETY: dispatch supplies the live CPU for this machine.
    unsafe {
        (*cpu).d[0] = 0xb2;
        (*cpu).pc = (*cpu).pc.wrapping_add(2);
        (*cpu).steps = (*cpu).steps.wrapping_add(1);
    }
}

fn block(address: u32, marker: u32) -> F3Block {
    let execute: unsafe extern "C" fn(*mut F3Cpu) = if marker == 0xa1 {
        block_hit_a
    } else {
        block_hit_b
    };
    F3Block {
        address,
        execute: Some(execute),
    }
}

/// Generates mixed block tables combining contiguous dense runs (exercising `NativePage::dense`),
/// holes, multi-page crossings (around 4 KiB page boundaries), and sparse entries.
fn arb_block_table() -> impl Strategy<Value = Vec<(u32, u32)>> {
    (
        proptest::collection::vec((0u32..0x100000u32, any::<bool>()), 0..24),
        proptest::collection::vec((0u32..0x200u32, 1u32..16, any::<bool>()), 0..4),
    )
        .prop_map(|(sparse, dense_runs)| {
            let mut entries: Vec<(u32, u32)> = sparse
                .into_iter()
                .map(|(address, upper)| (address * 2, if upper { 0xa1 } else { 0xb2 }))
                .collect();
            for (page, len, upper) in dense_runs {
                // Start near a 4 KiB page boundary to cross pages and test dense vs non-dense.
                let start = (page * 0x1000).saturating_sub(6) & !1;
                for i in 0..len {
                    let addr = start + i * 2;
                    if addr < ROM_END {
                        entries.push((addr, if (i & 1 == 0) ^ upper { 0xa1 } else { 0xb2 }));
                    }
                }
            }
            entries.sort_by_key(|entry| entry.0);
            entries.dedup_by_key(|entry| entry.0);
            entries
        })
}

fn register_blocks(m: &mut Machine, blocks: &[F3Block]) -> bool {
    let cpu = f3rt_machine::cpu_abi::cpu_ptr(m);
    // SAFETY: `blocks` is readable for its length and `cpu` belongs to this machine.
    unsafe { register_blocks_c(cpu, blocks.as_ptr(), blocks.len()) != 0 }
}

fn dispatch_at(m: &mut Machine, pc: u32) -> (i32, u32, u32) {
    m.cpu.pc = pc;
    m.cpu.d[0] = 0;
    m.cpu.sr = 0x2700;
    m.cpu.stopped = 0;
    m.cpu.halted = 0;
    m.cpu.steps = 0;
    let _ = m.take_last_error();
    let result = m.dispatch();
    (result, m.cpu.pc, m.cpu.d[0])
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn block_registration_exclusions_and_ram_code_match_reference(
        table in arb_block_table(),
        probes in proptest::collection::vec(any::<u32>(), 0..16),
        extra in proptest::collection::vec(0u32..0x100000u32, 0..8),
        ram_offset in (0u32..0x1ff00u32).prop_map(|o| o & !1),
        ram_payload in proptest::collection::vec(any::<u8>(), 2..=12)
            .prop_map(|mut v| { if v.len() % 2 == 1 { v.push(0); } v }),
        mutate_index in any::<usize>(),
    ) {
        with_machine(|m| {
            m.pending_irqs = 0;
            let blocks: Vec<F3Block> = table
                .iter()
                .map(|&(address, marker)| block(address, marker))
                .collect();
            let model: BTreeMap<u32, u32> = table.iter().copied().collect();
            assert!(register_blocks(m, &blocks), "sorted even table must register");

            let check_all = |m: &mut Machine, pcs: &[u32]| {
                for &pc in pcs {
                    let (result, pc_after, d0) = dispatch_at(m, pc);
                    match model.get(&pc) {
                        Some(&marker) if pc < ROM_END => {
                            assert_eq!(result, 1, "registered PC {pc:#010x} must execute");
                            assert_eq!(d0, marker, "entry marker at {pc:#010x}");
                            assert_eq!(pc_after, pc + 2);
                        }
                        _ => {
                            assert_eq!(result, 0, "unregistered PC {pc:#010x} must fall back");
                            assert_eq!(d0, 0);
                            assert_eq!(pc_after, pc);
                        }
                    }
                }
            };

            let mut pcs = probes;
            pcs.extend(table.iter().map(|entry| entry.0));
            pcs.extend(extra.iter().map(|value| value * 2));
            pcs.extend([0, 2, 0xffe, 0x1000, ROM_END - 2, ROM_END, ROM_END + 2, u32::MAX - 1]);
            check_all(m, &pcs);

            // Attempt multiple invalid replacements; EVERY previously registered entry must survive.
            let invalid = [
                vec![block(0, 0xa1), block(0, 0xb2)],
                vec![block(2, 0xa1), block(0, 0xb2)],
                vec![block(1, 0xa1)],
                vec![F3Block {
                    address: 0,
                    execute: None,
                }],
            ];
            for attempt in &invalid {
                assert!(
                    !register_blocks(m, attempt),
                    "invalid table must be rejected"
                );
            }
            let cpu = f3rt_machine::cpu_abi::cpu_ptr(m);
            // SAFETY: a null table with a nonzero count is rejected before any dereference.
            assert_eq!(unsafe { register_blocks_c(cpu, std::ptr::null(), 1) }, 0);
            check_all(m, &pcs);

            // Exclusions overlapping any registered block must be rejected; non-overlapping must
            // succeed and prevent future overlapping block registrations.
            if let Some(&(first_pc, _)) = table.first() {
                assert!(!m.set_exclusions(vec![ExcludedRange {
                    start: first_pc,
                    end: first_pc + 2,
                    reason: "overlap".to_owned(),
                    evidence: "proptest".to_owned(),
                }]));
            }
            // Find an unregistered even slot in ROM for a valid exclusion.
            if let Some(gap_pc) = (0u32..0x2000).step_by(2).find(|pc| !model.contains_key(pc)) {
                assert!(m.set_exclusions(vec![ExcludedRange {
                    start: gap_pc,
                    end: gap_pc + 2,
                    reason: "gap".to_owned(),
                    evidence: "proptest".to_owned(),
                }]));
                assert!(!register_blocks(m, &[block(gap_pc, 0xa1)]));
                let (result, _, _) = dispatch_at(m, gap_pc);
                assert_eq!(result, 0);
                // Previous table is still intact.
                check_all(m, &pcs);
            }

            // Interleave RAM-code registration and payload mutation.
            let ram_pc = RAM_BASE + ram_offset;
            assert!(m.set_exclusions(Vec::new()));
            assert!(m.set_ram_code(vec![RamCode {
                destination: ram_pc,
                bytes: ram_payload.clone(),
            }]));
            let mut with_ram_block = blocks.clone();
            with_ram_block.push(block(ram_pc, 0xb2));
            with_ram_block.sort_by_key(|b| b.address);
            with_ram_block.dedup_by_key(|b| b.address);
            assert!(register_blocks(m, &with_ram_block));

            for (i, &byte) in ram_payload.iter().enumerate() {
                m.write8(ram_pc + i as u32, byte);
            }
            let (hit, pc_after, d0) = dispatch_at(m, ram_pc);
            assert_eq!((hit, pc_after, d0), (1, ram_pc + 2, 0xb2));

            // Mutate one byte inside the RAM-code payload -> dispatch must reject (fallback).
            let idx = mutate_index % ram_payload.len();
            let orig = ram_payload[idx];
            m.write8(ram_pc + idx as u32, orig ^ 0x55);
            let (miss, pc_miss, _) = dispatch_at(m, ram_pc);
            assert_eq!((miss, pc_miss), (0, ram_pc));

            // Restore the byte -> RAM-code executes again.
            m.write8(ram_pc + idx as u32, orig);
            let (restored, pc_restored, d0_restored) = dispatch_at(m, ram_pc);
            assert_eq!((restored, pc_restored, d0_restored), (1, ram_pc + 2, 0xb2));
        });
    }
}

// ---------------------------------------------------------------------------
// 5. Canonical save-state records, golden byte contract & atomic corruption.
// ---------------------------------------------------------------------------

struct ValidCpuArgs {
    d: [u32; 8],
    a: [u32; 8],
    words: (u32, u32, u32, u32, u32, u32, u32, u32, u32),
    sr: u16,
    cc: (u32, u32, u32, u8, u8, u8),
    offset: (u64, u64),
}

fn valid_cpu(args: ValidCpuArgs) -> CanonicalF3Cpu {
    let (pc, usp, ssp, msp, vbr, sfc, dfc, cacr, caar) = args.words;
    let (cc_src, cc_dst, cc_result, raw, width_raw, cc_mask) = args.cc;
    CanonicalF3Cpu {
        d: args.d,
        a: args.a,
        pc,
        usp,
        ssp,
        msp,
        vbr,
        sfc,
        dfc,
        cacr,
        caar,
        sr: args.sr,
        stopped: raw & 1,
        halted: (raw >> 1) & 1,
        cc_src,
        cc_dst,
        cc_result,
        cc_op: (raw >> 2) % 5,
        cc_width: [1u8, 2, 4][usize::from(width_raw) % 3],
        cc_mask,
        steps: args.offset.0,
        dispatch_deadline: args.offset.1,
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn canonical_cpu_round_trips_and_pins_wire_offsets(
        d in any::<[u32; 8]>(),
        a in any::<[u32; 8]>(),
        words in (
            any::<u32>(), any::<u32>(), any::<u32>(), any::<u32>(), any::<u32>(),
            any::<u32>(), any::<u32>(), any::<u32>(), any::<u32>(),
        ),
        sr in any::<u16>(),
        cc in (
            any::<u32>(), any::<u32>(), any::<u32>(),
            any::<u8>(), any::<u8>(), any::<u8>(),
        ),
        offset in (any::<u64>(), any::<u64>()),
    ) {
        let state = valid_cpu(ValidCpuArgs { d, a, words, sr, cc, offset });
        prop_assert_eq!(std::mem::size_of::<CanonicalF3Cpu>(), CANONICAL_F3CPU_BYTES);
        prop_assert_eq!(CANONICAL_F3CPU_BYTES, 135);
        prop_assert!(validate_canonical_cpu(&state).is_ok());

        let mut encoded = [0u8; CANONICAL_F3CPU_BYTES];
        state.encode(&mut encoded);
        // Pin key wire-format offsets for cross-version binary compatibility.
        prop_assert_eq!(&encoded[0..4], &state.d[0].to_le_bytes());
        prop_assert_eq!(&encoded[60..64], &state.a[7].to_le_bytes());
        prop_assert_eq!(&encoded[64..68], &state.pc.to_le_bytes());
        prop_assert_eq!(&encoded[68..72], &state.usp.to_le_bytes());
        prop_assert_eq!(&encoded[72..76], &state.ssp.to_le_bytes());
        prop_assert_eq!(&encoded[76..80], &state.msp.to_le_bytes());
        prop_assert_eq!(&encoded[80..84], &state.vbr.to_le_bytes());
        prop_assert_eq!(&encoded[100..102], &state.sr.to_le_bytes());
        prop_assert_eq!(encoded[102], state.stopped);
        prop_assert_eq!(encoded[103], state.halted);
        prop_assert_eq!(encoded[116], state.cc_op);
        prop_assert_eq!(encoded[117], state.cc_width);
        prop_assert_eq!(encoded[118], state.cc_mask);
        prop_assert_eq!(&encoded[119..127], &state.steps.to_le_bytes());
        prop_assert_eq!(&encoded[127..135], &state.dispatch_deadline.to_le_bytes());

        let decoded = CanonicalF3Cpu::decode(&encoded);
        prop_assert_eq!(decoded, state);

        let mut changed = encoded;
        changed[117] ^= 0xff;
        prop_assert_ne!(CanonicalF3Cpu::decode(&changed), state);
    }

    #[test]
    fn canonical_machine_clocks_round_trip_and_pin_wire_offsets(
        times in (
            any::<u64>(), any::<u64>(), any::<u64>(), any::<u64>(), any::<u64>(),
        ),
        idle in any::<u8>(),
        frame in any::<u64>(),
        pending in (any::<u8>(), any::<u16>()),
        inputs in any::<[u32; 6]>(),
        system_inputs in any::<u8>(),
        coins in (any::<[u64; 4]>(), any::<[u8; 4]>(), any::<[u16; 2]>()),
    ) {
        let state = CanonicalMachineClocks {
            time: times.0,
            next_vblank: times.1,
            irq3_at: times.2,
            watchdog_at: times.3,
            slice_end: times.4,
            idle,
            frame,
            pending_irqs: pending.0,
            timer_control: pending.1,
            inputs,
            system_inputs,
            coin_count: coins.0,
            coin_locked: coins.1,
            coin_word: coins.2,
        };
        prop_assert_eq!(
            std::mem::size_of::<CanonicalMachineClocks>(),
            CANONICAL_MACHINE_CLOCKS_BYTES
        );
        prop_assert_eq!(CANONICAL_MACHINE_CLOCKS_BYTES, 117);

        let mut encoded = [0u8; CANONICAL_MACHINE_CLOCKS_BYTES];
        state.encode(&mut encoded);
        prop_assert_eq!(&encoded[0..8], &state.time.to_le_bytes());
        prop_assert_eq!(encoded[40], state.idle);
        prop_assert_eq!(&encoded[41..49], &state.frame.to_le_bytes());
        prop_assert_eq!(encoded[49], state.pending_irqs);
        prop_assert_eq!(&encoded[50..52], &state.timer_control.to_le_bytes());
        prop_assert_eq!(&encoded[113..115], &state.coin_word[0].to_le_bytes());
        prop_assert_eq!(&encoded[115..117], &state.coin_word[1].to_le_bytes());
        prop_assert_eq!(CanonicalMachineClocks::decode(&encoded), state);
    }

    #[test]
    fn canonical_cpu_rejects_noncanonical_fields(
        stopped in 2u8..=u8::MAX,
        halted in 2u8..=u8::MAX,
        cc_op in 5u8..=u8::MAX,
        op in 1u8..=4,
        width in prop_oneof![Just(0u8), Just(3u8), Just(5u8), Just(7u8), Just(255u8)],
    ) {
        prop_assert!(validate_canonical_cpu(&CanonicalF3Cpu::default()).is_ok());
        let mut state = CanonicalF3Cpu {
            stopped,
            ..CanonicalF3Cpu::default()
        };
        prop_assert!(validate_canonical_cpu(&state).is_err());
        state = CanonicalF3Cpu {
            halted,
            ..CanonicalF3Cpu::default()
        };
        prop_assert!(validate_canonical_cpu(&state).is_err());
        state = CanonicalF3Cpu {
            cc_op,
            ..CanonicalF3Cpu::default()
        };
        prop_assert!(validate_canonical_cpu(&state).is_err());
        state = CanonicalF3Cpu {
            cc_op: op,
            cc_width: width,
            ..CanonicalF3Cpu::default()
        };
        prop_assert!(validate_canonical_cpu(&state).is_err());
    }
}

#[derive(Debug, PartialEq, Eq)]
struct MachineSnapshot {
    ram: Vec<u8>,
    palette: Vec<u8>,
    graphics: Vec<u8>,
    control: Vec<u8>,
    shared: Vec<u8>,
    cpu: Vec<u64>,
    inputs: [u32; 6],
    system_inputs: u8,
    coin_count: [u64; 4],
    coin_locked: [bool; 4],
    coin_word: [u16; 2],
    frame: u64,
    pending_irqs: u8,
    timer_control: u16,
}

fn cpu_fields(cpu: &F3Cpu) -> Vec<u64> {
    let mut fields = Vec::with_capacity(64);
    fields.extend(cpu.d.iter().map(|&value| u64::from(value)));
    fields.extend(cpu.a.iter().map(|&value| u64::from(value)));
    for value in [
        cpu.pc, cpu.usp, cpu.ssp, cpu.msp, cpu.vbr, cpu.sfc, cpu.dfc, cpu.cacr, cpu.caar,
    ] {
        fields.push(u64::from(value));
    }
    fields.push(u64::from(cpu.sr));
    fields.push(u64::from(cpu.stopped));
    fields.push(u64::from(cpu.halted));
    for value in [cpu.cc_src, cpu.cc_dst, cpu.cc_result] {
        fields.push(u64::from(value));
    }
    fields.push(u64::from(cpu.cc_op));
    fields.push(u64::from(cpu.cc_width));
    fields.push(u64::from(cpu.cc_mask));
    fields.push(cpu.steps);
    fields.push(cpu.dispatch_deadline);
    fields
}

fn snapshot(m: &Machine) -> MachineSnapshot {
    MachineSnapshot {
        ram: m.ram.to_vec(),
        palette: m.palette.to_vec(),
        graphics: m.graphics.to_vec(),
        control: m.control.to_vec(),
        shared: m.shared.to_vec(),
        cpu: cpu_fields(&m.cpu),
        inputs: m.inputs,
        system_inputs: m.system_inputs,
        coin_count: m.coin_count,
        coin_locked: m.coin_locked,
        coin_word: m.coin_word,
        frame: m.frame,
        pending_irqs: m.pending_irqs,
        timer_control: m.timer_control,
    }
}

fn clobber_all_machine_fields(m: &mut Machine) {
    for byte in m.ram.iter_mut() {
        *byte ^= 0xa5;
    }
    for byte in m.palette.iter_mut() {
        *byte ^= 0x5a;
    }
    for byte in m.graphics.iter_mut() {
        *byte ^= 0xff;
    }
    for byte in m.control.iter_mut() {
        *byte ^= 0x33;
    }
    for byte in m.shared.iter_mut() {
        *byte ^= 0x77;
    }
    m.cpu.d = [0x1111_1111; 8];
    m.cpu.a = [0x2222_2222; 8];
    m.cpu.pc = 0x3333_3333;
    m.cpu.usp = 0x4444_4444;
    m.cpu.ssp = 0x5555_5555;
    m.cpu.msp = 0x6666_6666;
    m.cpu.vbr = 0x7777_7777;
    m.cpu.sfc = 0x8888_8888;
    m.cpu.dfc = 0x9999_9999;
    m.cpu.cacr = 0xaaaa_aaaa;
    m.cpu.caar = 0xbbbb_bbbb;
    m.cpu.sr = 0x2700;
    m.cpu.stopped = 0;
    m.cpu.halted = 0;
    m.cpu.cc_src = 0x1234_5678;
    m.cpu.cc_dst = 0x8765_4321;
    m.cpu.cc_result = 0x0bad_f00d;
    m.cpu.cc_op = 0;
    m.cpu.cc_width = 4;
    m.cpu.cc_mask = 0xaa;
    m.cpu.steps = 999;
    m.cpu.dispatch_deadline = 888;
    m.inputs = [0xdead_beef; 6];
    m.system_inputs = 0x55;
    m.pending_irqs = 0x0c;
    m.frame = 4242;
    m.timer_control = 0xbeef;
    m.coin_count = [7, 8, 9, 10];
    m.coin_locked = [true, false, true, false];
    m.coin_word = [0x1234, 0x5678];
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    #[test]
    fn machine_save_load_round_trip(
        seed in any::<u64>(),
        d in any::<[u32; 8]>(),
        a in any::<[u32; 8]>(),
        words in (
            any::<u32>(), any::<u32>(), any::<u32>(), any::<u32>(), any::<u32>(),
            any::<u32>(), any::<u32>(), any::<u32>(), any::<u32>(),
        ),
        sr in any::<u16>(),
        cc in (any::<u32>(), any::<u32>(), any::<u32>(), any::<u8>(), any::<u8>(), any::<u8>()),
        clocks in (any::<u64>(), any::<u64>()),
        inputs in any::<[u32; 6]>(),
        coins in (any::<[u64; 4]>(), any::<[u8; 4]>(), any::<[u16; 2]>()),
        misc in (any::<u8>(), any::<u8>(), any::<u64>(), any::<u16>()),
    ) {
        with_machine(|m| {
            seed_regions(m, seed);

            let (pc, usp, ssp, msp, vbr, sfc, dfc, cacr, caar) = words;
            m.cpu.d = d;
            m.cpu.a = a;
            m.cpu.pc = pc;
            m.cpu.usp = usp;
            m.cpu.ssp = ssp;
            m.cpu.msp = msp;
            m.cpu.vbr = vbr;
            m.cpu.sfc = sfc;
            m.cpu.dfc = dfc;
            m.cpu.cacr = cacr;
            m.cpu.caar = caar;
            m.cpu.sr = sr;
            m.cpu.stopped = cc.3 & 1;
            m.cpu.halted = (cc.3 >> 1) & 1;
            m.cpu.cc_src = cc.0;
            m.cpu.cc_dst = cc.1;
            m.cpu.cc_result = cc.2;
            m.cpu.cc_op = (cc.3 >> 2) % 5;
            m.cpu.cc_width = [1u8, 2, 4][usize::from(cc.4) % 3];
            m.cpu.cc_mask = cc.5;
            m.cpu.steps = clocks.0;
            m.cpu.dispatch_deadline = clocks.1;

            m.inputs = inputs;
            m.system_inputs = misc.0;
            m.pending_irqs = misc.1;
            m.frame = misc.2;
            m.timer_control = misc.3;
            m.coin_count = coins.0;
            m.coin_locked = coins.1.map(|value| value != 0);
            m.coin_word = coins.2;

            let expected = snapshot(m);
            let mut saved = vec![0u8; m.state_size()];
            m.save_state(&mut saved).expect("save");
            let crc = m.state_crc();

            // Clobber EVERY CPU register and machine buffer before loading.
            clobber_all_machine_fields(m);

            m.load_state(&saved).expect("load");
            assert_eq!(snapshot(m), expected);
            assert_eq!(m.state_crc(), crc, "state CRC after load");

            let mut again = vec![0u8; saved.len()];
            m.save_state(&mut again).expect("re-save");
            assert_eq!(again, saved, "re-saved snapshot is byte exact");
        });
    }

    #[test]
    fn corrupt_snapshot_rejection_is_atomic(
        seed in any::<u64>(),
        kind in 0u8..6,
        bad_byte in 5u8..=u8::MAX,
    ) {
        with_machine(|m| {
            let mut valid = vec![0u8; m.state_size()];
            m.save_state(&mut valid).expect("valid save");

            // Mutate live state so any partial write during failed load is immediately detected.
            seed_regions(m, seed);
            clobber_all_machine_fields(m);
            let live_before = snapshot(m);
            let live_crc = m.state_crc();

            let eeprom_at = CANONICAL_F3CPU_BYTES
                + CANONICAL_MACHINE_CLOCKS_BYTES
                + 0x20000
                + 0x8000
                + 0x40000
                + 0x20
                + 0x800
                + 4 * m.native_pixels().len();
            let audio_at = eeprom_at + f3rt_eeprom::STATE_BYTES;

            let mut corrupt = valid.clone();
            match kind {
                0 => corrupt[102] = bad_byte.max(2),                                  // cpu.stopped
                1 => corrupt[116] = bad_byte.max(5),                                  // cpu.cc_op
                2 => corrupt[eeprom_at + 128] = bad_byte.max(5),                      // eeprom mode
                3 => corrupt[audio_at + f3rt_audio::snapshot::HELD_AT] = bad_byte.max(2), // audio held
                4 => { corrupt.pop(); }                                               // truncated
                _ => { corrupt.push(0); }                                             // oversized
            }

            assert!(m.load_state(&corrupt).is_err(), "corrupt kind {kind} must fail");
            assert_eq!(snapshot(m), live_before, "rejected load_state mutated live state");
            assert_eq!(m.state_crc(), live_crc, "rejected load_state mutated live CRC");
        });
    }
}

// ---------------------------------------------------------------------------
// 6. Coin counters (per-step check against independent signal-history model).
// ---------------------------------------------------------------------------

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    fn coin_counter_matches_signal_history_model(
        ops in proptest::collection::vec(
            (any::<bool>(), any::<u8>(), any::<bool>()),
            0..48,
        ),
    ) {
        with_machine(|m| {
            // Track each coin's raw signal history (starting low) independently of the machine.
            let mut signal_history: [Vec<bool>; 4] = Default::default();
            for h in &mut signal_history {
                h.push(false);
            }
            let mut expected_locked = [false; 4];
            let mut expected_word = [0u16; 2];

            for &(bank_high, value, low_byte) in &ops {
                let bank = usize::from(bank_high);
                if low_byte {
                    let address = if bank == 0 {
                        COIN_BANK0 + 1
                    } else {
                        COIN_BANK1 + 1
                    };
                    m.write8(address, value);
                    expected_word[bank] = (expected_word[bank] & 0xff00) | u16::from(value);
                } else {
                    let address = if bank == 0 { COIN_BANK0 } else { COIN_BANK1 };
                    m.write8(address, value);
                    expected_word[bank] = (u16::from(value) << 8) | (expected_word[bank] & 0xff);
                    for index in 0..2 {
                        let coin = bank * 2 + index;
                        expected_locked[coin] = (value & (1 << index)) == 0;
                        signal_history[coin].push((value & (4 << index)) != 0);
                    }
                }

                // Count 0 -> 1 rising edges directly from each coin's signal history after EVERY step.
                let expected_count: [u64; 4] = std::array::from_fn(|coin| {
                    signal_history[coin]
                        .windows(2)
                        .filter(|pair| !pair[0] && pair[1])
                        .count() as u64
                });
                assert_eq!(m.coin_count, expected_count, "coin counts diverged mid-sequence");
                assert_eq!(m.coin_locked, expected_locked, "coin lockouts diverged mid-sequence");
                assert_eq!(m.coin_word, expected_word, "coin words diverged mid-sequence");
            }
        });
    }
}

// ---------------------------------------------------------------------------
// 7. Compositional scheduler, IRQ delivery, watchdog & exception stacking.
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
enum SchedOp {
    SetSr(u16),
    Idle,
    Stop,
    KickWatchdog,
    InjectIrq(u8),
    Boundary,
    Exception { vector: u32, return_pc: u32 },
}

fn arb_sched_op() -> impl Strategy<Value = SchedOp> {
    prop_oneof![
        (0u16..=7, any::<bool>(), any::<bool>()).prop_map(|(ipl, sup, master)| {
            let sr = (ipl << 8) | if sup { 0x2000 } else { 0 } | if master { 0x1000 } else { 0 };
            SchedOp::SetSr(sr)
        }),
        Just(SchedOp::Idle),
        Just(SchedOp::Stop),
        Just(SchedOp::KickWatchdog),
        (1u8..=7).prop_map(|lvl| SchedOp::InjectIrq(1u8 << lvl)),
        Just(SchedOp::Boundary),
        (
            prop::sample::select(vec![5u32, 6, 7, 9, 32, 33, 47]),
            0x100u32..0x1000u32
        )
            .prop_map(|(vector, return_pc)| SchedOp::Exception {
                vector,
                return_pc: return_pc & !1,
            }),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn scheduler_and_exceptions_match_hardware_model(
        ops in proptest::collection::vec(arb_sched_op(), 1..28),
    ) {
        with_machine(|m| {
            // Set up distinct stacks and vector handlers in work RAM so every exception/IRQ is
            // observable without touching ROM.
            const VBR: u32 = RAM_BASE;
            const USP_TOP: u32 = RAM_BASE + 0x18000;
            const ISP_TOP: u32 = RAM_BASE + 0x1a000;
            const MSP_TOP: u32 = RAM_BASE + 0x1c000;
            const HANDLER_BASE: u32 = RAM_BASE + 0x4000;
            m.cpu.vbr = VBR;
            m.cpu.usp = USP_TOP;
            m.cpu.ssp = ISP_TOP;
            m.cpu.msp = MSP_TOP;
            m.cpu.sr = 0x2700;
            m.cpu.a[7] = ISP_TOP;
            m.cpu.pc = 0x0000_0100;
            for vector in 0u32..64 {
                m.write32(VBR + vector * 4, HANDLER_BASE + vector * 4);
            }

            let mut model_idle = false;
            let mut next_is_irq3 = false;
            let mut expected_frame = m.frame;

            for op in ops {
                match op {
                    SchedOp::SetSr(sr) => {
                        let old_ipl = (m.cpu.sr >> 8) & 7;
                        let new_ipl = (sr >> 8) & 7;
                        let old_deadline = m.cpu.dispatch_deadline;
                        f3_set_sr(&mut m.cpu, sr);
                        if new_ipl < old_ipl {
                            assert_eq!(m.cpu.dispatch_deadline, 0);
                        } else {
                            assert_eq!(m.cpu.dispatch_deadline, old_deadline);
                        }
                    }
                    SchedOp::Idle => {
                        m.idle();
                        model_idle = true;
                        assert_eq!(m.cpu.dispatch_deadline, 0);
                    }
                    SchedOp::Stop => {
                        m.cpu.stopped = 1;
                    }
                    SchedOp::KickWatchdog => {
                        let before_deadline = m.cpu.dispatch_deadline;
                        m.write8(WATCHDOG, 0);
                        // Watchdog strobe must never clobber a zeroed IRQ-recheck deadline.
                        assert_eq!(m.cpu.dispatch_deadline, before_deadline);
                    }
                    SchedOp::InjectIrq(bits) => {
                        m.pending_irqs |= bits;
                    }
                    SchedOp::Exception { vector, return_pc } => {
                        let old_sr = m.cpu.sr;
                        let old_pc = m.cpu.pc;
                        let format2 = matches!(vector, 5 | 6 | 7 | 9);
                        let frame_size = if format2 { 12u32 } else { 8u32 };
                        let expected_stack_before = match active_bank((old_sr | 0x2000) & !0xc000) {
                            1 => if active_bank(old_sr) == 1 { m.cpu.a[7] } else { m.cpu.ssp },
                            2 => if active_bank(old_sr) == 2 { m.cpu.a[7] } else { m.cpu.msp },
                            _ => unreachable!(),
                        };

                        m.raise_exception(vector, return_pc);
                        assert_eq!(m.cpu.stopped, 0);
                        assert_eq!(m.cpu.sr, (old_sr | 0x2000) & !0xc000);
                        assert_eq!(m.cpu.pc, HANDLER_BASE + vector * 4);
                        let sp = m.cpu.a[7];
                        assert_eq!(sp, expected_stack_before.wrapping_sub(frame_size));
                        assert_eq!(m.read16(sp), old_sr);
                        assert_eq!(m.read32(sp + 2), return_pc);
                        let expected_vo = (if format2 { 0x2000 } else { 0 }) | (vector * 4) as u16;
                        assert_eq!(m.read16(sp + 6), expected_vo);
                        if format2 {
                            assert_eq!(m.read32(sp + 8), old_pc);
                        }
                    }
                    SchedOp::Boundary => {
                        let mask = ((m.cpu.sr >> 8) & 7) as u8;
                        let highest_unmasked = (1u8..=7)
                            .rev()
                            .find(|&lvl| lvl > mask && (m.pending_irqs & (1u8 << lvl)) != 0);
                        let was_idle = std::mem::replace(&mut model_idle, false);
                        let was_stopped = m.cpu.stopped != 0;
                        let old_sr = m.cpu.sr;
                        let old_pc = m.cpu.pc;
                        let old_pending = m.pending_irqs;
                        let old_isp = if active_bank(old_sr) == 1 {
                            m.cpu.a[7]
                        } else {
                            m.cpu.ssp
                        };
                        let old_msp = if active_bank(old_sr) == 2 {
                            m.cpu.a[7]
                        } else {
                            m.cpu.msp
                        };

                        let redirected = m.boundary();
                        if let Some(level) = highest_unmasked {
                            assert_eq!(redirected, 1, "unmasked IRQ{level} must redirect");
                            assert_eq!(m.pending_irqs, old_pending & !(1u8 << level));
                            assert_eq!(m.cpu.stopped, 0);
                            assert_eq!(m.cpu.dispatch_deadline, 0);
                            assert_eq!(m.cpu.pc, HANDLER_BASE + (24 + u32::from(level)) * 4);
                            assert_eq!(m.cpu.sr & 0x2700, 0x2000 | (u16::from(level) << 8));
                            assert_eq!(m.frame, expected_frame, "taking IRQ must not advance time");
                            if old_sr & 0x1000 != 0 {
                                // Master mode: format-0 on MSP + format-1 throwaway on ISP, M cleared.
                                assert_eq!(m.cpu.sr & 0x1000, 0);
                                assert_eq!(m.cpu.msp, old_msp.wrapping_sub(8));
                                assert_eq!(m.cpu.a[7], old_isp.wrapping_sub(8));
                                assert_eq!(m.read16(m.cpu.a[7]), old_sr | 0x2000);
                                assert_eq!(m.read32(m.cpu.a[7] + 2), old_pc);
                                assert_eq!(
                                    m.read16(m.cpu.a[7] + 6),
                                    0x1000 | ((24 + u16::from(level)) * 4)
                                );
                            } else {
                                assert_eq!(m.cpu.a[7], old_isp.wrapping_sub(8));
                                assert_eq!(m.read16(m.cpu.a[7]), old_sr);
                                assert_eq!(m.read32(m.cpu.a[7] + 2), old_pc);
                                assert_eq!(m.read16(m.cpu.a[7] + 6), (24 + u16::from(level)) * 4);
                            }
                        } else if was_idle || was_stopped {
                            assert_eq!(redirected, 1, "idle/stopped boundary must advance event");
                            assert_eq!(m.cpu.dispatch_deadline, 0);
                            if !next_is_irq3 {
                                expected_frame += 1;
                                assert_eq!(m.frame, expected_frame);
                                assert_eq!(m.pending_irqs, old_pending | (1 << 2));
                                next_is_irq3 = true;
                            } else {
                                assert_eq!(m.frame, expected_frame);
                                assert_eq!(m.pending_irqs, old_pending | (1 << 3));
                                next_is_irq3 = false;
                            }
                        } else {
                            assert_eq!(redirected, 0, "runnable boundary publishes deadline");
                            assert!(m.cpu.dispatch_deadline > m.cpu.steps);
                        }
                    }
                }
            }
        });
    }
}
