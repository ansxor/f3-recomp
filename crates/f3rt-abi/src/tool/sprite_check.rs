use std::collections::HashSet;
use std::fmt::Write as _;
use std::path::Path;

use f3rt_frontend::app::FrontendHost as _;
use f3rt_machine::Machine;
use f3rt_machine::memory_map::SPRITE_RAM_SIZE;
use f3rt_sprites::config as sprites;
use f3rt_video::game::sprites::scene_sprite;
use f3rt_video::game::{MAX_HARDWARE_SPRITES, SpriteGroupsView};
use f3rt_video::{DecodedSpriteEntry, SpritePresentation, SpriteRamState, decode_sprite_list};

use crate::frontend::{FrontendHost, render_enhancements};
use crate::replay::format_default_float;

const HELP: &str = concat!(
    "Usage: f3rt-tool sprite-check [--rom-dir DIR] [--set SET] [--frames N] [--compare-every N]\n",
    "       [--seed N] [--no-inputs] [--enhance NAME=on|off]... [--json]\n",
    "Reports sprite-group coverage (groups per frame, grouped and unresolved entries)\n",
    "and exits nonzero unless emulated state is identical with sprite groups on\n",
    "and off and at least one group resolved.\n",
    "--json prints a single JSON result object instead of the text report.\n",
);

struct Options<'a> {
    rom_dir: &'a Path,
    set: &'a str,
    frames: u64,
    compare_every: u64,
    seed: u64,
    inputs: bool,
    enhancements: Vec<&'a str>,
    json: bool,
}

impl<'a> Options<'a> {
    fn new(host: &'a FrontendHost) -> Self {
        Self {
            rom_dir: Path::new(host.default_rom_dir()),
            set: host.default_set(),
            frames: 6000,
            compare_every: 60,
            seed: 12345,
            inputs: true,
            enhancements: Vec::new(),
            json: false,
        }
    }

    fn checkpoint_at(&self, frame: u64) -> bool {
        (frame + 1).is_multiple_of(self.compare_every) || frame + 1 == self.frames
    }
}

fn count(text: &str) -> Result<u64, String> {
    super::unsigned_prefix(text, 10, "stoull")
}

pub(super) fn run(args: &[String], host: &FrontendHost) -> Result<i32, String> {
    let mut options = Options::new(host);
    let mut args = args.iter().map(String::as_str);
    while let Some(arg) = args.next() {
        let mut value = || {
            args.next()
                .ok_or_else(|| format!("Missing value for argument: {arg}"))
        };
        match arg {
            "--rom-dir" => options.rom_dir = Path::new(value()?),
            "--set" => options.set = value()?,
            "--frames" => options.frames = count(value()?)?,
            "--compare-every" => options.compare_every = count(value()?)?,
            "--seed" => options.seed = count(value()?)?,
            "--no-inputs" => options.inputs = false,
            "--enhance" => options.enhancements.push(value()?),
            "--json" => options.json = true,
            "--help" | "-h" => {
                print!("{HELP}");
                return Ok(0);
            }
            _ => return Err(format!("Unknown argument: {arg}")),
        }
    }
    if options.rom_dir.as_os_str().is_empty() {
        return Err("ROM directory must be specified via --rom-dir".into());
    }
    if options.set.is_empty() {
        return Err("--set is required".into());
    }
    if options.frames == 0 || options.compare_every == 0 {
        return Err("--frames and --compare-every must be positive".into());
    }

    let mut report = String::new();
    let result = run_sprite_check(host, &options, (!options.json).then_some(&mut report))?;
    if options.json {
        result.print_json(&options);
    } else {
        print!("{report}");
    }
    Ok(i32::from(!result.passed))
}

struct Inputs(u64);

