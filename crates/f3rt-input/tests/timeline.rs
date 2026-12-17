use f3rt_input::InputScript;
use f3rt_machine::memory_map::{RAM_BASE, RAM_PHYSICAL_END};
use proptest::prelude::*;
use std::fmt::Write;

const KEYS: [&str; 14] = [
    "up", "down", "left", "right", "b1", "b2", "b3", "start", "coin", "service", "test", "b4",
    "b5", "b6",
];

fn names(keys: &[usize]) -> String {
    keys.iter()
        .map(|&key| KEYS[key])
        .collect::<Vec<_>>()
        .join("+")
}

#[derive(Clone, Debug)]
struct Input {
    start: usize,
    count: usize,
    player: usize,
    keys: Vec<usize>,
    mash: Option<(u64, u64)>,
}

fn input() -> impl Strategy<Value = Input> {
    let periods = prop_oneof![
        6 => 1u64..10,
        2 => (1u64 << 32)..(1u64 << 32) + 5,
        1 => Just(u64::MAX),
    ];
    (
        0usize..8,
        1usize..=24,
        0usize..4,
        prop::collection::vec(0usize..KEYS.len(), 1..6),
        prop::option::weighted(0.65, (any::<u64>(), periods)),
    )
        .prop_map(|(start, count, player, keys, mash)| Input {
            start,
            count,
            player,
            keys,
            mash,
        })
}

impl Input {
    fn encode(&self, base: u64, by_count: bool) -> String {
        let first = base + self.start as u64;
        let last = first + (self.count - 1) as u64;
        let range = if by_count {
            format!("{first}+{}", self.count)
        } else if self.count == 1 {
            format!("{first:#x}")
        } else if last == u64::MAX {
            format!("{first:#x}-end")
        } else {
            format!("{first:#x}-{last:#x}")
        };
        let mut text = format!("{range}\t");
        if self.player != 0 || by_count {
            write!(text, "p{} ", self.player + 1).unwrap();
        }
        if let Some((seed, period)) = self.mash {
            write!(text, "mash seed={seed:#x} period={period} keys=").unwrap();
        }
        writeln!(text, "{} # held\r", names(&self.keys)).unwrap();
        text
    }

    fn word(&self, elapsed: usize) -> u16 {
        let Some((seed, period)) = self.mash else {
            return self.keys.iter().fold(0, |word, key| word | 1 << key);
        };
        // Replay exactly the events through this frame from the seed, with no cached cursor.
        let mut rng = seed;
        let mut pressed = [false; KEYS.len()];
        for _ in 0..=elapsed as u64 / period {
            rng = (u128::from(rng) * 6_364_136_223_846_793_005 + 1_442_695_040_888_963_407) as u64;
            let key = self.keys[(rng >> 33) as usize % self.keys.len()];
            pressed[key] = rng & (1 << 20) != 0;
        }
        pressed
            .into_iter()
            .rev()
            .fold(0, |word, down| word * 2 + u16::from(down))
    }
}

fn boundary() -> impl Strategy<Value = u64> {
    prop_oneof![0..=8u64, u64::MAX - 8..=u64::MAX, any::<u64>()]
}

