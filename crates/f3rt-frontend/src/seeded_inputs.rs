//! `tools/runner/inputs.{hpp,cpp}`: the seeded gameplay input schedule used by runners and tools.

use f3rt_machine::Machine;

/// Applies standard 16-bit gameplay word (bits 0..3 dirs, 4..6 buttons, 7 start, 8 coin) to the
/// machine.
pub fn apply_gameplay_word(machine: &mut Machine, word: u16) {
    const MASKS: [u32; 7] = [1, 2, 4, 8, 1, 2, 4];
    for (index, mask) in MASKS.iter().enumerate() {
        // Player-0/1 ports carry the seven gameplay keys.
        let _ = machine.set_input(
            if index < 4 { 1 } else { 0 },
            *mask,
            word & (1u16 << index) != 0,
        );
    }
    let _ = machine.set_input(0, 0x1000, word & 0x80 != 0);
    if word & 0x100 != 0 {
        machine.system_inputs &= !0x10;
    } else {
        machine.system_inputs |= 0x10;
    }
}

/// `ScheduleConfig`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScheduleConfig {
    pub versus: bool,
    pub p1_coin_frame: u32,
    pub p1_coin_duration: u32,
    pub p2_coin_frame: u32,
    pub p2_coin_duration: u32,
    pub start_begin: u32,
    pub start_end: u32,
    pub start_period: u32,
    pub start_pulse_len: u32,
    pub p2_start_offset: u32,
    pub mashing_begin: u32,
    pub mashing_period: u32,
}

impl Default for ScheduleConfig {
    fn default() -> ScheduleConfig {
        ScheduleConfig {
            versus: true,
            p1_coin_frame: 700,
            p1_coin_duration: 20,
            p2_coin_frame: 740,
            p2_coin_duration: 20,
            start_begin: 800,
            start_end: 2400,
            start_period: 90,
            start_pulse_len: 5,
            p2_start_offset: 45,
            mashing_begin: 1200,
            mashing_period: 6,
        }
    }
}

const LCG_MULTIPLIER: u64 = 6_364_136_223_846_793_005;
const LCG_INCREMENT: u64 = 1_442_695_040_888_963_407;

/// Seeded PRNG LCG gameplay scheduler (formerly `GameplaySchedule`).
#[derive(Clone, Debug)]
pub struct SeededScheduleInputSource {
    seed: u64,
    config: ScheduleConfig,
    current_frame: u64,
    rng1: u64,
    rng2: u64,
    p1_keys: [bool; 7],
    p2_keys: [bool; 7],
    current_words: [u16; 2],
}

impl SeededScheduleInputSource {
    pub fn new(seed: u64, config: ScheduleConfig) -> SeededScheduleInputSource {
        let mut source = SeededScheduleInputSource {
            seed,
            config,
            current_frame: 0,
            rng1: 0,
            rng2: 0,
            p1_keys: [false; 7],
            p2_keys: [false; 7],
            current_words: [0; 2],
        };
        source.reset();
        source
    }

    pub fn reset(&mut self) {
        self.current_frame = 0;
        self.rng1 = self.seed;
        self.rng2 = self.seed ^ 0x9e37_79b9_7f4a_7c15;
        self.p1_keys = [false; 7];
        self.p2_keys = [false; 7];
        self.current_words = [0; 2];
    }

