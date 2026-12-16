use f3rt_frontend::seeded_inputs::{ScheduleConfig, SeededScheduleInputSource};
use proptest::prelude::*;

const FRAMES: usize = 64;

fn duration() -> impl Strategy<Value = u32> {
    prop_oneof![4 => 0..25u32, 1 => (0..16u32).prop_map(|n| u32::MAX - n)]
}

fn schedules() -> impl Strategy<Value = ScheduleConfig> {
    let pulses = prop_oneof![
        4 => (1..17u32, 0..17u32, 0..17u32),
        1 => (Just(u32::MAX), duration(), 1..17u32),
    ];
    (
        any::<bool>(),
        (0..32u32, duration()),
        (0..32u32, duration()),
        (0..32u32, 0..40u32),
        pulses,
        (0..32u32, 1..13u32),
    )
        .prop_map(
            |(
                versus,
                (p1, len1),
                (p2, len2),
                (begin, len),
                (period, width, offset),
                (mash, tick),
            )| {
                ScheduleConfig {
                    versus,
                    p1_coin_frame: p1,
                    p1_coin_duration: len1,
                    p2_coin_frame: p2,
                    p2_coin_duration: len2,
                    start_begin: begin,
                    start_end: begin + len,
                    start_period: period,
                    start_pulse_len: width,
                    p2_start_offset: offset,
                    mashing_begin: mash,
                    mashing_period: tick,
                }
            },
        )
}

fn calendar(seed: u64, config: ScheduleConfig) -> [[u16; 2]; FRAMES] {
    let mut words = [[0; 2]; FRAMES];
    let players = [
        (config.p1_coin_frame, config.p1_coin_duration, 0, seed),
        (
            config.p2_coin_frame,
            config.p2_coin_duration,
            config.p2_start_offset,
            seed ^ 0x9e37_79b9_7f4a_7c15,
        ),
    ];
    for (player, (coin, duration, offset, mut rng)) in players.into_iter().enumerate() {
        if player == 1 && !config.versus {
            break;
        }
        for frame in words.iter_mut().skip(coin as usize).take(duration as usize) {
            frame[player] |= 0x100;
        }

        // Paint each pulse on an absolute timeline, clipped to its cycle and the start window.
        let period = u64::from(config.start_period);
        for cycle in (0..FRAMES as u64).step_by(period as usize) {
            let pulse = cycle + u64::from(offset);
            let begin = pulse.max(u64::from(config.start_begin));
            let end = (pulse + u64::from(config.start_pulse_len))
                .min(cycle + period)
                .min(u64::from(config.start_end))
                .min(FRAMES as u64);
            for frame in begin..end {
                words[frame as usize][player] |= 0x80;
            }
        }

        // Each mash event overwrites one key from that frame onward, not the entire word.
        for tick in (0..FRAMES).step_by(config.mashing_period as usize) {
            if tick < config.mashing_begin as usize {
                continue;
            }
            rng = (u128::from(rng) * 6_364_136_223_846_793_005 + 1_442_695_040_888_963_407) as u64;
            let mask = 1 << ((rng >> 33) % 7);
            for frame in &mut words[tick..] {
                if rng & (1 << 20) == 0 {
                    frame[player] &= !mask;
                } else {
                    frame[player] |= mask;
                }
            }
        }
    }
    words
}

proptest! {
    #[test]
    fn queries_match_event_calendar(
        seed in any::<u64>(),
        config in schedules(),
        queries in prop::collection::vec((0..FRAMES, 0..8u8), 0..25),
    ) {
        let expected = calendar(seed, config);
        let mut schedule = SeededScheduleInputSource::new(seed, config);
        for (frame, word) in expected.into_iter().enumerate() {
            prop_assert_eq!(schedule.step(frame as u64), word, "frame {}", frame);
        }
        for (frame, action) in queries {
            if action == 0 {
                schedule.reset();
            }
            prop_assert_eq!(schedule.step(frame as u64), expected[frame], "seek to {}", frame);
            if action == 1 {
                prop_assert_eq!(schedule.step(frame as u64), expected[frame], "repeat {}", frame);
            }
        }
    }
}
