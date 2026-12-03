//! `runtime/state_io.hpp`: packed little-endian snapshot records for the machine portion.
//!
//! The C++ records are `#pragma pack(1)` and are memcpy'd on a little-endian host. The encoders
//! here write the same bytes explicitly, so the snapshot format does not depend on host layout or
//! alignment.

use std::mem::offset_of;

use crate::cpu_abi::{F3_CC_OP_CMP, F3Cpu};

/// `sizeof(CanonicalF3Cpu)`.
pub const CANONICAL_F3CPU_BYTES: usize = 135;
pub const CANONICAL_F3CPU_PC: usize = 64;
pub const CANONICAL_F3CPU_SR: usize = 100;
pub const CANONICAL_F3CPU_CC_OP: usize = 116;
pub const CANONICAL_F3CPU_STEPS: usize = 119;
pub const CANONICAL_F3CPU_DISPATCH_DEADLINE: usize = 127;

/// `sizeof(CanonicalMachineClocks)`.
pub const CANONICAL_MACHINE_CLOCKS_BYTES: usize = 117;
pub const CANONICAL_MACHINE_CLOCKS_FRAME: usize = 41;
pub const CANONICAL_MACHINE_CLOCKS_INPUTS: usize = 52;
pub const CANONICAL_MACHINE_CLOCKS_COIN_COUNT: usize = 77;
pub const CANONICAL_MACHINE_CLOCKS_COIN_LOCKED: usize = 109;
pub const CANONICAL_MACHINE_CLOCKS_COIN_WORD: usize = 113;

const _: () = assert!(CANONICAL_F3CPU_BYTES == 135);
const _: () = assert!(CANONICAL_MACHINE_CLOCKS_BYTES == 117);

/// Native `f3_cpu` canonical representation (no host pointer `runtime`, no `cc_pad`).
#[repr(C, packed)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct CanonicalF3Cpu {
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
    pub steps: u64,
    pub dispatch_deadline: u64,
}

const _: () = assert!(size_of::<CanonicalF3Cpu>() == CANONICAL_F3CPU_BYTES);
const _: () = assert!(offset_of!(CanonicalF3Cpu, pc) == CANONICAL_F3CPU_PC);
const _: () = assert!(offset_of!(CanonicalF3Cpu, sr) == CANONICAL_F3CPU_SR);
const _: () = assert!(offset_of!(CanonicalF3Cpu, cc_op) == CANONICAL_F3CPU_CC_OP);
const _: () = assert!(offset_of!(CanonicalF3Cpu, steps) == CANONICAL_F3CPU_STEPS);
const _: () =
    assert!(offset_of!(CanonicalF3Cpu, dispatch_deadline) == CANONICAL_F3CPU_DISPATCH_DEADLINE);

/// Machine clocks, scheduler, inputs and coins.
#[repr(C, packed)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct CanonicalMachineClocks {
    pub time: u64,
    pub next_vblank: u64,
    pub irq3_at: u64,
    pub watchdog_at: u64,
    pub slice_end: u64,
    pub idle: u8,
    pub frame: u64,
    pub pending_irqs: u8,
    pub timer_control: u16,
    pub inputs: [u32; 6],
    pub system_inputs: u8,
    pub coin_count: [u64; 4],
    pub coin_locked: [u8; 4],
    pub coin_word: [u16; 2],
}

const _: () = assert!(size_of::<CanonicalMachineClocks>() == CANONICAL_MACHINE_CLOCKS_BYTES);
const _: () = assert!(offset_of!(CanonicalMachineClocks, frame) == CANONICAL_MACHINE_CLOCKS_FRAME);
const _: () =
    assert!(offset_of!(CanonicalMachineClocks, inputs) == CANONICAL_MACHINE_CLOCKS_INPUTS);
const _: () =
    assert!(offset_of!(CanonicalMachineClocks, coin_count) == CANONICAL_MACHINE_CLOCKS_COIN_COUNT);