    fn advance_internal(&mut self, frame: u64) {
        let config = self.config;
        let phase_of = |period: u32| (frame % u64::from(period)) as u32;
        let p1_coin = frame >= u64::from(config.p1_coin_frame)
            && frame < u64::from(config.p1_coin_frame) + u64::from(config.p1_coin_duration);
        let p2_coin = config.versus
            && frame >= u64::from(config.p2_coin_frame)
            && frame < u64::from(config.p2_coin_frame) + u64::from(config.p2_coin_duration);

        let mut p1_start = false;
        if frame >= u64::from(config.start_begin) && frame < u64::from(config.start_end) {
            let phase = phase_of(config.start_period);
            p1_start = phase < config.start_pulse_len;
        }

        let mut p2_start = false;
        if config.versus
            && frame >= u64::from(config.start_begin)
            && frame < u64::from(config.start_end)
        {
            let phase = phase_of(config.start_period);
            p2_start = phase >= config.p2_start_offset
                && phase - config.p2_start_offset < config.start_pulse_len;
        }

        if frame >= u64::from(config.mashing_begin)
            && frame.is_multiple_of(u64::from(config.mashing_period))
        {
            self.rng1 = self
                .rng1
                .wrapping_mul(LCG_MULTIPLIER)
                .wrapping_add(LCG_INCREMENT);
            let key1 = ((self.rng1 >> 33) % 7) as usize;
            self.p1_keys[key1] = (self.rng1 >> 20) & 1 != 0;

            if config.versus {
                self.rng2 = self
                    .rng2
                    .wrapping_mul(LCG_MULTIPLIER)
                    .wrapping_add(LCG_INCREMENT);
                let key2 = ((self.rng2 >> 33) % 7) as usize;
                self.p2_keys[key2] = (self.rng2 >> 20) & 1 != 0;
            }
        }

        let mut word1 = u16::from(p1_coin) << 8 | u16::from(p1_start) << 7;
        for (index, held) in self.p1_keys.iter().enumerate() {
            if *held {
                word1 |= 1u16 << index;
            }
        }

        let mut word2 = u16::from(p2_coin) << 8 | u16::from(p2_start) << 7;
        if config.versus {
            for (index, held) in self.p2_keys.iter().enumerate() {
                if *held {
                    word2 |= 1u16 << index;
                }
            }
        }

        self.current_words = [word1, word2];
    }

    /// Frame `f`'s words; the schedule replays from the start when time moves backwards.
    pub fn step(&mut self, frame: u64) -> [u16; 2] {
        if frame < self.current_frame {
            self.reset();
        }
        while self.current_frame < frame {
            self.advance_internal(self.current_frame);
            self.current_frame += 1;
        }
        self.advance_internal(frame);
        self.current_frame = frame + 1;
        self.current_words
    }

    pub fn apply(&mut self, machine: &mut Machine, frame: u64) {
        let words = self.step(frame);
        apply_gameplay_word(machine, words[0]);
    }

    pub fn seed(&self) -> u64 {
        self.seed
    }