impl Inputs {
    fn step(&mut self, frame: u64, machine: &mut Machine) {
        match frame {
            700 => machine.system_inputs &= !0x10,
            720 => machine.system_inputs |= 0x10,
            _ => {}
        }
        if (800..2400).contains(&frame) {
            match frame % 90 {
                0 => {
                    let _ = machine.set_input(0, 0x1000, true);
                }
                5 => {
                    let _ = machine.set_input(0, 0x1000, false);
                }
                _ => {}
            }
        }
        if frame >= 1200 && frame.is_multiple_of(6) {
            const KEYS: [(usize, u32); 7] =
                [(1, 1), (1, 2), (1, 4), (1, 8), (0, 1), (0, 2), (0, 4)];
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let (port, mask) = KEYS[((self.0 >> 33) % 7) as usize];
            let _ = machine.set_input(port, mask, (self.0 >> 20) & 1 != 0);
        }
    }
}

fn drain_audio(machine: &mut Machine, audio: &mut [i16]) {
    let frames = audio.len() / 2;
    while machine.audio_render(audio, frames) != 0 {}
}

fn run_one(
    machine: &mut Machine,
    frame: u64,
    label: &str,
    audio: &mut [i16],
) -> Result<(), String> {
    let ok = machine
        .run_frame()
        .map_err(|error| format!("{label}: exception at frame {frame}: {error}"))?;
    if !ok || machine.cpu.halted != 0 {
        return Err(format!(
            "{label}: CPU halted at frame {frame} pc=0x{:x}",
            machine.cpu.pc
        ));
    }
    drain_audio(machine, audio);
    Ok(())
}

#[derive(Default)]
struct Checkpoint {
    steps: u64,
    native_blocks: u64,
    state_crc: u32,
}

impl Checkpoint {
    fn capture(machine: &mut Machine) -> Self {
        Self {
            steps: machine.cpu.steps,
            native_blocks: machine.native_blocks,
            state_crc: machine.state_crc(),
        }
    }

    fn mismatch(&self, off: &Self) -> Option<&'static str> {
        if self.steps != off.steps {
            Some("steps")
        } else if self.native_blocks != off.native_blocks {
            Some("native_blocks")
        } else if self.state_crc != off.state_crc {
            Some("state_crc")
        } else {
            None
        }
    }
}

impl std::fmt::Display for Checkpoint {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            out,
            "steps={} native_blocks={} state_crc=0x{:x}",
            self.steps, self.native_blocks, self.state_crc
        )
    }
}

#[derive(Default)]
struct Coverage {
    group_frames: u64,
    total_groups: u64,
    max_groups_frame: u64,
    group_entries: u64,
    unresolved_entries: u64,
    presented_entries: u64,
}

impl Coverage {
    fn observe(&mut self, decoded: &[DecodedSpriteEntry], keys: &mut HashSet<u64>) {
        keys.clear();
        for entry in decoded {
            if entry.group == 0 {
                self.unresolved_entries += 1;
            } else {
                self.group_entries += 1;
                keys.insert(entry.group);
            }
        }
        let groups = keys.len() as u64;
        self.group_frames += u64::from(groups != 0);
        self.total_groups += groups;
        self.max_groups_frame = self.max_groups_frame.max(groups);
    }
}

#[derive(Default)]
struct SpriteCheckResult {
    passed: bool,
    frames: u64,
    state: Checkpoint,
    state_compares: u64,
    coverage: Coverage,
    error: String,
}

impl SpriteCheckResult {
    fn status(&self) -> &'static str {
        if self.passed { "PASS" } else { "FAIL" }
    }

    fn print_json(&self, options: &Options<'_>) {
        println!(
            concat!(
                "{{\"status\":\"{}\",\"set\":{},\"seed\":{},\"frames\":{},\"steps\":{},",
                "\"native_blocks\":{},\"state_compares\":{},\"max_groups_frame\":{},\"group_frames\":{},",
                "\"group_entries\":{},\"unresolved_entries\":{},\"presented_entries\":{},\"state_crc\":\"0x{:x}\",\"error\":{}}}"
            ),
            self.status(),
            serde_json::Value::from(options.set),
            options.seed,
            self.frames,
            self.state.steps,
            self.state.native_blocks,
            self.state_compares,
            self.coverage.max_groups_frame,
            self.coverage.group_frames,
            self.coverage.group_entries,
            self.coverage.unresolved_entries,
            self.coverage.presented_entries,
            self.state.state_crc,
            serde_json::Value::from(self.error.as_str()),
        );
    }
}

