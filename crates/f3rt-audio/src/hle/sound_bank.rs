use std::sync::Arc;

use crate::bytes::s16;
use crate::hle::driver_layout::DriverLayout;
use crate::hle::patch::{DirectRegion, Layer, Program};
use crate::hle::rom_view::{BOOT_BANK, RomView};
use crate::hle::sound_rom::{
    Bank, HEAP_METADATA_OFFSET, PROGRAM_BANK_MASK_OFFSET, PROGRAM_COLUMN_STRIDE, PROGRAM_DATA_BASE,
    PROGRAM_DEFAULT_BANK_OFFSET, PROGRAM_MAGIC_OFFSET_0, PROGRAM_MAGIC_OFFSET_1,
    PROGRAM_RECORD_STRIDE, ProgramData, SAMPLE_BANK_SIZE, SAMPLE_HALF_BANK_SIZE,
    SAMPLE_TAG_PROBE_OFFSET, SPLIT_RECORD_SIZE, Split, program_slot,
};
use crate::memory_map::{SOUND_ROM_BASE, SOUND_ROM_SIZE};

pub struct SoundBank {
    pub rom: RomView,
    pub layout: &'static DriverLayout,
    pub samples: Box<[u16]>,
    pub metadata: Vec<u8>,
    pub banks: [Bank; 16],
    pub programs: [ProgramData; 1024],
    pub rates: [u16; 128],
    pub phase_rates: [u16; 256],
    pub filters: [u16; 2048],
    pub pitches: [u16; 768],
    pub attenuation: [u8; 128],
    pub pan: [u8; 128],
    pub velocity_curves: [u8; 512],
    pub budgets: [u8; 12],
    pub bend_range: u8,
    pub board_bank_mask: u32,
    pub reset_start: u32,
    pub reset_end: u32,
}

impl SoundBank {
    /// `Err` names the first reason the ROM and sample words cannot be driven.
    pub fn try_new(
        sound_rom: Arc<[u8]>,
        sample_words: Box<[u16]>,
        layout: &'static DriverLayout,
    ) -> Result<SoundBank, &'static str> {
        if sound_rom.len() < SOUND_ROM_SIZE
            || sample_words.len() < SOUND_ROM_SIZE
            || !sample_words.len().is_power_of_two()
        {
            return Err("HLE requires mapped sound and power-of-two sample ROM regions");
        }
        let mut bank = SoundBank {
            rom: RomView::with_image(sound_rom, BOOT_BANK),
            layout,
            samples: sample_words,
            metadata: Vec::new(),
            banks: [Bank::default(); 16],
            programs: [ProgramData::default(); 1024],
            rates: [0; 128],
            phase_rates: [0; 256],
            filters: [0; 2048],
            pitches: [0; 768],
            attenuation: [0; 128],
            pan: [0; 128],
            velocity_curves: [0; 512],
            budgets: [0; 12],
            bend_range: 0,
            board_bank_mask: 0,
            reset_start: 0,
            reset_end: 0,
        };
        bank.board_bank_mask = if bank.samples.len() >= SAMPLE_BANK_SIZE {
            (bank.samples.len() / SAMPLE_BANK_SIZE - 1) as u32
        } else {
            0
        };
        bank.metadata.reserve(0x10000);
        bank.decode_banks()?;

