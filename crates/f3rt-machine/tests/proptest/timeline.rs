use f3rt_machine::machine::{FRAME_PIXELS, IRQ3_DELAY, MAIN_CLOCK, PIXEL_CLOCK};
use f3rt_machine::memory_map::{SOUND_RESET_RELEASE, WATCHDOG};
use f3rt_machine::{CANONICAL_F3CPU_BYTES, CanonicalMachineClocks, Machine};
use proptest::prelude::*;

use super::with_machine;

const WATCHDOG_PERIOD: u64 = 3 * MAIN_CLOCK as u64;
const LAST_SHORT_PRODUCT: u64 =
    (u64::MAX - (PIXEL_CLOCK as u64 - 1)) / MAIN_CLOCK as u64 / FRAME_PIXELS as u64;
const LAST_PIXEL: u64 = (u64::MAX as u128 * PIXEL_CLOCK as u128 / MAIN_CLOCK as u128) as u64;

// Convert whole seconds and the fractional tail independently. Only the tail needs rounding.
fn vblank(frame: u64) -> u64 {
    let pixels = frame * u64::from(FRAME_PIXELS);
    let hz = u64::from(PIXEL_CLOCK);
    let ticks = u64::from(MAIN_CLOCK);
    (pixels / hz) * ticks + ((pixels % hz) * ticks).div_ceil(hz)
}

fn clocks(snapshot: &mut [u8]) -> &mut [u8; CanonicalMachineClocks::BYTES] {
    (&mut snapshot[CANONICAL_F3CPU_BYTES..][..CanonicalMachineClocks::BYTES])
        .try_into()
        .unwrap()
}

#[derive(Clone, Copy, Debug)]
struct Timeline {
    frame: u64,
    now: u64,
    irq3_due: bool,
    watchdog: u64,
    pending: u8,
    held: bool,
}

impl Timeline {
    // Jump to the end of a frame without synthesizing days of audio. Model a watchdog kick
    // at an earlier vblank and a CPU that has already acknowledged both frame interrupts.
    fn seed(m: &mut Machine, snapshot: &mut [u8], frame: u64, age: u64) -> Self {
        m.save_state(snapshot).unwrap();
        let now = vblank(frame) + IRQ3_DELAY;
        let watchdog = vblank(frame - age) + WATCHDOG_PERIOD;
        assert!(now < watchdog);
        let record = clocks(snapshot);
        CanonicalMachineClocks {
            time: now,
            frame,
            next_vblank: vblank(frame + 1),
            watchdog_at: watchdog,
            ..CanonicalMachineClocks::decode(record)
        }
        .encode(record);
        // Without GameVideo, the audio record closes the snapshot.
        let audio = snapshot
            .last_chunk_mut::<{ f3rt_audio::snapshot::BYTES }>()
            .unwrap();
        let mut state = f3rt_audio::snapshot::AudioSnapshot::parse(audio).unwrap();
        state.clock = now;
        state.write(audio);
        m.load_state(snapshot).unwrap();
        Self {
            frame,
            now,
            irq3_due: false,
            watchdog,
            pending: 0,
            held: true,
        }
    }

    fn reset_devices(&mut self) {
        self.irq3_due = false;
        self.watchdog = self.now + WATCHDOG_PERIOD;
        self.pending = 0;
        self.held = true;
    }

    fn advance(&mut self) {
        if self.irq3_due {
            self.now += IRQ3_DELAY;
            self.pending |= 1 << 3;
        } else {
            self.frame += 1;
            self.now = vblank(self.frame);
            self.pending |= 1 << 2;
        }
        self.irq3_due = !self.irq3_due;
        if self.now >= self.watchdog {
            self.reset_devices();
        }
    }

    fn check(&self, m: &Machine) {
        assert_eq!(m.frame, self.frame);
        assert_eq!(m.audio_clock_ticks(), self.now);
        assert_eq!(m.pending_irqs, self.pending);
        assert_eq!(m.audio.is_reset(), self.held);
    }