fn mean_groups(total: u64, frames: u64) -> String {
    format_default_float(total as f64 / frames.max(1) as f64)
}

fn run_sprite_check(
    host: &FrontendHost,
    options: &Options<'_>,
    report: Option<&mut String>,
) -> Result<SpriteCheckResult, String> {
    let mut enhancements = sprites::game_enhancements();
    for setting in &options.enhancements {
        enhancements.override_setting(setting)?;
    }
    let table = sprites::game_sprite_group_table();
    if table.writes.is_empty() {
        let error = "game declares no sprite groups";
        if let Some(out) = report {
            let _ = writeln!(out, "FAIL: {error}");
        }
        return Ok(SpriteCheckResult {
            error: error.into(),
            ..Default::default()
        });
    }

    let mut audio = [0; 8192];
    let mut checkpoints = Vec::new();
    let mut error = None;
    {
        let mut off = host.registered_machine(options.rom_dir, options.set)?;
        let mut inputs = Inputs(options.seed);
        for frame in 0..options.frames {
            if options.inputs {
                inputs.step(frame, &mut off);
            }
            if let Err(failure) = run_one(&mut off, frame, "groups off", &mut audio) {
                error = Some(failure);
                break;
            }
            if options.checkpoint_at(frame) {
                checkpoints.push(Checkpoint::capture(&mut off));
            }
        }
    }

    let mut on = host.registered_machine(options.rom_dir, options.set)?;
    on.install_sprite_tracker(
        table.writes,
        table.resets,
        enhancements.full_detail_enabled(),
    );
    let groups_available = on.sprite_groups_active();
    let video = on.roms.video;
    let visible_y = video.visible_y as i32;
    let visible = visible_y..visible_y + video.visible_height as i32;
    let mut render = render_enhancements(&enhancements, true, &video);
    let has_stages = !render.is_empty();
    let mut inputs = Inputs(options.seed);
    let mut coverage = Coverage::default();
    let mut keys = HashSet::new();
    let mut decoded = vec![DecodedSpriteEntry::default(); MAX_HARDWARE_SPRITES];
    let mut latched = Vec::new();
    let mut presented = Vec::new();
    let mut latch = SpriteRamState::default();
    let mut state_compares = 0;

    for frame in 0..options.frames {
        if error.is_some() {
            break;
        }
        if options.inputs {
            inputs.step(frame, &mut on);
        }
        if let Err(failure) = run_one(&mut on, frame, "groups on", &mut audio) {
            error = Some(failure);
            break;
        }
        let compare = options.checkpoint_at(frame);
        let pre_render_crc = (compare && has_stages).then(|| on.state_crc());
        if groups_available {
            let machine = &mut *on;
            let tracker = machine.sprites.as_mut().expect("installed sprite tracker");
            tracker.count_ambiguity();
            let presentation = SpritePresentation {
                groups: tracker.slots(),
            };
            let count = decode_sprite_list(
                &machine.graphics[..SPRITE_RAM_SIZE],
                visible.clone(),
                &mut decoded,
                &mut latch,
                false,
                Some(&presentation),
            );
            let drawn = &decoded[..count];
            coverage.observe(drawn, &mut keys);
            if has_stages {
                latched.clear();
                latched.extend(drawn.iter().map(scene_sprite));
                let groups = SpriteGroupsView::new(tracker, &machine.ram.0, &machine.roms.main);
                render.present(&latched, Some(groups), latch.flipscreen, &mut presented);
                coverage.presented_entries += presented.len() as u64;
            }
        }
        if compare {
            let current = Checkpoint::capture(&mut on);
            if pre_render_crc.is_some_and(|before| before != current.state_crc) {
                error = Some(format!(
                    "render enhancements changed state_crc at frame {}",
                    frame + 1
                ));
                break;
            }
            let off = &checkpoints[state_compares];
            state_compares += 1;
            if let Some(what) = current.mismatch(off) {
                error = Some(format!(
                    "groups on/off diverged at frame {frame} ({what}): on {current}; off {off}"
                ));
                break;
            }
        }
    }

    let no_groups_resolved = groups_available && coverage.group_entries == 0;
    let result = SpriteCheckResult {
        passed: error.is_none() && !no_groups_resolved,
        frames: on.frame,
        state: Checkpoint::capture(&mut on),
        state_compares: state_compares as u64,
        coverage,
        error: error.unwrap_or_default(),
    };
    if let Some(out) = report {
        out.push_str(&on.sprite_report());
        out.push_str(&render.report());
        if !result.error.is_empty() {
            let _ = writeln!(out, "FAIL: {}", result.error);
        }
        if no_groups_resolved {
            out.push_str("FAIL: no sprite group resolved in any frame\n");
        }
        let coverage = &result.coverage;
        let _ = writeln!(
            out,
            "  group coverage: frames_with_groups={} mean_groups_all_frames={} mean_groups_active_frames={} max_groups_frame={} grouped_entries={} unresolved_entries={} presented_entries={}",
            coverage.group_frames,
            mean_groups(coverage.total_groups, options.frames),
            mean_groups(coverage.total_groups, coverage.group_frames),
            coverage.max_groups_frame,
            coverage.group_entries,
            coverage.unresolved_entries,
            coverage.presented_entries,
        );
        let _ = writeln!(
            out,
            "frames={} steps={} native_blocks={} state_compares={} set={}\n{}",
            result.frames,
            result.state.steps,
            result.state.native_blocks,
            result.state_compares,
            options.set,
            result.status(),
        );
    }
    Ok(result)
}