        let heap_base = u32::from(bank.rom.read_u16(layout.heap_base_ptr));
        let heap_limit = bank
            .rom
            .read_u32(layout.heap_limit_ptr_a)
            .wrapping_add(bank.rom.read_u32(layout.heap_limit_ptr_b));
        let heap_size = heap_limit
            .wrapping_sub(heap_base)
            .wrapping_sub(bank.rom.read_u32(layout.heap_reserve_ptr));
        let heap_next = bank.rom.read_u32(layout.heap_next_ptr);
        if heap_base >= HEAP_METADATA_OFFSET
            && heap_base - HEAP_METADATA_OFFSET + 8 <= bank.metadata.len() as u32
        {
            for i in 0..4u32 {
                bank.metadata[(heap_base - HEAP_METADATA_OFFSET + i) as usize] =
                    (heap_size >> (24 - i * 8)) as u8;
                bank.metadata[(heap_base - HEAP_METADATA_OFFSET + 4 + i) as usize] =
                    (heap_next >> (24 - i * 8)) as u8;
            }
        }
        bank.cache_programs();
        for i in 0..bank.rates.len() {
            bank.rates[i] = bank.rom.read_u16(layout.rate_table + 2 * i as u32);
        }
        for i in 0..bank.phase_rates.len() {
            bank.phase_rates[i] = bank.rom.read_u16(layout.phase_rate_table + 2 * i as u32);
        }
        for i in 0..bank.filters.len() {
            bank.filters[i] = bank.rom.read_u16(layout.filter_table + 2 * i as u32);
        }
        for i in 0..bank.pitches.len() {
            bank.pitches[i] = bank.rom.read_u16(layout.pitch_table + 2 * i as u32);
        }
        bank.bend_range = bank.rom.read_u16(layout.bend_range_ptr) as u8;
        bank.reset_start = (u32::from(bank.rom.read_u16(layout.reset_start_ptr)) << 16
            | u32::from(bank.rom.read_u16(layout.reset_start_ptr + 2)))
            & 0x1fffffe0;
        bank.reset_end = (u32::from(bank.rom.read_u16(layout.reset_end_ptr)) << 16
            | u32::from(bank.rom.read_u16(layout.reset_end_ptr + 2)))
            & 0x1fffffe0;
        for i in 0..128 {
            bank.attenuation[i] = bank.rom.read_byte(layout.attenuation_table + i as u32);
            bank.pan[i] = bank.rom.read_byte(layout.pan_table + i as u32);
        }
        for i in 0..512 {
            bank.velocity_curves[i] = bank.rom.read_byte(layout.velocity_curve_table + i as u32);
        }
        for i in 0..12 {
            bank.budgets[i] = bank.rom.read_byte(layout.budget_table + i as u32);
        }
        Ok(bank)
    }

    pub fn set_bank(&self, bank: u8) {
        self.rom.set_bank(bank);
    }

    /// The record `ProgramData::base` names.
    pub fn program_at(&self, offset: usize) -> Program<'_> {
        Program::new(&self.rom.image()[offset..][..Program::size])
    }

    pub fn program_data(&self, slot: u32) -> &ProgramData {
        &self.programs[slot as usize]
    }

    pub fn split_for(
        &self,
        patch: Layer,
        layer: u32,
        pitch: i32,
        selector: &mut u8,
        program_id: u16,
    ) -> Split {
        if patch.sample().table() {
            *selector = (self.board_bank_mask * 2) as u8;
            return Split::default();
        }
        self.split_lookup(patch.sample_id(), layer, pitch, selector, program_id)
    }

    pub fn split_for_region(
        &self,
        patch: DirectRegion,
        layer: u32,
        pitch: i32,
        selector: &mut u8,
        program_id: u16,
    ) -> Split {
        self.split_lookup(patch.sample_id(), layer, pitch, selector, program_id)
    }

    pub fn key_weight(&self, patch: Layer, key: i32) -> Option<i32> {
        let amount = i32::from(patch.weight_amount());
        let lo = i32::from(patch.weight_low());
        let hi = i32::from(patch.weight_high());
        if amount == -128 {
            return (key >= lo && key <= hi).then_some(127);
        }
        if amount < 0 {
            if key <= lo {
                return Some(127);
            }
            if key >= hi {
                return Some(127 + amount);
            }
            return Some(if hi <= lo {
                127
            } else {
                127 + amount + (-amount) * (hi - key) / (hi - lo)
            });
        }
        if key >= hi {
            return Some(127);
        }
        if key <= lo {
            return Some(127 - amount);
        }
        Some(if hi <= lo {
            127
        } else {
            127 - amount + amount * (key - lo) / (hi - lo)
        })
    }

    pub fn frequency(&self, pitch: i32) -> u16 {
        let mut pitch = i32::from(s16(pitch as u32));
        pitch = pitch.clamp(-0x4800, 0x5400);
        let mut shifts: u32 = 0;
        let result: u32 = if pitch < 0 {
            while pitch < 0 {
                pitch += 0xc00;
                shifts += 1;
            }
            u32::from(self.pitches[(pitch >> 2) as usize]) >> shifts
        } else {
            while pitch >= 0xc00 {
                pitch -= 0xc00;
                shifts += 1;
            }
            u32::from(self.pitches[(pitch >> 2) as usize]) << shifts
        };
        (result as u16) & 0xfffe
    }

    pub fn rate(&self, r: i32) -> u16 {
        self.rates[r.clamp(0, 99) as usize]
    }

    pub fn coefficient(&self, value: i32, b: u32) -> u16 {
        let index = value.clamp(0, 1023) as u32 + b;
        ((u32::from(self.filters[index as usize]) << 4) as u16) & 0xfff0
    }

    fn split_lookup(
        &self,
        id: u8,
        layer: u32,
        pitch: i32,
        selector: &mut u8,
        program_id: u16,
    ) -> Split {
        let bank_idx = i32::from(
            self.programs[program_slot(program_id) as usize].sample_banks[layer as usize],
        );
        if bank_idx == -2 {
            panic!("HLE instrument names missing sample bank");
        }
        let records = if bank_idx >= 0 {
            let b = &self.banks[bank_idx as usize];
            *selector = bank_idx as u8;
            if id >= b.count {
                panic!("HLE sample ID exceeds external directory");
            }
            let directory_at = b.offset as usize + 2 + id as usize * SPLIT_RECORD_SIZE;
            let relative =
                u16::from_be_bytes([self.metadata[directory_at], self.metadata[directory_at + 1]]);
            let offset = (b.offset as usize).wrapping_add_signed(isize::from(relative as i16));
            match self.metadata.get(offset..) {
                Some(tail) if tail.len() >= SPLIT_RECORD_SIZE => tail,
                _ => panic!("HLE sample offset exceeds metadata"),
            }
        } else {
            *selector = (self.board_bank_mask * 2) as u8;
            if id > 120 {
                panic!("HLE ROM split ID exceeds table");
            }
            let entry = self.layout.split_directory + u32::from(id) * 2;
            let offset = self.rom.read_u16(entry) as i16;
            let address = self
                .layout
                .split_table_base
                .wrapping_add_signed(i32::from(offset));
            self.rom.tail_from(address, SPLIT_RECORD_SIZE)
        };
        let key = ((pitch >> 8) as u8) as u32;
        records
            .as_chunks::<SPLIT_RECORD_SIZE>()
            .0
            .iter()
            .map(|chunk| Split::read(chunk))
            .find(|split| key <= u32::from(split.cutoff))
            .unwrap_or_else(|| panic!("HLE sample splits do not cover key"))
    }

    fn append_word(metadata: &mut Vec<u8>, w: u16) {
        metadata.push((w >> 8) as u8);
        metadata.push(w as u8);
    }

    #[allow(clippy::needless_range_loop)]
    fn decode_banks(&mut self) -> Result<(), &'static str> {
        let SoundBank {
            banks,
            metadata,
            samples,
            ..
        } = self;
        let samples: &[u16] = samples;
        let num_banks = if 16 < samples.len() / SAMPLE_HALF_BANK_SIZE {
            16
        } else {
            samples.len() / SAMPLE_HALF_BANK_SIZE
        };
        for b in 0..num_banks {
            let mut at: usize = 0;
            let base = b * SAMPLE_HALF_BANK_SIZE;
            let sample_word = |at: &mut usize| -> Result<u16, &'static str> {
                if *at >= SAMPLE_HALF_BANK_SIZE || base + *at >= samples.len() {
                    return Err("HLE sample metadata exceeds half-bank");
                }
                let word = samples[base + *at];
                *at += 1;
                Ok(word)
            };
            let flag = sample_word(&mut at)?;
            let packed = (flag & 0x8000) != 0;
            let data_word = |at: &mut usize| -> Result<u16, &'static str> {
                if !packed {
                    return sample_word(at);
                }
                let hi = sample_word(at)?;
                Ok((hi & 0xff00) | (sample_word(at)? >> 8))
            };
            let bank = &mut banks[b];
            bank.offset = metadata.len() as u32;
            SoundBank::append_word(metadata, flag);
            let mut last: u32 = 0;
            let mut valid = true;
            loop {
                let offset = data_word(&mut at)?;
                SoundBank::append_word(metadata, offset);
                if offset == 0 {
                    break;
                }
                let limit = if packed {
                    u32::from(offset) * 2 + 4
                } else {
                    u32::from(offset) + 8
                };
                if limit <= at as u32 * 2 || limit % 14 != 0 {
                    valid = false;
                    break;
                }
                last = if packed {
                    u32::from(offset) * 2
                } else {
                    u32::from(offset)
                };
                if packed {
                    let size = metadata.len();
                    metadata[size - 2] = ((u32::from(offset) + 1) >> 8) as u8;
                    metadata[size - 1] = (u32::from(offset) + 1) as u8;
                }
                if bank.count == u8::MAX {
                    return Err("HLE sample directory exceeds the 255-entry limit");
                }
                bank.count += 1;
                for _ in 0..6 {
                    let word = data_word(&mut at)?;
                    SoundBank::append_word(metadata, word);
                }
            }
            bank.probe = ((at as u32 * 2) << 8) | ((b as u32 & 1) << 28);
            if !valid || last == 0 {
                bank.count = 0;
                continue;
            }
            while at as u32 * 2 < last {
                let word = data_word(&mut at)?;
                SoundBank::append_word(metadata, word);
            }
            if at as u32 * 2 != last {
                return Err("HLE split metadata is not aligned");
            }
            loop {
                let begin = metadata.len();
                for _ in 0..7 {
                    let word = data_word(&mut at)?;
                    SoundBank::append_word(metadata, word);
                }
                if metadata[begin + 5] == 127 {
                    break;
                }
            }
            let tag = if base + (SAMPLE_TAG_PROBE_OFFSET as usize) < samples.len() {
                samples[base + SAMPLE_TAG_PROBE_OFFSET as usize]
            } else {
                0
            };
            bank.tag = if packed { (tag >> 8) as u8 } else { tag as u8 };
        }
        Ok(())
    }

    fn cache_programs(&mut self) {
        const BASES: [u32; 4] = [PROGRAM_DATA_BASE, PROGRAM_DATA_BASE, 0xc7b050, 0xc760a0];
        let image = self.rom.image();
        let rom_size = image.len();
        let banks = &self.banks;
        let find_bank = |tag: u8| -> i8 {
            let mut result: i8 = -2;
            for (b, bank) in banks.iter().enumerate() {
                if bank.count != 0 && bank.tag == tag {
                    result = b as i8;
                }
            }
            result
        };
        for bank_idx in 0..4u32 {
            let table_base = BASES[bank_idx as usize];
            let populated = (table_base >= SOUND_ROM_BASE)
                && (table_base - SOUND_ROM_BASE + PROGRAM_RECORD_STRIDE as u32 <= rom_size as u32)
                && (self.rom.get((table_base - SOUND_ROM_BASE + 2) as usize) != 0xff
                    || self.rom.get((table_base - SOUND_ROM_BASE + 3) as usize) != 0xff);
            for id in 0..256u32 {
                let slot = bank_idx * 256 + id;
                let data = &mut self.programs[slot as usize];
                data.sample_banks.fill(-1);
                data.base = None;
                data.enabled = 0;
                if !populated {
                    continue;
                }
                let mut index = id;
                let mut column = 0u32;
                let mut base = table_base;
                if index >= 80 {
                    base += PROGRAM_COLUMN_STRIDE;
                    index -= 80;
                    if index >= 10 {
                        index -= 10;
                        column += 1;
                    }
                }
                if index >= 40 {
                    index -= 40;
                    column += 1;
                }
                let addr = base + index * PROGRAM_RECORD_STRIDE as u32 + column;
                let offset = (addr - SOUND_ROM_BASE) as usize;
                let Some(record) = image.get(offset..offset + PROGRAM_RECORD_STRIDE) else {
                    continue;
                };
                data.base = Some(offset);
                data.enabled = Program::new(record).enabled();
                if data.enabled == 0 {
                    let mut mask: u32 = 0;
                    for i in 0..4 {
                        mask = (mask << 8) | u32::from(record[PROGRAM_BANK_MASK_OFFSET + 2 * i]);
                    }
                    if record[PROGRAM_MAGIC_OFFSET_0] == b'X'
                        && record[PROGRAM_MAGIC_OFFSET_1] == b'E'
                    {
                        for (i, bank) in data.sample_banks.iter_mut().enumerate().take(17) {
                            if (mask & (1u32 << i)) != 0 {
                                *bank = find_bank(record[PROGRAM_DEFAULT_BANK_OFFSET]);
                            }
                        }
                    }
                } else {
                    for layer in 0..3 {
                        let p = &record[layer * Layer::size..][..Layer::size];
                        let mut marker: u32 = 0;
                        let mut tag: u32 = 0;
                        for i in (0..16).step_by(2) {
                            if (p[i] & 128) != 0 {
                                marker |= 1u32 << i;
                            }
                            if (p[20 + i] & 128) != 0 {
                                tag |= 1u32 << (i / 2);
                            }
                        }
                        if marker == 0x5515 {
                            data.sample_banks[layer] = find_bank(tag as u8);
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hle::driver_layout::STANDARD;

    #[test]
    fn sample_directory_entry_count_does_not_wrap() {
        let entries = 256usize;
        let mut samples = vec![0u16; SAMPLE_HALF_BANK_SIZE];
        let last = 14 * entries as u32 + 6;
        let mut at = 1usize;
        for _ in 0..entries {
            samples[at] = last as u16;
            at += 7;
        }
        at = last as usize / 2;
        samples[at + 2] = 127;
        samples[SAMPLE_TAG_PROBE_OFFSET as usize] = 5;

        let result = SoundBank::try_new(
            vec![0u8; 0x80000].into(),
            samples.into_boxed_slice(),
            &STANDARD,
        );
        assert_eq!(
            result.err(),
            Some("HLE sample directory exceeds the 255-entry limit")
        );
    }
}