    fn check_deadlines(&self, snapshot: &mut [u8]) {
        let record = CanonicalMachineClocks::decode(clocks(snapshot));
        let irq3 = if self.irq3_due {
            self.now + IRQ3_DELAY
        } else {
            u64::MAX
        };
        assert_eq!(
            (
                record.time,
                record.next_vblank,
                record.irq3_at,
                record.watchdog_at
            ),
            (self.now, vblank(self.frame + 1), irq3, self.watchdog),
            "after {self:?}"
        );
    }
}

#[derive(Clone, Copy, Debug)]
enum Op {
    Event,
    Idle,
    Kick,
    ResetDevices,
    ReleaseSound,
    Acknowledge,
    Checkpoint,
    Rewind,
}

fn operation() -> impl Strategy<Value = Op> {
    prop_oneof![
        4 => Just(Op::Event),
        4 => Just(Op::Idle),
        1 => Just(Op::Kick),
        1 => Just(Op::ResetDevices),
        1 => Just(Op::ReleaseSound),
        1 => Just(Op::Acknowledge),
        2 => Just(Op::Checkpoint),
        2 => Just(Op::Rewind),
    ]
}

proptest! {
    #[test]
    fn raster_time_is_the_first_tick_that_reaches_the_pixel(
        pixels in prop_oneof![
            0..=LAST_PIXEL,
            LAST_PIXEL - 16..=LAST_PIXEL,
            (u64::MAX / MAIN_CLOCK as u64 - 16)..=(u64::MAX / MAIN_CLOCK as u64 + 16),
            (0..=LAST_PIXEL / PIXEL_CLOCK as u64).prop_map(|s| s * PIXEL_CLOCK as u64),
        ],
    ) {
        with_machine(|m| {
            let tick = u128::from(m.raster_time(pixels));
            let target = u128::from(pixels) * u128::from(MAIN_CLOCK);
            let hz = u128::from(PIXEL_CLOCK);
            assert!(tick * hz >= target);
            assert!(tick == 0 || (tick - 1) * hz < target);
        });
    }

    #[test]
    fn restored_events_follow_absolute_raster_time(
        frame in prop_oneof![
            3 => LAST_SHORT_PRODUCT - 1..=LAST_SHORT_PRODUCT + 2,
            2 => LAST_SHORT_PRODUCT - 8..LAST_SHORT_PRODUCT,
            1 => 176..LAST_SHORT_PRODUCT,
            // Leave four seconds for the history and any rearmed three-second watchdog.
            1 => LAST_SHORT_PRODUCT..(LAST_PIXEL - 4 * PIXEL_CLOCK as u64) / FRAME_PIXELS as u64,
        ],
        age in prop_oneof![0u64..=176, 173u64..=176],
        ops in prop::collection::vec(operation(), 0..16),
    ) {
        with_machine(|m| {
            let mut checkpoint = vec![0; m.state_size()];
            let mut scratch = vec![0; m.state_size()];
            let mut model = Timeline::seed(m, &mut checkpoint, frame, age);
            let mut saved = model;
            for op in [Op::Event].into_iter().chain(ops).chain([Op::Rewind, Op::Idle, Op::Event]) {
                match op {
                    Op::Event => {
                        m.next_event();
                        model.advance();
                    }
                    Op::Idle => {
                        m.idle();
                        assert_eq!(m.boundary(), 1);
                        model.advance();
                    }
                    Op::Kick => {
                        m.write8(WATCHDOG, 0);
                        model.watchdog = model.now + WATCHDOG_PERIOD;
                    }
                    Op::ResetDevices => {
                        m.reset_devices();
                        model.reset_devices();
                    }
                    Op::ReleaseSound => {
                        m.write8(SOUND_RESET_RELEASE, 0);
                        model.held = false;
                    }
                    Op::Acknowledge => {
                        m.pending_irqs = 0;
                        model.pending = 0;
                    }
                    Op::Checkpoint => {
                        m.save_state(&mut checkpoint).unwrap();
                        model.check_deadlines(&mut checkpoint);
                        saved = model;
                    }
                    Op::Rewind => {
                        m.load_state(&checkpoint).unwrap();
                        model = saved;
                    }
                }
                model.check(m);
                if matches!(op, Op::Event | Op::Idle) {
                    m.save_state(&mut scratch).unwrap();
                    model.check_deadlines(&mut scratch);
                }
            }
        });
    }
}