#[cfg(feature = "rom-tests")]
pub(super) fn rom_motion_group_pairing(host: &FrontendHost) -> Result<(), String> {
    use f3rt_video::GameVideoOptions;
    use f3rt_video::gpu::{GpuMotionHistory, MotionState};
    use std::collections::HashMap;

    let mut m = super::open_machine(
        host,
        Path::new(host.default_rom_dir()),
        host.default_set(),
        true,
    )?;
    if m.game_video.is_none() {
        println!("SKIP: Game has no scene video");
        return Ok(());
    }
    let table = sprites::game_sprite_group_table();
    m.install_sprite_tracker(table.writes, table.resets, false);

    let frames = std::env::var_os("MOTION_GROUP_FRAMES")
        .map(|value| count(&value.to_string_lossy()))
        .transpose()?
        .unwrap_or(1500);
    let mut history = GpuMotionHistory::new(GameVideoOptions::default());
    let mut motion = MotionState::default();
    let mut previous = HashMap::new();
    let mut current = HashMap::new();
    let mut previous_ambiguous = HashSet::new();
    let mut current_ambiguous = HashSet::new();
    let (mut paired_frames, mut paired_group_sprites, mut cross_paired, mut key_change_moved) =
        (0u64, 0u64, 0u64, 0u64);
    let mut audio = [0; 8192];

    for frame in 0..frames {
        if !m.run_frame()? || m.cpu.halted != 0 {
            break;
        }
        drain_audio(&mut m, &mut audio);
        let scene = m
            .game_video
            .as_ref()
            .expect("installed scene video")
            .scene_snapshot();
        current.clear();
        current_ambiguous.clear();
        for sprite in scene
            .sprite_list()
            .iter()
            .filter(|sprite| sprite.group != 0)
        {
            let origin = (sprite.group_x, sprite.group_y);
            if *current.entry(sprite.group).or_insert(origin) != origin {
                current_ambiguous.insert(sprite.group);
            }
        }

        history.capture(scene, frame);
        if history.apply_into(scene, 0.5, &mut motion).paired {
            paired_frames += 1;
            for (i, sprite) in scene.sprite_list().iter().enumerate() {
                if sprite.group == 0 {
                    continue;
                }
                let prev = previous.get(&sprite.group).filter(|_| {
                    !previous_ambiguous.contains(&sprite.group)
                        && !current_ambiguous.contains(&sprite.group)
                });
                let moved = motion.sprite_x[i] != sprite.x || motion.sprite_y[i] != sprite.y;
                let Some(&(prev_x, prev_y)) = prev else {
                    if moved {
                        key_change_moved += 1;
                    }
                    continue;
                };
                paired_group_sprites += 1;
                if !moved {
                    continue;
                }
                let dx = f64::from(sprite.group_x) - f64::from(prev_x);
                let dy = f64::from(sprite.group_y) - f64::from(prev_y);
                let expected_x = (f64::from(sprite.x) - dx * 0.5).round() as i32;
                let expected_y = (f64::from(sprite.y) - dy * 0.5).round() as i32;
                let error = expected_x
                    .abs_diff(motion.sprite_x[i])
                    .max(expected_y.abs_diff(motion.sprite_y[i]));
                if error > 1 {
                    cross_paired += 1;
                }
            }
        }
        std::mem::swap(&mut previous, &mut current);
        std::mem::swap(&mut previous_ambiguous, &mut current_ambiguous);
    }

    let failures = [
        (paired_frames == 0).then(|| "No consecutive paired frame was captured".to_owned()),
        (paired_group_sprites == 0).then(|| "No sprite paired by group key".to_owned()),
        (cross_paired != 0).then(|| format!("A paired sprite moved by a delta other than its group delta (cross_paired={cross_paired})")),
        (key_change_moved != 0).then(|| format!("A new/ambiguous group key was interpolated instead of snapping (key_change_moved={key_change_moved})")),
    ];
    assertions(failures)
}

