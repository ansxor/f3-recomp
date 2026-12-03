//! Model-based property tests over the public `f3rt_machine` API.
//!
//! These extend the RapidCheck properties retired from `runtime/tests/cpu.cpp` to the bus map, the
//! lazy-CC ABI, stack banks, native block registration, and the canonical save state.

use std::cell::RefCell;
use std::collections::BTreeMap;

use proptest::prelude::*;

use f3rt_machine::cpu_abi::{
    F3_CC_OP_ADD, F3_CC_OP_CMP, F3_CC_OP_LOGIC, F3_CC_OP_NONE, F3_CC_OP_SUB, F3_CCR_C, F3_CCR_N,
    F3_CCR_V, F3_CCR_X, F3_CCR_Z, F3Cpu, f3_cc_flush, f3_set_sr, register_blocks_c,
};
use f3rt_machine::memory_map::{
    COIN_BANK0, COIN_BANK1, CONTROL_BASE, EEPROM_PINS, GRAPHICS_BASE, GRAPHICS_END, PALETTE_END,
    RAM_BASE, RAM_END, RAM_PHYSICAL_END, ROM_END, SHARED_BASE, SHARED_END, SOUND_RAM_HIGH_END,
    SOUND_RESET_ASSERT, SOUND_RESET_RELEASE, TIMER_CONTROL,
};
use f3rt_machine::state_io::{
    CANONICAL_F3CPU_BYTES, CANONICAL_MACHINE_CLOCKS_BYTES, CanonicalF3Cpu, CanonicalMachineClocks,
    validate_canonical_cpu,
};
use f3rt_machine::{F3Block, InputConfig, Machine, MachineConfig};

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

fn make_machine() -> Machine {
    Machine::new(fixture()).expect("fixture machine")
}

thread_local! {
    static MACHINE: RefCell<Option<Machine>> = const { RefCell::new(None) };
}

fn with_machine<R>(body: impl FnOnce(&mut Machine) -> R) -> R {
    MACHINE.with(|cell| {
        let mut slot = cell.borrow_mut();
        body(slot.get_or_insert_with(make_machine))
    })
}

// ---------------------------------------------------------------------------
// Lazy condition code materialization.
// ---------------------------------------------------------------------------

fn reference_ccr(sr: u16, op: u8, width: u8, src: u32, dst: u32, res: u32) -> u16 {
    let (mask, sign) = match width {
        1 => (0x0000_00ffu32, 0x0000_0080u32),
        2 => (0x0000_ffffu32, 0x0000_8000u32),
        _ => (0xffff_ffffu32, 0x8000_0000u32),
    };
    let mut ccr = 0u16;
    match op {
        F3_CC_OP_LOGIC => {
            ccr = sr & F3_CCR_X;
            if res & mask == 0 {
                ccr |= F3_CCR_Z;
            }
            if res & sign != 0 {
                ccr |= F3_CCR_N;
            }
        }
        F3_CC_OP_ADD => {
            let carry = (res & mask) < (src & mask);
            let overflow = ((src ^ res) & (dst ^ res) & sign) != 0;
            if carry {
                ccr |= F3_CCR_X | F3_CCR_C;
            }
            if res & sign != 0 {
                ccr |= F3_CCR_N;
            }
            if res & mask == 0 {
                ccr |= F3_CCR_Z;
            }
            if overflow {
                ccr |= F3_CCR_V;
            }
        }
        F3_CC_OP_SUB => {
            let borrow = (dst & mask) < (src & mask);
            let overflow = ((dst ^ src) & (dst ^ res) & sign) != 0;
            if borrow {
                ccr |= F3_CCR_X | F3_CCR_C;
            }
            if res & sign != 0 {
                ccr |= F3_CCR_N;
            }
            if res & mask == 0 {
                ccr |= F3_CCR_Z;
            }
            if overflow {
                ccr |= F3_CCR_V;
            }
        }
        F3_CC_OP_CMP => {
            ccr = sr & F3_CCR_X;
            let borrow = (dst & mask) < (src & mask);
            let overflow = ((dst ^ src) & (dst ^ res) & sign) != 0;
            if borrow {
                ccr |= F3_CCR_C;
            }
            if res & sign != 0 {
                ccr |= F3_CCR_N;
            }
            if res & mask == 0 {
                ccr |= F3_CCR_Z;
            }
            if overflow {
                ccr |= F3_CCR_V;
            }
        }
        _ => {}
    }
    (sr & !0x1f) | ccr
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn cc_flush_matches_68ec020_flags(
        op in 0u8..=4,
        width in prop_oneof![Just(1u8), Just(2u8), Just(4u8)],
        src in any::<u32>(),
        dst in any::<u32>(),
        res in any::<u32>(),
        sr in any::<u16>(),
    ) {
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
        if op == F3_CC_OP_NONE {
            prop_assert_eq!(cpu.sr, sr);
        } else {
            let expected = reference_ccr(sr, op, width, src, dst, res);
            prop_assert_eq!(cpu.sr, expected, "op={} width={} sr={:#06x}", op, width, sr);
            prop_assert_eq!(cpu.sr & !0x1f, sr & !0x1f, "upper SR bits");
            let flushed = cpu;
            f3_cc_flush(&mut cpu);
            prop_assert_eq!(cpu.sr, flushed.sr, "flush is idempotent");
            prop_assert_eq!(cpu.cc_op, flushed.cc_op);
        }
    }
}

