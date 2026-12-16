use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use f3rt_frontend::audio_pacer::{AudioPacer, AudioPacerConfig};
use f3rt_frontend::frame_slots::{FrameSlots, SLOT_COUNT};
use f3rt_frontend::input::{LOCAL_INPUT_MASK, LocalInputWord, apply_local_inputs};
use f3rt_frontend::input_script::InputScript;
use f3rt_frontend::settings::{
    FrontendSettings, InputBinding, InputEvent, InputMapper, InputProfile, load_frontend_settings,
    save_frontend_settings, sdl::scancode,
};
use f3rt_frontend::state::{HEADER_SIZE, load_slot, save_slot};
use f3rt_machine::{InputConfig, Machine, MachineConfig};
use f3rt_video::{VideoConfig, game::SceneSnapshot};
use proptest::prelude::*;

struct TestDir(PathBuf);

impl TestDir {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir();
        loop {
            let path = root.join(format!(
                "f3rt-proptest-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("cannot create test directory: {error}"),
            }
        }
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn write_settings(path: &Path, value: &FrontendSettings) -> Result<(), TestCaseError> {
    let mut error = String::new();
    prop_assert!(
        save_frontend_settings(path.to_str().unwrap(), value, &mut error),
        "{error}"
    );
    Ok(())
}

fn settings() -> impl Strategy<Value = FrontendSettings> {
    let key = prop_oneof![0..58, 59..68, 70..512];
    let binding = (key, -1..26, -1..6, any::<bool>()).prop_map(|(key, button, axis, negative)| {
        InputBinding {
            key,
            button,
            axis,
            direction: if negative { -1 } else { 1 },
        }
    });
    let profile =
        (0..16, prop::collection::vec(binding, 14)).prop_map(|(device_slot, controls)| {
            InputProfile {
                device_slot,
                controls: controls.try_into().expect("14 generated bindings"),
            }
        });
    (
        (
            0usize..6,
            0u32..=160,
            any::<bool>(),
            0usize..3,
            0usize..4,
            0usize..3,
        ),
        (
            "[ a-zA-Z0-9_/=é.]{0,55}",
            prop_oneof![
                Just(0.0f32),
                Just(1.0f32),
                (1u32..1.0f32.to_bits()).prop_map(f32::from_bits)
            ],
            any::<(bool, bool, bool)>(),
        ),
        prop::collection::vec(profile, 4),
        ("[a-z0-9.:=]{1,32}", "[ a-zA-Z0-9=é]{1,12}", 1u8..=8),
    )
        .prop_map(
            |(
                (scale, border, linear, interpolation, fields, postprocess),
                (user_shader, volume, (fast_boot, boot_cache, motion_interp)),
                profiles,
                (netplay_server, netplay_name, netplay_delay),
            )| FrontendSettings {
                video_scale: ["1", "2", "3", "4", "auto", "auto-integer"][scale].to_owned(),
                border,
                filter: if linear { "linear" } else { "nearest" }.to_owned(),
                interpolation: ["off", "linear", "fit"][interpolation].to_owned(),
                interpolation_fields: ["none", "geometry", "palette", "geometry,palette"][fields]
                    .to_owned(),
                postprocess: ["off", "crt", "user"][postprocess].to_owned(),
                user_shader,
                volume,
                fast_boot,
                boot_cache,
                motion_interp,
                profiles: profiles.try_into().expect("4 generated profiles"),
                netplay_server,
                netplay_name,
                netplay_delay,
            },
        )
}

#[derive(Clone, Copy, Debug)]
enum InputOp {
    Key(i32, bool, bool),
    Button(u32, bool),
    Axis(u32, i16),
    Connect(u32),
    Disconnect(u32),
    Menu(bool),
    FocusLost,
    Release,
    Capture(usize, usize, bool),
}

fn input_ops() -> impl Strategy<Value = Vec<InputOp>> {
    let id = 1u32..=3;
    prop::collection::vec(
        prop_oneof![
            8 => (prop_oneof![4i32..=7, Just(scancode::ESCAPE), Just(scancode::F1)], any::<bool>(), any::<bool>()).prop_map(|(key, down, repeat)| InputOp::Key(key, down, repeat)),
            4 => (id.clone(), any::<bool>()).prop_map(|(id, down)| InputOp::Button(id, down)),
            5 => (id.clone(), prop::sample::select(vec![i16::MIN, -20001, -16000, -8000, 0, 7999, 8000, 16000, 16001, 20000, 20001, i16::MAX])).prop_map(|(id, value)| InputOp::Axis(id, value)),
            2 => id.clone().prop_map(InputOp::Connect),
            2 => id.prop_map(InputOp::Disconnect),
            2 => any::<bool>().prop_map(InputOp::Menu),
            1 => Just(InputOp::FocusLost),
            1 => Just(InputOp::Release),
            3 => (0usize..4, 0usize..14, any::<bool>()).prop_map(|(player, control, pad)| InputOp::Capture(player, control, pad)),
        ],
        1..130,
    )
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Press {
    #[default]
    Up,
    Active,
    Blocked,
}

impl Press {
    fn update(&mut self, down: bool, suppress: bool) {
        *self = match (down, suppress, *self) {
            (false, _, _) => Self::Up,
            (true, true, _) | (true, _, Self::Blocked) => Self::Blocked,
            (true, false, _) => Self::Active,
        };
    }

    fn block(&mut self) {
        if *self == Self::Active {
            *self = Self::Blocked;
        }
    }
}

#[derive(Default)]
struct PadModel {
    id: u32,
    button: Press,
    axis: i16,
    blocked: bool,
}

#[derive(Default)]
struct MapperModel {
    keys: [Press; 4],
    pads: Vec<PadModel>,
    menu: bool,
    capture: Option<(usize, usize, bool)>,
}

impl MapperModel {
    fn release(&mut self) {
        self.capture = None;
        for key in &mut self.keys {
            key.block();
        }
        for pad in &mut self.pads {
            pad.button.block();
            pad.blocked |= pad.axis.unsigned_abs() > 8000;
        }
    }

    fn step(
        &mut self,
        step: InputOp,
        settings: &FrontendSettings,
    ) -> Option<(usize, usize, InputBinding)> {
        let capture = self
            .capture
            .map(|(p, c, pad)| (p, c, pad, settings.profiles[p]));
        let (mut key_bound, mut pad_bound) = (None, None);
        match step {
            InputOp::Key(key, down, repeat) => {
                if let Some(press) = self.keys.get_mut(key.wrapping_sub(4) as usize) {
                    press.update(down, self.menu);
                }
                if down && key == scancode::ESCAPE {
                    self.capture = None;
                }
                if down && !repeat && (4..=7).contains(&key) {
                    key_bound = Some(key);
                }
            }
            InputOp::Button(id, down) => {
                if let Some((slot, pad)) = self
                    .pads
                    .iter_mut()
                    .enumerate()
                    .find(|(_, pad)| pad.id == id)
                {
                    pad.button.update(down, self.menu);
                    if down {
                        pad_bound = Some((slot, None));
                    }
                }
            }
            InputOp::Axis(id, value) => {
                if let Some((slot, pad)) = self
                    .pads
                    .iter_mut()
                    .enumerate()
                    .find(|(_, pad)| pad.id == id)
                {
                    pad.axis = value;
                    pad.blocked = value.unsigned_abs() >= 8000 && (self.menu || pad.blocked);
                    if value.unsigned_abs() > 20_000 {
                        pad_bound = Some((slot, Some(value.signum())));
                    }
                }
            }
            InputOp::Connect(id) => {
                if self.pads.iter().all(|pad| pad.id != id) {
                    self.pads.push(PadModel {
                        id,
                        ..PadModel::default()
                    });
                }
            }
            InputOp::Disconnect(id) => {
                if let Some(index) = self.pads.iter().position(|pad| pad.id == id) {
                    self.release();
                    self.pads.remove(index);
                }
            }
            InputOp::Menu(open) => {
                if open != self.menu {
                    self.release();
                }
                self.menu = open;
            }
            InputOp::FocusLost | InputOp::Release => self.release(),
            InputOp::Capture(player, control, pad) => {
                self.release();
                self.capture = Some((player, control, pad));
            }
        }
        let (player, control, pad, profile) = capture?;
        let mut binding = profile.controls[control];
        match (pad, key_bound, pad_bound) {
            (false, Some(key), _) => binding.key = key,
            (true, _, Some((slot, direction))) if slot as i32 == profile.device_slot => {
                if let Some(direction) = direction {
                    binding.axis = 0;
                    binding.button = -1;
                    binding.direction = i32::from(direction);
                } else {
                    binding.button = 0;
                    binding.axis = -1;
                }
            }
            _ => return None,
        }
        self.release();
        Some((player, control, binding))
    }

    fn word(&self, profile: &InputProfile) -> LocalInputWord {
        if self.capture.is_some() {
            return 0;
        }
        let pad = self.pads.get(profile.device_slot as usize);
        profile
            .controls
            .iter()
            .enumerate()
            .fold(0, |word, (control, binding)| {
                let key =
                    self.keys.get(binding.key.wrapping_sub(4) as usize) == Some(&Press::Active);
                let gamepad = pad.is_some_and(|pad| {
                    binding.button == 0 && pad.button == Press::Active
                        || binding.axis == 0
                            && !pad.blocked
                            && i32::from(pad.axis) * binding.direction > 16000
                });
                word | (u16::from(key || gamepad) << control)
            })
    }
}

#[derive(Clone, Copy, Debug)]
enum SlotOp {
    Begin,
    Write(u16, u16, u8),
    Publish,
    DropWriter,
    Restate(u32),
    Take,
    DropReader,
}

fn slot_ops() -> impl Strategy<Value = Vec<SlotOp>> {
    prop::collection::vec(
        prop_oneof![
            3 => Just(SlotOp::Begin), 5 => any::<(u16, u16, u8)>().prop_map(|(f, e, s)| SlotOp::Write(f, e, s)),
            4 => Just(SlotOp::Publish), 1 => Just(SlotOp::DropWriter), 2 => (1u32..9).prop_map(SlotOp::Restate),
            5 => Just(SlotOp::Take), 1 => Just(SlotOp::DropReader),
        ],
        12..150,
    )
}

#[derive(Clone, Copy, Debug)]
struct FrameModel {
    slot: usize,
    scene: Option<usize>,
    frame: u64,
    epoch: u64,
    scale: u32,
    start: Instant,
    pixel: u32,
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    fn settings_round_trip(value in settings()) {
        let dir = TestDir::new();
        let path = dir.0.join("settings.cfg");
        write_settings(&path, &value)?;
        let mut decoded = FrontendSettings::default();
        let mut error = String::new();
        prop_assert!(load_frontend_settings(path.to_str().unwrap(), &mut decoded, &mut error), "{error}");
        prop_assert_eq!(decoded, value);
    }

    #[test]
    fn config_fuzz_preserves_previous_settings_on_rejection(
        previous in settings(), text in any::<String>(), truncation in any::<usize>(),
        bad in prop::sample::select(vec!["border=-1", "scale=", "volume=NaN", "device4=2", "binding3.13=4 -1", "binding3.13=512 0 0 1"]),
    ) {
        let dir = TestDir::new();
        let path = dir.0.join("settings.cfg");
        write_settings(&path, &previous)?;
        let serialized = fs::read(&path).unwrap();
        let end = truncation % serialized.len();
        let malformed = format!("border={}\n{bad}\n", (previous.border + 1) % 161);
        for (bytes, must_reject) in [
            (text.as_bytes(), false), (&serialized[..end], false), (malformed.as_bytes(), true),
            (b"border=1\nnetplay_name=bad\rname\n".as_slice(), true),
        ] {
            fs::write(&path, bytes).unwrap();
            let mut actual = previous.clone();
            let mut error = String::new();
            let loaded = load_frontend_settings(path.to_str().unwrap(), &mut actual, &mut error);
            if must_reject { prop_assert!(!loaded, "accepted invalid input: {bytes:?}"); }
            if !loaded {
                prop_assert!(!error.is_empty());
                prop_assert_eq!(&actual, &previous);
            } else {
                write_settings(&path, &actual)?;
                let mut round_trip = FrontendSettings::default();
                prop_assert!(load_frontend_settings(path.to_str().unwrap(), &mut round_trip, &mut error));
                prop_assert_eq!(round_trip, actual);
            }
        }
    }

    #[test]
    fn input_mapper_agrees_with_pressed_controls_and_capture_model(
        ops in input_ops(), assignments in prop::array::uniform4(any::<u8>()),
    ) {
        let profiles = std::array::from_fn(|player| InputProfile {
            device_slot: (player % 3) as i32,
            controls: std::array::from_fn(|control| InputBinding {
                key: if control < 8 { 4 + i32::from(((assignments[player] & 3) + (control as u8 & 3)) & 3) } else { 0 },
                button: if control == 8 { 0 } else { -1 },
                axis: if matches!(control, 9 | 10) { 0 } else { -1 },
                direction: if control == 9 { -1 } else { 1 },
            }),
        });
        let mut settings = FrontendSettings { profiles, ..FrontendSettings::default() };
        let mut mapper = InputMapper::new(&settings);
        let mut model = MapperModel::default();
        for op in ops {
            let was_open = model.menu;
            let expected = model.step(op, &settings);
            let event = match op {
                InputOp::Key(scancode, down, repeat) => Some(InputEvent::Key { scancode, down, repeat, alt: false }),
                InputOp::Button(which, down) => Some(InputEvent::GamepadButton { which, button: 0, down }),
                InputOp::Axis(which, value) => Some(InputEvent::GamepadAxis { which, axis: 0, value }),
                InputOp::Connect(which) => Some(InputEvent::GamepadAdded { which }),
                InputOp::Disconnect(which) => Some(InputEvent::GamepadRemoved { which }),
                InputOp::FocusLost => Some(InputEvent::WindowFocusLost),
                InputOp::Release => { mapper.release(); None }
                InputOp::Menu(open) => { if open != was_open { mapper.release(); } None }
                InputOp::Capture(player, control, pad) => { mapper.start_capture(player, control, pad); None }
            };
            if let Some(event) = event { mapper.process_event(&event, model.menu); }
            prop_assert_eq!(mapper.capturing(), model.capture.is_some(), "after {:?}", op);
            let binding = mapper.take_binding();
            prop_assert_eq!(binding, expected, "after {:?}", op);
            if let Some((player, control, binding)) = binding {
                settings.profiles[player].controls[control] = binding;
                mapper.configure(&settings);
            }
            for (player, profile) in settings.profiles.iter().enumerate() {
                prop_assert_eq!(mapper.word(player), model.word(profile), "player {} after {:?}", player, op);
                if matches!(op, InputOp::FocusLost | InputOp::Release) { prop_assert_eq!(mapper.word(player), 0); }
            }
        }
    }

    #[test]
    fn pacer_bounds_lead_ratio_and_queue_statistics(
        rate in 1u32..=96_000, target in 0usize..4096, max_queue_ms in 0u32..100, throttle in any::<bool>(),
        pushes in prop::collection::vec((0u8..6, 0usize..8192, 0usize..8192, any::<bool>()), 1..150),
    ) {
        let cap = target + (rate as usize * max_queue_ms as usize / 1000);
        let mut pacer = AudioPacer::new(AudioPacerConfig { rate, target_frames: target, max_queue_ms, throttle });
        let (mut max, mut sum, mut drops) = (0u64, 0u64, 0u64);
        for (index, (sample, chunk, queued_after, reset)) in pushes.into_iter().enumerate() {
            if reset { pacer.reset(); }
            let backlog = [0, 1, cap.saturating_sub(1), cap, cap + 1, cap + chunk][sample as usize];
            let action = pacer.before_push(backlog, chunk);
            let drop = throttle && backlog > cap;
            prop_assert_eq!(action.drop_backlog, drop);
            prop_assert_eq!(action.lead_silence_frames, if throttle && (backlog == 0 || drop) { target.saturating_sub(chunk) } else { 0 });
            let ratio = pacer.after_push(queued_after);
            prop_assert!((0.995..=1.005).contains(&ratio), "ratio {}", ratio);
            if !throttle || target == 0 { prop_assert_eq!(ratio, 1.0); }
            drops += u64::from(drop);
            sum += queued_after as u64;
            max = max.max(queued_after as u64);
            let stats = pacer.stats();
            prop_assert_eq!((stats.drops, stats.queue_sum, stats.queue_max), (drops, sum, max));
            prop_assert_eq!(stats.queue_samples, index as u64 + 1);
            prop_assert!(stats.drops <= stats.queue_samples && stats.queue_max * stats.queue_samples >= stats.queue_sum);
        }
    }

    #[test]
    fn triple_buffer_matches_publication_model(ops in slot_ops(), attach_scenes in any::<bool>()) {
        let slots = FrameSlots::new();
        if attach_scenes {
            slots.attach_snapshots(std::array::from_fn(|i| {
                let mut scene = test_scene();
                scene.rows_version = i as u64;
                scene
            }));
        }
        let (mut latest, mut held): (Option<FrameModel>, Option<FrameModel>) = (None, None);
        let (mut writer, mut reader) = (None, None);
        let mut staged = None;
        let mut unseen = false;
        let clock = Instant::now();
        for (i, op) in ops.into_iter().enumerate() {
            match op {
                SlotOp::Begin if writer.is_none() => {
                    let next = slots.begin();
                    for active in [latest, held].into_iter().flatten() {
                        prop_assert_ne!(next.index(), active.slot);
                        if let Some(scene) = next.scene() { prop_assert_ne!(Some(scene.rows_version as usize), active.scene); }
                    }
                    writer = Some(next);
                }
                SlotOp::Write(frame, epoch, scale) if writer.is_some() => {
                    let next = writer.as_mut().unwrap();
                    let data = FrameModel {
                        slot: next.index(), scene: next.scene().map(|scene| scene.rows_version as usize),
                        frame: u64::from(frame), epoch: u64::from(epoch), scale: u32::from(scale % 8) + 1,
                        start: clock + Duration::from_nanos(i as u64), pixel: i as u32 + 1,
                    };
                    let slot = next.slot();
                    slot.frame = data.frame;
                    slot.epoch = data.epoch;
                    slot.scale = data.scale;
                    slot.start = Some(data.start);
                    if attach_scenes { next.scene_mut().unwrap().native_pixels[0] = data.pixel; }
                    else { slot.pixels.clear(); slot.pixels.push(data.pixel); }
                    staged = Some(data);
                }
                SlotOp::Publish if staged.is_some() => {
                    writer.take().unwrap().publish();
                    latest = staged.take();
                    unseen = true;
                }
                SlotOp::DropWriter => { writer = None; staged = None; }
                SlotOp::Restate(scale) if writer.is_none() => {
                    drop(reader.take());
                    slots.restate(scale);
                    if let Some(frame) = latest.as_mut() {
                        frame.slot = (0..SLOT_COUNT).find(|slot| *slot != frame.slot && held.is_none_or(|held| *slot != held.slot)).unwrap();
                        frame.scale = scale;
                        unseen = true;
                    }
                }
                SlotOp::Take => {
                    drop(reader.take());
                    let mut fresh = !unseen;
                    reader = slots.take(&mut fresh);
                    prop_assert_eq!(fresh, unseen);
                    if unseen { held = latest; }
                    unseen = false;
                }
                SlotOp::DropReader => { drop(reader.take()); }
                _ => {}
            }
            prop_assert_eq!(slots.unseen(), unseen, "after {:?}", op);
            if let Some(actual) = reader.as_ref() {
                let expected = held.unwrap();
                prop_assert_eq!((actual.index(), actual.frame(), actual.epoch(), actual.scale(), actual.start()), (expected.slot, expected.frame, expected.epoch, expected.scale, Some(expected.start)));
                if let Some(guard) = actual.scene() {
                    let scene = guard.get().unwrap();
                    prop_assert_eq!(Some(scene.rows_version as usize), expected.scene);
                    prop_assert_eq!(scene.native_pixels[0], expected.pixel);
                } else {
                    prop_assert!(expected.scene.is_none());
                    prop_assert_eq!(actual.pixels(), &[expected.pixel]);
                }
            } else if matches!(op, SlotOp::Take) {
                prop_assert!(held.is_none());
            }
        }
    }

    #[test]
    fn input_script_accepts_only_valid_poke_ranges_and_parses_arbitrary_text(
        text in any::<String>(), raw in any::<u64>(), near_end in 0u64..=8, size in 0usize..3,
        period in prop_oneof![1u64..100, Just(u64::MAX)],
    ) {
        if let Ok(mut script) = InputScript::parse(&text, "generated") {
            for frame in [0, 1, 2, 3, 8] {
                for word in script.words(frame) { prop_assert_eq!(word & !LOCAL_INPUT_MASK, 0); }
            }
        }
        let (width, suffix) = [(1, "b"), (2, "w"), (4, "l")][size];
        for addr in [raw, u64::MAX, 0x420000 - near_end] {
            let line = format!("1 poke 0x{addr:x}.{suffix}=1");
            let expected = addr >= 0x400000 && addr.checked_add(width).is_some_and(|end| end <= 0x420000);
            prop_assert_eq!(InputScript::parse(&line, "poke").is_ok(), expected, "{}", line);
        }
        let max_frame = u64::MAX;
        let line = format!("{max_frame}-end p4 mash keys=b6 period={period}");
        let mut script = InputScript::parse(&line, "last frame").unwrap();
        let result = script.words(max_frame);
        prop_assert_eq!(script.words(max_frame), result);
        prop_assert_eq!(&result[..3], &[0, 0, 0]);
        prop_assert_eq!(result[3] & !(1 << 13), 0);
    }
}

fn machine() -> Machine {
    let mut config = MachineConfig {
        name: "frontend-proptest".to_owned(),
        main: vec![0; 0x400],
        sprites: vec![0; 128],
        tiles: vec![0; 128],
        sound: vec![0; 0x80000],
        samples: vec![0; 0x100000],
        ..MachineConfig::default()
    };
    config.main[..8].copy_from_slice(&[0, 0x41, 0xff, 0xf0, 0, 0, 1, 0]);
    config.sound[4..8].copy_from_slice(&[0, 0xc1, 0x08, 0x9e]);
    config.sound[0x1c3a2..0x1c3ae].copy_from_slice(&[
        0, 0xc1, 0xc8, 0x36, 0, 0xc1, 0xc4, 0xe2, 0, 0xc1, 0xc4, 0xe2,
    ]);
    config.sound[0x20002] = 0x10;
    config.sound[0x21002] = 0x04;
    config.samples[0x2468a..0x2468c].copy_from_slice(&[0x45, 0x67]);
    Machine::new(config).expect("synthetic F3 machine")
}

fn test_scene() -> Box<SceneSnapshot> {
    Box::new(SceneSnapshot::new(&VideoConfig::default()))
}

#[test]
fn snapshot_target_is_cleared_after_failed_load_and_halt() {
    let mut machine = machine();
    let mut target = test_scene();
    assert!(machine.load_state_into(&[], Some(&mut target)).is_err());
    assert!(machine.snapshot_target.is_none());

    machine.cpu.halted = 1;
    assert!(!matches!(
        machine.run_frame_into(Some(&mut target)),
        Ok(true)
    ));
    assert!(machine.snapshot_target.is_none());
}

fn dial_word(count: i32) -> u32 {
    let count = count.rem_euclid(4096) as u32;
    0xffff_0000 | (count / 16) | ((count % 16) << 12)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    #[test]
    fn checksummed_rejections_preserve_buffered_audio(
        events in 1usize..12,
        drain in 0usize..512,
        attempts in 1usize..4,
        invalid in 128u8..=255,
    ) {
        let dir = TestDir::new();
        let path = dir.0.join("slot");
        let mut m = machine();
        save_slot(&mut m, &path, 1, 0).unwrap();
        let mut file = fs::read(&path).unwrap();
        file[HEADER_SIZE + f3rt_machine::state_io::CANONICAL_F3CPU_CC_OP] = invalid;
        let checksum = f3rt_machine::crc32::crc32(&file[HEADER_SIZE..]);
        file[40..44].copy_from_slice(&checksum.to_be_bytes());
        fs::write(&path, file).unwrap();

        for _ in 0..events {
            m.next_event();
        }
        let available = m.audio.available_frames();
        prop_assert!(available > 0);
        let drain = drain % available;
        let mut pcm = vec![0; 2 * available];
        prop_assert_eq!(m.audio_render(&mut pcm, drain), drain);
        let frame = m.frame;
        for _ in 0..attempts {
            prop_assert!(load_slot(&mut m, &path, 1, 0).is_err());
            prop_assert_eq!(m.frame, frame);
            prop_assert_eq!(m.audio.available_frames(), available - drain);
        }
        prop_assert_eq!(m.audio_render(&mut pcm, available), available - drain);
    }

    #[test]
    fn save_header_and_payload_corruption_is_atomic(
        scale in 1u32..5, border in 0u32..161, offset in any::<usize>(), xor in 1u8..=255, left in any::<u8>(), right in any::<u8>(),
    ) {
        let dir = TestDir::new();
        let path = dir.0.join("slot");
        let mut m = machine();
        m.ram[0x100] = left;
        save_slot(&mut m, &path, scale, border).unwrap();
        let good = fs::read(&path).unwrap();
        m.ram[0x100] = right;
        m.frame = 912;
        let mut before = vec![0; m.state_size()];
        let mut after = vec![0; m.state_size()];
        m.save_state(&mut before).unwrap();
        let mut bad = good.clone();
        for cut in [0, offset % HEADER_SIZE, HEADER_SIZE, HEADER_SIZE + offset % (good.len() - HEADER_SIZE), good.len() - 1] {
            fs::write(&path, &good[..cut]).unwrap();
            prop_assert!(load_slot(&mut m, &path, scale, border).is_err());
            m.save_state(&mut after).unwrap();
            prop_assert!(before == after, "state changed after truncation at {}", cut);
        }
        for index in [offset % 7, 7, 8 + offset % 28, 36 + offset % 4, 40 + offset % 4, 44 + offset % 8, HEADER_SIZE + offset % (good.len() - HEADER_SIZE)] {
            bad[index] ^= xor;
            fs::write(&path, &bad).unwrap();
            prop_assert!(load_slot(&mut m, &path, scale, border).is_err());
            m.save_state(&mut after).unwrap();
            prop_assert!(before == after, "state changed after corrupt byte {}", index);
            bad[index] ^= xor;
        }
        fs::write(&path, &good).unwrap();
        load_slot(&mut m, &path, scale, border).unwrap();
        prop_assert_eq!(m.ram[0x100], left);
        prop_assert_eq!(m.frame, 0);
    }

    #[test]
    fn local_words_drive_active_low_ports_and_wrap_dials(
        words in prop::collection::vec(any::<[LocalInputWord; 4]>(), 1..42),
        start in prop::array::uniform2(prop_oneof![0i32..4, 4092i32..4096, 0i32..4096]),
    ) {
        let mut m = machine();
        for (dial, six_button) in [(false, false), (true, false), (false, true), (true, true)] {
            m.roms.input = InputConfig { dial, six_button };
            let mut counters = start;
            m.inputs[2] = dial_word(start[0]);
            m.inputs[3] = dial_word(start[1]);
            for words in &words {
                let mut inverted = [0u32; 6];
                let mut system = 0u8;
                let players = if six_button { 2 } else { 4 };
                for (player, &word) in words.iter().take(players).enumerate() {
                    let bit = |n: u8| word & (1u16 << n) != 0;
                    let button_port = [0, 0, 4, 4][player];
                    let direction_port = [1, 1, 5, 5][player];
                    for direction in 0..4 {
                        if bit(direction) { inverted[direction_port] |= 1 << (4 * (player % 2) + direction as usize); }
                    }
                    for button in 0..3 {
                        if bit(4 + button) { inverted[button_port] |= 1 << (4 * player + button as usize); }
                        if six_button && bit(11 + button) {
                            let (port, shift) = [(5, 0), (4, 8)][player];
                            inverted[port] |= 1 << (shift + button);
                        }
                    }
                    if !six_button && bit(11) { inverted[button_port] |= 1 << (4 * player + 3); }
                    if bit(7) { inverted[0] |= 1 << (12 + player); }
                    if player < 3 && bit(9) { inverted[0] |= 1 << (9 + player); }
                    if bit(8) { system |= 1 << (4 + player); }
                    if bit(10) { system |= 1 << 1; }
                    if dial && player < 2 { counters[player] += 2 * (i32::from(bit(3)) - i32::from(bit(2))); }
                }
                let mut expected = inverted.map(|pressed| !pressed);
                if dial {
                    expected[2] = dial_word(counters[0]);
                    expected[3] = dial_word(counters[1]);
                }
                apply_local_inputs(&mut m, words);
                prop_assert_eq!(m.inputs, expected, "words {:?}, dial {}, six_button {}", words, dial, six_button);
                prop_assert_eq!(m.system_inputs, !system);
            }
        }
    }
}
