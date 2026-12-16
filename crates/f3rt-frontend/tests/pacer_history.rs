use f3rt_frontend::audio_pacer::{AudioPacer, AudioPacerConfig};
use proptest::prelude::*;

#[derive(Clone, Debug)]
struct Burst {
    reset: bool,
    repeats: u16,
    queued: usize,
    chunk: usize,
    after: usize,
}

fn near(n: usize) -> impl Strategy<Value = usize> {
    n.saturating_sub(1)..=n.saturating_add(1)
}

fn histories() -> impl Strategy<Value = (AudioPacerConfig, Vec<Burst>)> {
    let rate = prop_oneof![Just(1u32), Just(48_000), Just(u32::MAX), any::<u32>()];
    let ms = prop_oneof![Just(0u32), Just(50), Just(u32::MAX), any::<u32>()];
    let target = prop_oneof![0usize..4096, near(usize::MAX), any::<usize>()];
    (rate, ms, target, any::<bool>()).prop_flat_map(
        |(rate, max_queue_ms, target_frames, throttle)| {
            let config = AudioPacerConfig {
                rate,
                max_queue_ms,
                target_frames,
                throttle,
            };
            let extra = u128::from(rate) * u128::from(max_queue_ms) / 1000;
            let cap = usize::try_from(target_frames as u128 + extra).unwrap_or(usize::MAX);
            let queued = prop_oneof![near(0), near(cap), near(target_frames), any::<usize>()];
            let chunk = prop_oneof![0usize..4096, near(target_frames), any::<usize>()];
            let max_queue = i32::MAX as usize / 4;
            let after = prop_oneof![
                near(0),
                0usize..8192,
                near(target_frames),
                near(cap),
                0..=max_queue
            ]
            .prop_map(move |frames| frames.min(max_queue));
            let repeats = prop_oneof![5 => Just(1u16), 4 => 2u16..=128, 1 => 1024u16..=8192];
            let burst = (any::<bool>(), repeats, queued, chunk, after).prop_map(
                |(reset, repeats, queued, chunk, after)| Burst {
                    reset,
                    repeats,
                    queued,
                    chunk,
                    after,
                },
            );
            (Just(config), prop::collection::vec(burst, 1..16))
        },
    )
}

proptest! {
    #[test]
    fn pacing_matches_constant_queue_bursts((config, bursts) in histories()) {
        let mut pacer = AudioPacer::new(config);
        let target = config.target_frames;
        let mut error = 0.0;
        let (mut drops, mut samples, mut sum, mut peak) = (0u64, 0u64, 0u128, 0usize);
        for Burst { reset, repeats, queued, chunk, after } in bursts {
            if reset {
                pacer.reset();
                error = 0.0;
            }
            let excess = queued.saturating_sub(target) as u128;
            let drop = config.throttle && excess * 1000 > u128::from(config.rate) * u128::from(config.max_queue_ms);
            let empty = config.throttle && (drop || queued == 0);
            let lead = if empty { target.saturating_sub(chunk) } else { 0 };
            let initial = if empty { 0.0 } else { error };
            for n in 1..=repeats {
                let action = pacer.before_push(queued, chunk);
                prop_assert_eq!((action.drop_backlog, action.lead_silence_frames), (drop, lead));
                let ratio = pacer.after_push(after);
                if n == 1 || n == repeats / 2 || n == repeats {
                    if config.throttle && target > 0 {
                        let k = if empty { 1 } else { i32::from(n) };
                        let retained = (63.0f64 / 64.0).powi(k);
                        let observed = after as f64 / target as f64 - 1.0;
                        error = retained * initial + (1.0 - retained) * observed;
                    }
                    let expected = 1.0 + error.clamp(-1.0, 1.0) / 200.0;
                    prop_assert!((ratio - expected).abs() < 1e-12, "sample {}: {} vs {}", n, ratio, expected);
                }
            }
            drops += u64::from(drop) * u64::from(repeats);
            samples += u64::from(repeats);
            sum += after as u128 * u128::from(repeats);
            peak = peak.max(after);
            let stats = pacer.stats();
            prop_assert_eq!((stats.drops, stats.queue_samples), (drops, samples));
            prop_assert_eq!(u128::from(stats.queue_sum), sum);
            prop_assert_eq!(stats.queue_max, peak as u64);
        }
    }
}