// ---------------------------------------------------------------------------
// Stack bank switching and masking.
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
struct StackModel {
    usp: u32,
    ssp: u32,
    msp: u32,
    a7: u32,
    sr: u16,
    deadline: u64,
}

fn stack_slot(sr: u16) -> u8 {
    if sr & 0x2000 == 0 {
        0
    } else if sr & 0x1000 != 0 {
        2
    } else {
        1
    }
}

impl StackModel {
    fn get(self, slot: u8) -> u32 {
        match slot {
            0 => self.usp,
            1 => self.ssp,
            _ => self.msp,
        }
    }

    fn set(&mut self, slot: u8, value: u32) {
        match slot {
            0 => self.usp = value,
            1 => self.ssp = value,
            _ => self.msp = value,
        }
    }

    fn write_sr(&mut self, value: u16) {
        let masked = value & 0xf71f;
        if (masked & 0x0700) < (self.sr & 0x0700) {
            self.deadline = 0;
        }
        let old_slot = stack_slot(self.sr);
        let new_slot = stack_slot(masked);
        if old_slot != new_slot {
            let old_value = self.a7;
            let new_value = self.get(new_slot);
            self.set(old_slot, old_value);
            self.a7 = new_value;
        }
        self.sr = masked;
    }
}

impl From<&F3Cpu> for StackModel {
    fn from(cpu: &F3Cpu) -> StackModel {
        StackModel {
            usp: cpu.usp,
            ssp: cpu.ssp,
            msp: cpu.msp,
            a7: cpu.a[7],
            sr: cpu.sr,
            deadline: cpu.dispatch_deadline,
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    fn set_sr_matches_stack_bank_model(
        usp in any::<u32>(),
        ssp in any::<u32>(),
        msp in any::<u32>(),
        a7 in any::<u32>(),
        sr in any::<u16>(),
        deadline in any::<u64>(),
        steps in proptest::collection::vec((0u8..4, any::<u32>(), any::<u16>()), 0..24),
    ) {
        let mut cpu = F3Cpu {
            usp,
            ssp,
            msp,
            sr,
            dispatch_deadline: deadline,
            ..F3Cpu::default()
        };
        cpu.a[7] = a7;
        let mut model = StackModel::from(&cpu);
        for &(kind, value, new_sr) in &steps {
            match kind {
                0 => {
                    cpu.a[7] = value;
                    model.a7 = value;
                }
                1 => {
                    cpu.usp = value;
                    model.usp = value;
                }
                2 => {
                    cpu.ssp = value;
                    model.ssp = value;
                }
                _ => {
                    cpu.msp = value;
                    model.msp = value;
                }
            }
            f3_set_sr(&mut cpu, new_sr);
            model.write_sr(new_sr);
            prop_assert_eq!(cpu.sr, model.sr);
            prop_assert_eq!(cpu.sr, new_sr & 0xf71f);
            prop_assert_eq!(cpu.a[7], model.a7);
            prop_assert_eq!(cpu.usp, model.usp);
            prop_assert_eq!(cpu.ssp, model.ssp);
            prop_assert_eq!(cpu.msp, model.msp);
            prop_assert_eq!(cpu.dispatch_deadline, model.deadline);
            prop_assert_eq!(cpu.cc_op, F3_CC_OP_NONE);
        }
    }
}

// ---------------------------------------------------------------------------
// Wide bus reads/writes versus ordered byte lanes.
// ---------------------------------------------------------------------------

const BOUNDARIES: [u32; 17] = [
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

const UNMAPPED: [u32; 6] = [0x200000, 0x300000, 0x4a0020, 0x500000, 0x640000, 0xc00800];

fn arb_bus_address() -> impl Strategy<Value = u32> {
    prop_oneof![
        any::<u32>(),
        (0usize..BOUNDARIES.len(), -7i32..=7i32)
            .prop_map(|(index, delta)| BOUNDARIES[index].wrapping_add(delta as u32)),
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

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    #[test]
    fn wide_bus_matches_byte_lanes(
        ops in proptest::collection::vec(
            (arb_bus_address(), any::<u16>(), any::<u32>()),
            1..=6,
        ),
        seed in any::<u64>(),
    ) {
        let (wide, bytes) = with_machine(|m| {
            m.reset();
            seed_regions(m, seed);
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

            m.load_state(&baseline).expect("baseline load");
            m.audio_set_reset(true);
            let mut wide_reads = Vec::with_capacity(ops.len() * 3);
            for &(address, value16, value32) in &ops {
                m.audio_set_reset(true);
                wide_reads.push((m.read16(address), m.read32(address)));
                m.write16(address, value16);
                wide_reads.push((m.read16(address), m.read32(address)));
                m.write32(address, value32);
                let shifted = address.wrapping_add(1);
                wide_reads.push((m.read16(shifted), m.read32(shifted)));
            }
            let mut wide_state = vec![0u8; size];
            m.save_state(&mut wide_state).expect("wide save");

            m.load_state(&baseline).expect("baseline load");
            m.audio_set_reset(true);
            let mut byte_reads = Vec::with_capacity(ops.len() * 3);
            for &(address, value16, value32) in &ops {
                m.audio_set_reset(true);
                byte_reads.push((lane16(m, address), lane32(m, address)));
                write_lanes16(m, address, value16);
                byte_reads.push((lane16(m, address), lane32(m, address)));
                write_lanes32(m, address, value32);
                let shifted = address.wrapping_add(1);
                byte_reads.push((lane16(m, shifted), lane32(m, shifted)));
            }
            let mut byte_state = vec![0u8; size];
            m.save_state(&mut byte_state).expect("byte save");

            ((wide_reads, wide_state), (byte_reads, byte_state))
        });
        prop_assert_eq!(&wide.0, &bytes.0, "wide and byte-lane reads diverge");
        prop_assert!(
            wide.1 == bytes.1,
            "wide and byte-lane writes leave different machine state"
        );
    }
}

// ---------------------------------------------------------------------------
// Native block registration and dispatch.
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

fn arb_block_table() -> impl Strategy<Value = Vec<(u32, u32)>> {
    proptest::collection::vec((0u32..0x100000u32, any::<bool>()), 0..40).prop_map(|entries| {
        let mut entries: Vec<(u32, u32)> = entries
            .into_iter()
            .map(|(address, upper)| (address * 2, if upper { 0xa1 } else { 0xb2 }))
            .collect();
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
    fn block_registration_dispatch_matches_reference(
        table in arb_block_table(),
        probes in proptest::collection::vec(any::<u32>(), 0..16),
        extra in proptest::collection::vec(0u32..0x100000u32, 0..8),
    ) {
        with_machine(|m| {
            m.reset();
            m.pending_irqs = 0;
            let blocks: Vec<F3Block> = table
                .iter()
                .map(|&(address, marker)| block(address, marker))
                .collect();
            let model: BTreeMap<u32, u32> = table.iter().copied().collect();
            assert!(register_blocks(m, &blocks), "sorted even table must register");

            let mut pcs = probes;
            pcs.extend(table.iter().map(|entry| entry.0));
            pcs.extend(extra.iter().map(|value| value * 2));
            pcs.extend([0, 2, ROM_END - 2, ROM_END, ROM_END + 2, u32::MAX - 1]);

            for pc in pcs {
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

            let anchor = table.first().map_or(0x10, |entry| entry.0);
            let before = dispatch_at(m, anchor);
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
            assert_eq!(
                dispatch_at(m, anchor),
                before,
                "failed registration must leave the previous table intact"
            );
        });
    }
}

// ---------------------------------------------------------------------------
// Canonical save-state records.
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
    fn canonical_cpu_round_trips(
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
        let decoded = CanonicalF3Cpu::decode(&encoded);
        prop_assert_eq!(decoded, state);

        let mut changed = encoded;
        changed[117] ^= 0xff;
        prop_assert_ne!(CanonicalF3Cpu::decode(&changed), state);
    }

    #[test]
    fn canonical_machine_clocks_round_trip(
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

// ---------------------------------------------------------------------------
// Whole-machine save state.
// ---------------------------------------------------------------------------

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
        timer_control: m.timer_control,
    }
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
        cc in (any::<u32>(), any::<u32>(), any::<u32>(), any::<u8>(), any::<u8>()),
        clocks in (any::<u64>(), any::<u64>()),
        inputs in any::<[u32; 6]>(),
        coins in (any::<[u64; 4]>(), any::<[u8; 4]>(), any::<[u16; 2]>()),
        misc in (any::<u8>(), any::<u8>(), any::<u64>(), any::<u16>()),
    ) {
        with_machine(|m| {
            m.reset();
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
                *byte = 0;
            }
            for byte in m.shared.iter_mut() {
                *byte = 0;
            }
            m.cpu.d = [0; 8];
            m.cpu.a = [0; 8];
            m.cpu.pc = 0;
            m.cpu.sr = 0;
            m.cpu.stopped = 0;
            m.cpu.halted = 0;
            m.cpu.cc_src = 0;
            m.cpu.cc_dst = 0;
            m.cpu.cc_result = 0;
            m.cpu.cc_op = 0;
            m.cpu.cc_width = 0;
            m.cpu.steps = 0;
            m.cpu.dispatch_deadline = 0;
            m.inputs = [0; 6];
            m.system_inputs = 0;
            m.pending_irqs = 0;
            m.frame = 0;
            m.timer_control = 0;
            m.coin_count = [7; 4];
            m.coin_locked = [true; 4];
            m.coin_word = [9; 2];

            m.load_state(&saved).expect("load");
            assert_eq!(snapshot(m), expected);
            assert_eq!(m.state_crc(), crc, "state CRC after load");

            let mut again = vec![0u8; saved.len()];
            m.save_state(&mut again).expect("re-save");
            assert_eq!(again, saved, "re-saved snapshot is byte exact");
        });
    }
}

// ---------------------------------------------------------------------------
// Coin counters.
// ---------------------------------------------------------------------------

type CoinActual = ([u64; 4], [bool; 4], [u16; 2]);
type CoinExpected = ([u64; 4], [bool; 4], [u16; 2]);

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    fn coin_counter_matches_edge_model(
        ops in proptest::collection::vec(
            (any::<bool>(), any::<u8>(), any::<bool>()),
            0..48,
        ),
    ) {
        let (actual, expected): (CoinActual, CoinExpected) = with_machine(|m| {
            m.coin_count = [0; 4];
            m.coin_locked = [false; 4];
            m.coin_word = [0; 2];

            let mut count = [0u64; 4];
            let mut locked = [false; 4];
            let mut word = [0u16; 2];
            for &(bank_high, value, low_byte) in &ops {
                let bank = usize::from(bank_high);
                if low_byte {
                    let address = if bank == 0 {
                        COIN_BANK0 + 1
                    } else {
                        COIN_BANK1 + 1
                    };
                    m.write8(address, value);
                    word[bank] = (word[bank] & 0xff00) | u16::from(value);
                    continue;
                }
                let address = if bank == 0 { COIN_BANK0 } else { COIN_BANK1 };
                m.write8(address, value);
                let old = (word[bank] >> 8) as u8;
                word[bank] = (u16::from(value) << 8) | (word[bank] & 0xff);
                for index in 0..2 {
                    locked[bank * 2 + index] = value & (1 << index) == 0;
                    if value & (4 << index) != 0 && old & (4 << index) == 0 {
                        count[bank * 2 + index] = count[bank * 2 + index].wrapping_add(1);
                    }
                }
            }
            (
                (m.coin_count, m.coin_locked, m.coin_word),
                (count, locked, word),
            )
        });
        prop_assert_eq!(actual.0, expected.0, "coin counts");
        prop_assert_eq!(actual.1, expected.1, "coin lockout bits");
        prop_assert_eq!(actual.2, expected.2, "coin words");
    }
}
