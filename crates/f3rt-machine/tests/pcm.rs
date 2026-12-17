use std::collections::VecDeque;

use f3rt_audio::hle::core::{Core, PcmSink};
use f3rt_audio::pcm_ring::{CAPACITY, PcmRing};
use proptest::prelude::*;

#[derive(Clone, Copy, Debug)]
enum Drain {
    Float,
    Signed,
    Released,
}

#[derive(Clone, Copy, Debug)]
enum Op {
    Write(usize),
    Close(isize),
    Read(Drain, usize),
    Discard,
}

fn history() -> impl Strategy<Value = Vec<Op>> {
    let drain = prop_oneof![
        1 => Just(Drain::Float),
        1 => Just(Drain::Signed),
        3 => Just(Drain::Released),
    ];
    let limit = prop_oneof![
        1 => Just(0),
        1 => Just(1),
        4 => 2..=512usize,
        1 => Just(CAPACITY + 1),
    ];
    let op = prop_oneof![
        6 => (1..=512usize).prop_map(Op::Write),
        1 => (CAPACITY - 1..=CAPACITY + 1).prop_map(Op::Write),
        3 => Just(Op::Close(0)),
        2 => (-512..=512isize).prop_map(Op::Close),
        6 => (drain, limit).prop_map(|(kind, n)| Op::Read(kind, n)),
        1 => Just(Op::Discard),
    ];
    prop::collection::vec(op, 0..16)
}

// Exact multiples of half an i16 step, with one channel extending into clipping.
fn stereo(id: usize) -> [i32; 2] {
    [
        (id % 131_072) as i32 - 65_536,
        (id * 257 % 262_144) as i32 - 131_072,
    ]
}

fn float(sample: i32) -> f32 {
    sample as f32 / 65536.0
}

fn signed(sample: i32) -> i16 {
    (sample / 2).clamp(i16::MIN as i32, i16::MAX as i32) as i16
}

fn replay(ops: impl Iterator<Item = Op>) {
    let mut ring = PcmRing::new();
    let mut retained = VecDeque::new();
    let mut written = 0usize;
    let mut boundaries = vec![0];
    let mut block = [0.0; 2 * Core::BLOCK_FRAMES];

    for (step, op) in ops.enumerate() {
        match op {
            Op::Write(n) => {
                for start in (written..written + n).step_by(Core::BLOCK_FRAMES) {
                    let frames = Core::BLOCK_FRAMES.min(written + n - start);
                    let (pairs, _) = block[..2 * frames].as_chunks_mut::<2>();
                    for (i, pair) in pairs.iter_mut().enumerate() {
                        *pair = stereo(start + i).map(float);
                    }
                    ring.write(&block[..2 * frames], frames);
                }
                retained.extend(written..written + n);
                written += n;
                retained.drain(..retained.len().saturating_sub(CAPACITY));
            }
            Op::Close(skew) => {
                // The worker may be ahead of or behind a video boundary.
                let end = written
                    .saturating_add_signed(skew)
                    .max(*boundaries.last().unwrap());
                ring.close_frame(end as u64);
                boundaries.push(end);
            }
            Op::Discard => {
                ring.discard();
                retained.clear();
                boundaries.clear();
                boundaries.push(written);
            }
            Op::Read(kind, limit) => {
                let end = match kind {
                    Drain::Released => boundaries.iter().rev().nth(1).copied().unwrap_or(0),
                    Drain::Float | Drain::Signed => written,
                };
                let n = retained
                    .iter()
                    .take(limit)
                    .take_while(|&&id| id < end)
                    .count();
                let expected = retained.drain(..n);
                match kind {
                    Drain::Float => {
                        let mut out = vec![f32::NAN; 2 * limit];
                        assert_eq!(ring.drain(&mut out, limit), n, "step {step}: {op:?}");
                        for (&pair, id) in out.as_chunks::<2>().0.iter().zip(expected) {
                            let [a, b] = stereo(id);
                            assert_eq!(pair, [float(b), float(a)], "step {step}, frame {id}");
                        }
                    }
                    Drain::Signed | Drain::Released => {
                        let mut out = vec![0; 2 * limit];
                        let count = match kind {
                            Drain::Released => ring.drain_released(&mut out, limit),
                            _ => ring.drain_i16(&mut out, limit),
                        };
                        assert_eq!(count, n, "step {step}: {op:?}");
                        for (&pair, id) in out.as_chunks::<2>().0.iter().zip(expected) {
                            let [a, b] = stereo(id);
                            assert_eq!(pair, [signed(b), signed(a)], "step {step}, frame {id}");
                        }
                    }
                }
            }
        }
        assert_eq!(ring.available(), retained.len(), "step {step}: {op:?}");
    }
}

proptest! {
    #[test]
    fn pcm_matches_retained_stereo_history(
        prefix in history(), suffix in history(), n in 2..=Core::BLOCK_FRAMES, extra in 0..=3usize,
    ) {
        use Drain::{Float, Released, Signed};
        use Op::{Close, Discard, Read, Write};

        // Leave a partially consumed released frame next to held PCM at capacity - 1 .. + 2.
        let crossing = [
            Discard, Write(n), Close(0), Write(n), Read(Released, n), Close(0),
            Read(Released, 1), Write(CAPACITY - 2 * n + extra), Read(Released, CAPACITY),
            Close(0), Read(Released, CAPACITY), Read(Signed, n), Read(Float, CAPACITY - 3 * n - 1),
            Discard, Write(n), Close(0), Read(Released, n),
        ];
        let finish = [Close(0), Read(Released, CAPACITY), Read(Float, CAPACITY)];
        replay(prefix.into_iter().chain(crossing).chain(suffix).chain(finish));
    }
}