#[cfg(feature = "rom-tests")]
pub(super) fn rom_group_coverage(host: &FrontendHost) -> Result<(), String> {
    if !sprites::has_sprite_groups() {
        println!("SKIP: Configured game declares no sprite groups");
        return Ok(());
    }
    let mut options = Options::new(host);
    if let Some(frames) = std::env::var_os("SPRITE_CHECK_FRAMES") {
        options.frames = count(&frames.to_string_lossy())?;
    }
    let result = run_sprite_check(host, &options, None)?;
    let coverage = result.coverage;
    let failures = [
        (!result.passed).then(|| format!("Sprite check did not pass: {}", result.error)),
        (result.frames == 0).then(|| "Expected at least one emulated frame".to_owned()),
        (coverage.group_entries == 0).then(|| "The generated table must group drawn sprites".to_owned()),
        (coverage.max_groups_frame == 0).then(|| "Expected at least one resolved group in a frame".to_owned()),
        (options.set == "commandw" && coverage.presented_entries <= coverage.group_entries).then(|| {
            format!("Command War full-detail stage must expand coarse LoD sprites (presented_entries={}, group_entries={})", coverage.presented_entries, coverage.group_entries)
        }),
    ];
    assertions(failures)
}

#[cfg(feature = "rom-tests")]
fn assertions<const N: usize>(failures: [Option<String>; N]) -> Result<(), String> {
    let mut failures = failures.into_iter().flatten();
    let Some(mut report) = failures.next() else {
        return Ok(());
    };
    for failure in failures {
        report.push('\n');
        report.push_str(&failure);
    }
    Err(report)
}