const _: () = assert!(
    offset_of!(CanonicalMachineClocks, coin_locked) == CANONICAL_MACHINE_CLOCKS_COIN_LOCKED
);
const _: () =
    assert!(offset_of!(CanonicalMachineClocks, coin_word) == CANONICAL_MACHINE_CLOCKS_COIN_WORD);

fn put_u16(dst: &mut [u8], offset: usize, value: u16) {
    dst[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}

fn put_u32(dst: &mut [u8], offset: usize, value: u32) {
    dst[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn put_u64(dst: &mut [u8], offset: usize, value: u64) {
    dst[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

fn get_u16(src: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([src[offset], src[offset + 1]])
}

fn get_u32(src: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        src[offset],
        src[offset + 1],
        src[offset + 2],
        src[offset + 3],
    ])
}

fn get_u64(src: &[u8], offset: usize) -> u64 {
    let mut bytes = [0u8; 8];
    bytes.copy_from_slice(&src[offset..offset + 8]);
    u64::from_le_bytes(bytes)
}

impl CanonicalF3Cpu {
    pub const BYTES: usize = CANONICAL_F3CPU_BYTES;

    /// `Machine::save_state` record 1: the live CPU without its host pointers.
    pub fn from_cpu(cpu: &F3Cpu) -> CanonicalF3Cpu {
        CanonicalF3Cpu {
            d: cpu.d,
            a: cpu.a,
            pc: cpu.pc,
            usp: cpu.usp,
            ssp: cpu.ssp,
            msp: cpu.msp,
            vbr: cpu.vbr,
            sfc: cpu.sfc,
            dfc: cpu.dfc,
            cacr: cpu.cacr,
            caar: cpu.caar,
            sr: cpu.sr,
            stopped: cpu.stopped,
            halted: cpu.halted,
            cc_src: cpu.cc_src,
            cc_dst: cpu.cc_dst,
            cc_result: cpu.cc_result,
            cc_op: cpu.cc_op,
            cc_width: cpu.cc_width,
            cc_mask: cpu.cc_mask,
            steps: cpu.steps,
            dispatch_deadline: cpu.dispatch_deadline,
        }
    }

    /// `Machine::load_state` record 1. `runtime`, memory windows and `cc_pad` are host state.
    pub fn apply_to(&self, cpu: &mut F3Cpu) {
        cpu.d = self.d;
        cpu.a = self.a;
        cpu.pc = self.pc;
        cpu.usp = self.usp;
        cpu.ssp = self.ssp;
        cpu.msp = self.msp;
        cpu.vbr = self.vbr;
        cpu.sfc = self.sfc;
        cpu.dfc = self.dfc;
        cpu.cacr = self.cacr;
        cpu.caar = self.caar;
        cpu.sr = self.sr;
        cpu.stopped = self.stopped;
        cpu.halted = self.halted;
        cpu.cc_src = self.cc_src;
        cpu.cc_dst = self.cc_dst;
        cpu.cc_result = self.cc_result;
        cpu.cc_op = self.cc_op;
        cpu.cc_width = self.cc_width;
        cpu.cc_mask = self.cc_mask;
        cpu.cc_pad = 0;
        cpu.steps = self.steps;
        cpu.dispatch_deadline = self.dispatch_deadline;
    }

    pub fn encode(&self, dst: &mut [u8; CANONICAL_F3CPU_BYTES]) {
        for index in 0..8 {
            put_u32(dst, index * 4, self.d[index]);
            put_u32(dst, 32 + index * 4, self.a[index]);
        }
        put_u32(dst, CANONICAL_F3CPU_PC, self.pc);
        put_u32(dst, 68, self.usp);
        put_u32(dst, 72, self.ssp);
        put_u32(dst, 76, self.msp);
        put_u32(dst, 80, self.vbr);
        put_u32(dst, 84, self.sfc);
        put_u32(dst, 88, self.dfc);
        put_u32(dst, 92, self.cacr);
        put_u32(dst, 96, self.caar);
        put_u16(dst, CANONICAL_F3CPU_SR, self.sr);
        dst[102] = self.stopped;
        dst[103] = self.halted;
        put_u32(dst, 104, self.cc_src);
        put_u32(dst, 108, self.cc_dst);
        put_u32(dst, 112, self.cc_result);
        dst[CANONICAL_F3CPU_CC_OP] = self.cc_op;
        dst[117] = self.cc_width;
        dst[118] = self.cc_mask;
        put_u64(dst, CANONICAL_F3CPU_STEPS, self.steps);
        put_u64(
            dst,
            CANONICAL_F3CPU_DISPATCH_DEADLINE,
            self.dispatch_deadline,
        );
    }

    /// Decodes without validating; callers run [`validate_canonical_cpu`] first.
    pub fn decode(src: &[u8; CANONICAL_F3CPU_BYTES]) -> CanonicalF3Cpu {
        let mut d = [0u32; 8];
        let mut a = [0u32; 8];
        for index in 0..8 {
            d[index] = get_u32(src, index * 4);
            a[index] = get_u32(src, 32 + index * 4);
        }
        CanonicalF3Cpu {
            d,
            a,
            pc: get_u32(src, CANONICAL_F3CPU_PC),
            usp: get_u32(src, 68),
            ssp: get_u32(src, 72),
            msp: get_u32(src, 76),
            vbr: get_u32(src, 80),
            sfc: get_u32(src, 84),
            dfc: get_u32(src, 88),
            cacr: get_u32(src, 92),
            caar: get_u32(src, 96),
            sr: get_u16(src, CANONICAL_F3CPU_SR),
            stopped: src[102],
            halted: src[103],
            cc_src: get_u32(src, 104),
            cc_dst: get_u32(src, 108),
            cc_result: get_u32(src, 112),
            cc_op: src[CANONICAL_F3CPU_CC_OP],
            cc_width: src[117],
            cc_mask: src[118],
            steps: get_u64(src, CANONICAL_F3CPU_STEPS),
            dispatch_deadline: get_u64(src, CANONICAL_F3CPU_DISPATCH_DEADLINE),
        }
    }
}

impl CanonicalMachineClocks {
    pub const BYTES: usize = CANONICAL_MACHINE_CLOCKS_BYTES;

    pub fn encode(&self, dst: &mut [u8; CANONICAL_MACHINE_CLOCKS_BYTES]) {
        put_u64(dst, 0, self.time);
        put_u64(dst, 8, self.next_vblank);
        put_u64(dst, 16, self.irq3_at);
        put_u64(dst, 24, self.watchdog_at);
        put_u64(dst, 32, self.slice_end);
        dst[40] = self.idle;
        put_u64(dst, CANONICAL_MACHINE_CLOCKS_FRAME, self.frame);
        dst[49] = self.pending_irqs;
        put_u16(dst, 50, self.timer_control);
        for (index, value) in self.inputs.into_iter().enumerate() {
            put_u32(dst, CANONICAL_MACHINE_CLOCKS_INPUTS + index * 4, value);
        }
        dst[76] = self.system_inputs;
        for (index, value) in self.coin_count.into_iter().enumerate() {
            put_u64(dst, CANONICAL_MACHINE_CLOCKS_COIN_COUNT + index * 8, value);
        }
        dst[CANONICAL_MACHINE_CLOCKS_COIN_LOCKED..CANONICAL_MACHINE_CLOCKS_COIN_LOCKED + 4]
            .copy_from_slice(&self.coin_locked);
        for (index, value) in self.coin_word.into_iter().enumerate() {
            put_u16(dst, CANONICAL_MACHINE_CLOCKS_COIN_WORD + index * 2, value);
        }
    }

    pub fn decode(src: &[u8; CANONICAL_MACHINE_CLOCKS_BYTES]) -> CanonicalMachineClocks {
        let mut inputs = [0u32; 6];
        for (index, value) in inputs.iter_mut().enumerate() {
            *value = get_u32(src, CANONICAL_MACHINE_CLOCKS_INPUTS + index * 4);
        }
        let mut coin_count = [0u64; 4];
        for (index, value) in coin_count.iter_mut().enumerate() {
            *value = get_u64(src, CANONICAL_MACHINE_CLOCKS_COIN_COUNT + index * 8);
        }
        let mut coin_locked = [0u8; 4];
        coin_locked.copy_from_slice(
            &src[CANONICAL_MACHINE_CLOCKS_COIN_LOCKED..CANONICAL_MACHINE_CLOCKS_COIN_LOCKED + 4],
        );
        let mut coin_word = [0u16; 2];
        for (index, value) in coin_word.iter_mut().enumerate() {
            *value = get_u16(src, CANONICAL_MACHINE_CLOCKS_COIN_WORD + index * 2);
        }
        CanonicalMachineClocks {
            time: get_u64(src, 0),
            next_vblank: get_u64(src, 8),
            irq3_at: get_u64(src, 16),
            watchdog_at: get_u64(src, 24),
            slice_end: get_u64(src, 32),
            idle: src[40],
            frame: get_u64(src, CANONICAL_MACHINE_CLOCKS_FRAME),
            pending_irqs: src[49],
            timer_control: get_u16(src, 50),
            inputs,
            system_inputs: src[76],
            coin_count,
            coin_locked,
            coin_word,
        }
    }
}

const OUTSIDE_CANONICAL: &str = "Snapshot field outside canonical representation";

/// `validate_state_value(const CanonicalF3Cpu &)` from `runtime/state_io.hpp`.
pub fn validate_canonical_cpu(state: &CanonicalF3Cpu) -> Result<(), String> {
    let valid = state.stopped <= 1
        && state.halted <= 1
        && state.cc_op <= F3_CC_OP_CMP
        && (state.cc_op == 0 || state.cc_width == 1 || state.cc_width == 2 || state.cc_width == 4);
    if valid {
        Ok(())
    } else {
        Err(format!("{OUTSIDE_CANONICAL}: validate_canonical_cpu"))
    }
}

/// Sequential writer over the caller's snapshot buffer.
pub struct StateWriter<'a> {
    dst: &'a mut [u8],
    position: usize,
}

impl<'a> StateWriter<'a> {
    pub fn new(dst: &'a mut [u8]) -> StateWriter<'a> {
        StateWriter { dst, position: 0 }
    }

    pub fn write_bytes(&mut self, src: &[u8]) -> Result<(), String> {
        let end = self.position + src.len();
        let target = self
            .dst
            .get_mut(self.position..end)
            .ok_or_else(|| "StateWriter buffer overflow".to_owned())?;
        target.copy_from_slice(src);
        self.position = end;
        Ok(())
    }

    pub fn remaining(&self) -> usize {
        self.dst.len() - self.position
    }

    pub fn current_mut(&mut self) -> &mut [u8] {
        &mut self.dst[self.position..]
    }

    pub fn advance(&mut self, size: usize) -> Result<(), String> {
        if self.remaining() < size {
            return Err("StateWriter buffer overflow".to_owned());
        }
        self.position += size;
        Ok(())
    }
}

/// Sequential reader over the caller's snapshot buffer.
pub struct StateReader<'a> {
    src: &'a [u8],
    position: usize,
}

impl<'a> StateReader<'a> {
    pub fn new(src: &'a [u8]) -> StateReader<'a> {
        StateReader { src, position: 0 }
    }

    pub fn read_bytes(&mut self, size: usize) -> Result<&'a [u8], String> {
        let end = self.position + size;
        let bytes = self
            .src
            .get(self.position..end)
            .ok_or_else(|| "StateReader buffer underflow".to_owned())?;
        self.position = end;
        Ok(bytes)
    }

    pub fn remaining(&self) -> usize {
        self.src.len() - self.position
    }

    pub fn current(&self) -> &'a [u8] {
        &self.src[self.position..]
    }

    pub fn skip(&mut self, size: usize) -> Result<(), String> {
        if self.remaining() < size {
            return Err("StateReader buffer underflow".to_owned());
        }
        self.position += size;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_cpu_round_trips_at_pinned_offsets() {
        let state = CanonicalF3Cpu {
            d: [1, 2, 3, 4, 5, 6, 7, 8],
            a: [9, 10, 11, 12, 13, 14, 15, 16],
            pc: 0x1234_5678,
            usp: 0x41ff_f000,
            ssp: 0x41ff_e000,
            msp: 0,
            vbr: 0x400000,
            sfc: 1,
            dfc: 2,
            cacr: 3,
            caar: 4,
            sr: 0x2715,
            stopped: 0,
            halted: 1,
            cc_src: 5,
            cc_dst: 6,
            cc_result: 7,
            cc_op: 0,
            cc_width: 0,
            cc_mask: 0,
            steps: 0x1122_3344_5566_7788,
            dispatch_deadline: 0x99aa_bbcc_ddee_ff00,
        };
        let mut bytes = [0u8; CANONICAL_F3CPU_BYTES];
        state.encode(&mut bytes);
        assert_eq!(&bytes[64..68], &0x1234_5678u32.to_le_bytes());
        assert_eq!(&bytes[100..102], &0x2715u16.to_le_bytes());
        assert_eq!(bytes[116], 0);
        assert_eq!(&bytes[119..127], &0x1122_3344_5566_7788u64.to_le_bytes());
        assert_eq!(&bytes[127..135], &0x99aa_bbcc_ddee_ff00u64.to_le_bytes());
        assert_eq!(CanonicalF3Cpu::decode(&bytes), state);
    }

    #[test]
    fn canonical_clocks_round_trip_at_pinned_offsets() {
        let state = CanonicalMachineClocks {
            time: 0x1111_2222_3333_4444,
            next_vblank: 0x5555,
            irq3_at: 0x6666,
            watchdog_at: 0x7777,
            slice_end: 0x8888,
            idle: 1,
            frame: 7,
            pending_irqs: 0x0c,
            timer_control: 0xabcd,
            inputs: [1, 2, 3, 4, 5, 6],
            system_inputs: 0xfe,
            coin_count: [7, 8, 9, 10],
            coin_locked: [1, 0, 1, 0],
            coin_word: [0x0ba6, 0x0975],
        };
        let mut bytes = [0u8; CANONICAL_MACHINE_CLOCKS_BYTES];
        state.encode(&mut bytes);
        assert_eq!(bytes[40], 1);
        assert_eq!(&bytes[41..49], &7u64.to_le_bytes());
        assert_eq!(&bytes[52..56], &1u32.to_le_bytes());
        assert_eq!(&bytes[77..85], &7u64.to_le_bytes());
        assert_eq!(&bytes[109..113], &[1, 0, 1, 0]);
        assert_eq!(&bytes[113..115], &0x0ba6u16.to_le_bytes());
        assert_eq!(CanonicalMachineClocks::decode(&bytes), state);
    }

    #[test]
    fn non_canonical_cpu_is_rejected() {
        let mut state = CanonicalF3Cpu::default();
        assert!(validate_canonical_cpu(&state).is_ok());
        state.stopped = 2;
        assert!(validate_canonical_cpu(&state).is_err());
        state.stopped = 0;
        state.cc_op = 5;
        assert!(validate_canonical_cpu(&state).is_err());
        state.cc_op = 1;
        state.cc_width = 3;
        assert!(validate_canonical_cpu(&state).is_err());
        state.cc_width = 4;
        assert!(validate_canonical_cpu(&state).is_ok());
    }
}