proptest! {
    #[test]
    fn seeking_and_rewinding_match_a_flat_timeline(
        base in prop::sample::select(vec![1u64, u32::MAX as u64 - 5, u64::MAX - 30]),
        inputs in prop::collection::vec(input(), 1..9),
        seeks in prop::collection::vec(0usize..31, 1..40),
    ) {
        let mut timeline = [[0u16; 4]; 31];
        for input in &inputs {
            for elapsed in 0..input.count {
                timeline[input.start + elapsed][input.player] |= input.word(elapsed);
            }
        }
        let parse = |by_count| {
            let text: String = inputs.iter().map(|input| input.encode(base, by_count)).collect();
            InputScript::parse(&text, "generated").map_err(|err| TestCaseError::fail(format!("{err}\n{text}")))
        };
        let mut script = parse(true)?;
        let mut sequential = parse(false)?;
        for offset in seeks {
            prop_assert_eq!(script.words(base + offset as u64), timeline[offset], "seek {}", offset);
        }
        let mut branch = script.clone();
        for (offset, &expected) in timeline.iter().enumerate() {
            let frame = base + offset as u64;
            prop_assert_eq!(sequential.words(frame), expected, "forward {}", frame);
            prop_assert_eq!(script.words(frame), expected, "rewind {}", frame);
            prop_assert_eq!(branch.words(base + 30 - offset as u64), timeline[30 - offset]);
        }
        prop_assert_eq!(script.words(base + 30), timeline[30]);
        prop_assert_eq!(branch.words(base - 1), [0; 4]);
    }

    #[test]
    fn dilating_mash_frames_preserves_every_transition(
        seed in any::<u64>(),
        keys in prop::collection::vec(0usize..KEYS.len(), 1..6),
        period in prop_oneof![2u64..20, 0x1_8000_0000u64..0x2_0000_0000],
        steps in 1u64..32,
    ) {
        let first = u64::MAX - period * steps;
        let parse = |start: u64, period: u64| {
            let text = format!("{start}-end mash keys={} seed={seed} period={period:#X}", names(&keys));
            InputScript::parse(&text, "dilation").unwrap()
        };
        let mut dense = parse(1, 1);
        let mut sparse = parse(first, period);
        let mut previous = [0; 4];
        for event in 0..=steps {
            let frame = first + event * period;
            prop_assert_eq!(sparse.words(frame - 1), previous);
            previous = dense.words(event + 1);
            prop_assert_eq!(sparse.words(frame), previous, "event {} at {}", event, frame);
        }
        prop_assert_eq!(sparse.words(first), dense.words(1));
        prop_assert_eq!(sparse.words(u64::MAX), previous);
    }

    #[test]
    fn counts_cover_exactly_the_representable_frames(first in boundary(), count in boundary()) {
        let text = format!("{first}+{count:#x} p4 b6");
        let script = InputScript::parse(&text, "range");
        let stop = u128::from(first) + u128::from(count);
        let valid = first > 0 && count > 0 && stop <= 1u128 << 64;
        prop_assert_eq!(script.is_ok(), valid, "{}", text);
        if let Ok(mut script) = script {
            for frame in [first - 1, first, (stop - 1) as u64, stop as u64, u64::MAX] {
                let active = frame >= first && u128::from(frame) < stop;
                prop_assert_eq!(script.words(frame), [0, 0, 0, if active { 1 << 13 } else { 0 }]);
            }
        }
    }

    #[test]
    fn empty_control_names_are_not_silently_dropped(
        keys in prop::collection::vec(0usize..KEYS.len(), 1..6),
        at in 0usize..6,
        mash in any::<bool>(),
    ) {
        let mut controls: Vec<_> = keys.iter().map(|&i| KEYS[i]).collect();
        controls.insert(at.min(keys.len()), "");
        let prefix = if mash { "mash keys=" } else { "" };
        let text = format!("1 coin\n# comment\n2 p3 {prefix}{}", controls.join("+"));
        let result = InputScript::parse(&text, "controls");
        prop_assert!(matches!(result, Err(err) if err.starts_with("controls:3:")), "{}", text);
    }

    #[test]
    fn overlapping_pokes_rewrite_ram_in_source_order(
        near_end in any::<bool>(),
        writes in prop::collection::vec((0usize..8, 1usize..9, 0usize..8, 0usize..3, any::<u32>()), 1..12),
    ) {
        let size = (RAM_PHYSICAL_END - RAM_BASE) as usize;
        let window = if near_end { size - 8 } else { 0 };
        let first = u64::MAX - 7;
        let mut text = String::new();
        let mut timeline = [[0xa5; 8]; 8];
        for (start, count, offset, kind, value) in writes {
            let (suffix, width) = [("b", 1), ("w", 2), ("l", 4)][kind];
            let count = count.min(8 - start);
            let offset = offset.min(8 - width);
            let address = RAM_BASE as usize + window + offset;
            let bytes = value.to_be_bytes();
            let value = u64::from(value) % (1 << (width * 8));
            writeln!(text, "{}+{count} poke {address:#x}.{suffix}={value}", first + start as u64).unwrap();
            for row in &mut timeline[start..start + count] {
                row[offset..offset + width].copy_from_slice(&bytes[4 - width..]);
            }
        }
        let script = InputScript::parse(&text, "pokes").unwrap();
        let mut ram = vec![0xa5; size];
        let mut expected = vec![0xa5; size];
        for index in [4, 7, 6, 0, 3, 1, 2, 5, 4] {
            ram[window..window + 8].fill(0xa5);
            expected[window..window + 8].copy_from_slice(&timeline[index]);
            script.poke_ram(&mut ram, first + index as u64);
            prop_assert!(ram == expected, "offset {} in {}", index, text);
        }
    }

    #[test]
    fn poke_boundaries_respect_both_address_and_value(
        spec in prop::sample::select(vec![("b", 1u32), ("w", 2), ("l", 4)]),
        distance in 0u32..6,
        raw in boundary(),
    ) {
        let (suffix, width) = spec;
        let limit = 1u64 << (8 * width);
        for address in [RAM_BASE - 1, RAM_BASE, RAM_PHYSICAL_END - distance] {
            for value in [raw, limit - 1, limit] {
                let text = format!("1-end poke {address:#x}.{suffix}={value}");
                let valid = address >= RAM_BASE && address + width <= RAM_PHYSICAL_END && value < limit;
                prop_assert_eq!(InputScript::parse(&text, "poke").is_ok(), valid, "{}", text);
            }
        }
    }
}