    pub fn config(&self) -> &ScheduleConfig {
        &self.config
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::fixture;

    fn versus_off() -> ScheduleConfig {
        ScheduleConfig {
            versus: false,
            ..ScheduleConfig::default()
        }
    }

    #[test]
    fn coin_windows_are_half_open() {
        let mut schedule = SeededScheduleInputSource::new(1, versus_off());
        assert_eq!(schedule.step(699)[0] & 0x100, 0);
        assert_eq!(schedule.step(700)[0] & 0x100, 0x100);
        assert_eq!(schedule.step(719)[0] & 0x100, 0x100);
        assert_eq!(schedule.step(720)[0] & 0x100, 0);
    }

    #[test]
    fn start_pulses_follow_the_period_and_p2_offset() {
        let mut schedule = SeededScheduleInputSource::new(1, ScheduleConfig::default());
        // Frame 800 is phase 800 % 90 = 80, so the window's phase is `frame % 90`.
        for frame in 800..1000u64 {
            let words = schedule.step(frame);
            let phase = (frame % 90) as u32;
            assert_eq!(words[0] & 0x80 != 0, phase < 5, "P1 start at frame {frame}");
            assert_eq!(
                words[1] & 0x80 != 0,
                (45..50).contains(&phase),
                "P2 start at frame {frame}"
            );
        }
        // Outside the start window nothing pulses.
        let mut schedule = SeededScheduleInputSource::new(1, ScheduleConfig::default());
        assert_eq!(schedule.step(799)[0] & 0x80, 0);
        assert_eq!(schedule.step(2400)[0] & 0x80, 0);
    }

    #[test]
    fn p2_start_pulse_can_extend_past_u32_max() {
        let config = ScheduleConfig {
            start_begin: 0,
            start_end: 2,
            start_period: u32::MAX,
            start_pulse_len: u32::MAX,
            p2_start_offset: 1,
            ..ScheduleConfig::default()
        };
        let mut schedule = SeededScheduleInputSource::new(0, config);
        assert_eq!(schedule.step(0), [0x80, 0]);
        assert_eq!(schedule.step(1), [0x80, 0x80]);
        assert_eq!(schedule.step(2), [0, 0]);
    }

    #[test]
    fn mashing_is_deterministic_and_replayable() {
        let mut first = SeededScheduleInputSource::new(1, versus_off());
        let forward: Vec<u16> = (1200..1300).map(|frame| first.step(frame)[0]).collect();
        assert!(forward.iter().any(|word| word & 0x7f != 0));
        assert!(forward.iter().any(|word| word & 0x7f == 0));
        let mut replay = SeededScheduleInputSource::new(1, versus_off());
        for (offset, expected) in forward.iter().enumerate() {
            assert_eq!(replay.step(1200 + offset as u64)[0], *expected);
        }
        // Moving backwards replays the same words from the start.
        assert_eq!(first.step(1250)[0], forward[50]);
        let mut other = SeededScheduleInputSource::new(2, versus_off());
        let different =
            (1200..1300).any(|frame| other.step(frame)[0] != forward[(frame - 1200) as usize]);
        assert!(different, "the schedule seed selects the mash sequence");
    }

    #[test]
    fn versus_off_leaves_player_two_neutral() {
        let mut schedule = SeededScheduleInputSource::new(7, versus_off());
        for frame in 0..2500 {
            assert_eq!(schedule.step(frame)[1], 0);
        }
        let mut versus = SeededScheduleInputSource::new(7, ScheduleConfig::default());
        assert!(
            (740..760).all(|frame| versus.step(frame)[1] & 0x100 != 0),
            "versus mode coins in player two"
        );
    }

    #[test]
    fn reset_restores_the_initial_schedule() {
        let mut schedule = SeededScheduleInputSource::new(3, ScheduleConfig::default());
        let first = schedule.step(1300);
        schedule.step(2000);
        schedule.reset();
        assert_eq!(schedule.step(1300), first);
        assert_eq!(schedule.seed(), 3);
        assert_eq!(schedule.config().p1_coin_frame, 700);
    }

    #[test]
    fn apply_gameplay_word_drives_ports_and_coin_line() {
        const BUTTONS_P1: u32 = 0x4a0002;
        const JOYSTICK_P1: u32 = 0x4a0006;
        let mut machine = fixture::machine();
        apply_gameplay_word(&mut machine, 0x1ff);
        assert_eq!(
            machine.read16(JOYSTICK_P1),
            0xfff0,
            "directions reach the P1 joystick nibble"
        );
        assert_eq!(
            machine.read16(BUTTONS_P1),
            0xeff8,
            "buttons 1-3 reach the P1 button nibble and bit 7 presses start"
        );
        assert_eq!(machine.system_inputs & 0x10, 0, "coin 1 pressed");
        apply_gameplay_word(&mut machine, 0);
        assert_eq!(machine.system_inputs & 0x10, 0x10, "coin 1 released");
        assert_eq!(machine.read16(BUTTONS_P1), 0xffff);
    }

    #[test]
    fn apply_feeds_player_one_words_to_the_machine() {
        let mut schedule = SeededScheduleInputSource::new(1, versus_off());
        let expected = schedule.step(900)[0];
        let mut direct = fixture::machine();
        apply_gameplay_word(&mut direct, expected);
        let mut applied = fixture::machine();
        let mut schedule = SeededScheduleInputSource::new(1, versus_off());
        schedule.apply(&mut applied, 900);
        assert_eq!(applied.inputs, direct.inputs);
        assert_eq!(applied.system_inputs, direct.system_inputs);
    }
}
