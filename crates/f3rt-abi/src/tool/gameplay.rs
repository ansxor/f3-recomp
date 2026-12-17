use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::Instant;

use super::audio::{AudioCapture, Output};
use super::unsigned_prefix;
use crate::replay::format_default_float;
use f3rt_frontend::app::FrontendHost as AppHost;
use f3rt_frontend::capture_io::{WavWriter, dump_machine, write_bmp};
use f3rt_frontend::oracle::OracleVerifier;
use f3rt_frontend::seeded_inputs::{ScheduleConfig, SeededScheduleInputSource};
use f3rt_machine::Machine;
use f3rt_machine::cpu_abi::f3_cc_flush;
use f3rt_machine::crc32::crc32_pixels;

use crate::frontend::FrontendHost;
use crate::profile::BlockProfileSession;

const DEFAULT_SEED: u64 = 12345;
const DEFAULT_FRAMES: u64 = 40000;
const DEFAULT_VIDEO_LAYER_MASK: u32 = 511;
const DEFAULT_VIDEO_DIFF_EVERY: u32 = 120;

#[derive(Debug)]
struct Options {
    rom_dir: PathBuf,
    set: String,
    seed: u64,
    target_frames: u64,
    dump_dir: PathBuf,
    capture_surface: PathBuf,
    profile_path: PathBuf,
    wav_path: PathBuf,
    video_diff: bool,
    video_layer_mask: u32,
    video_diff_every: u32,
    json_output: bool,
}

#[derive(Debug)]
enum Parsed {
    Help,
    Run(Options),
}

fn help_text(default_set: &str) -> String {
    format!(
        "Usage: f3rt-tool gameplay [options]

Deterministic strict-native seeded gameplay regression harness.

Options:
  --rom-dir DIR          Path to ROM directory (defaults to F3RT_DEFAULT_ROM_DIR)
  --set SET              ROM set name (default: {default_set})
  --seed N               PRNG seed for input schedule (default: 12345, or SEED env)
  --frames N             Number of frames to advance (default: 40000)
  --dump-dir DIR         Dump final state or the first video mismatch
  --capture-surface BMP  Save final frame BMP capture
  --surface BMP          Alias for --capture-surface
  --wav FILE             Save audio
  --profile-out FILE     Merge main entry counts (instrumented build)
  --video-diff           Compare game-owned layers and final RGB against FDP from frame 600
  --video-layer-mask N   Bits 0..3 PF, 4..7 sprites, 8 text (default: 511, all + RGB)
  --video-diff-every N   Sample interval (default: 120 frames)
  --json                 Output machine-readable JSON result
  --help, -h             Show this help message
"
    )
}

fn parse_args(
    args: &[String],
    default_set: &str,
    default_rom_dir: &Path,
    env_seed: Option<&str>,
) -> Result<Parsed, String> {
    let mut options = Options {
        rom_dir: default_rom_dir.to_path_buf(),
        set: default_set.to_owned(),
        seed: match env_seed {
            Some(text) => unsigned_prefix(text, 10, "stoull")?,
            None => DEFAULT_SEED,
        },
        target_frames: DEFAULT_FRAMES,
        dump_dir: PathBuf::new(),
        capture_surface: PathBuf::new(),
        profile_path: PathBuf::new(),
        wav_path: PathBuf::new(),
        video_diff: false,
        video_layer_mask: DEFAULT_VIDEO_LAYER_MASK,
        video_diff_every: DEFAULT_VIDEO_DIFF_EVERY,
        json_output: false,
    };

    let mut args = args.iter().map(String::as_str);
    while let Some(arg) = args.next() {
        let mut value = || {
            args.next()
                .ok_or_else(|| format!("Missing value for argument: {arg}"))
        };
        match arg {
            "--rom-dir" => options.rom_dir = value()?.into(),
            "--set" => options.set = value()?.into(),
            "--seed" => options.seed = unsigned_prefix(value()?, 10, "stoull")?,
            "--frames" => options.target_frames = unsigned_prefix(value()?, 10, "stoull")?,
            "--dump-dir" => options.dump_dir = value()?.into(),
            "--capture-surface" | "--surface" => options.capture_surface = value()?.into(),
            "--profile-out" => options.profile_path = value()?.into(),
            "--wav" => options.wav_path = value()?.into(),
            "--video-diff" => options.video_diff = true,
            "--video-layer-mask" => {
                options.video_layer_mask = unsigned_prefix(value()?, 0, "stoul")? as u32
            }
            "--video-diff-every" => {
                options.video_diff_every = unsigned_prefix(value()?, 10, "stoul")? as u32
            }
            "--json" => options.json_output = true,
            "--help" | "-h" => return Ok(Parsed::Help),
            _ => return Err(format!("Unknown argument: {arg}")),
        }
    }
    Ok(Parsed::Run(options))
}

fn validate_video_diff(options: &Options) -> Result<(), String> {
    if options.video_diff
        && (options.video_diff_every == 0
            || options.video_layer_mask == 0
            || (options.video_layer_mask & !DEFAULT_VIDEO_LAYER_MASK) != 0)
    {
        return Err("Video diff requires a positive interval and nine-layer mask".to_owned());
    }
    Ok(())
}

fn should_compare_frame(options: &Options, frame: u64) -> bool {
    options.video_diff
        && options.video_diff_every != 0
        && frame >= super::VIDEO_DIFF_MIN_FRAME
        && (frame - super::VIDEO_DIFF_MIN_FRAME).is_multiple_of(u64::from(options.video_diff_every))
}

fn format_failure_state(machine: &mut Machine, seed: u64, frame: u64, error: &str) -> String {
    f3_cc_flush(&mut machine.cpu);
    let pc = machine.cpu.pc;
    let sr = machine.cpu.sr;
    let halted = machine.cpu.halted;
    let stopped = machine.cpu.stopped;
    let steps = machine.cpu.steps;
    let d = machine.cpu.d;
    let a = machine.cpu.a;
    let native_blocks = machine.native_blocks;

    let mut out = String::new();
    let _ = writeln!(out, "REGRESSION FAILURE: {error}");
    let _ = writeln!(out, "  seed: {seed}");
    let _ = writeln!(out, "  frame: {frame}");
    let _ = writeln!(out, "  pc: 0x{pc:x}");
    let _ = writeln!(out, "  sr: 0x{sr:x} halted: {halted} stopped: {stopped}");
    let _ = writeln!(out, "  steps: {steps} native_blocks: {native_blocks}");
    out.push_str("  registers:\n");
    for index in 0..8 {
        let _ = writeln!(
            out,
            "    d{index}=0x{:08x} a{index}=0x{:08x}",
            d[index], a[index]
        );
    }
    let _ = writeln!(out, "  stack dump (a7=0x{:x}):", a[7]);
    for index in 0..8u32 {
        let offset = index * 4;
        let address = a[7].wrapping_add(offset);
        let value = machine.read32(address);
        let _ = writeln!(out, "    stk+{offset:2} (0x{address:x}): 0x{value:08x}");
    }
    out
}

fn format_success_json(
    options: &Options,
    machine: &Machine,
    frame_crc: u32,
    audio_frames: u64,
    audio_peak: i32,
    nonzero_samples: u64,
    fps: f64,
) -> String {
    format!(
        "{{\"status\":\"SUCCESS\",\"set\":{},\"seed\":{},\"frames\":{},\"pc\":\"0x{:x}\",\"frame_crc\":\"0x{:x}\",\"steps\":{},\"native_blocks\":{},\"audio_frames\":{},\"audio_peak\":{},\"nonzero_samples\":{},\"fps\":{}}}",
        serde_json::Value::from(options.set.as_str()),
        options.seed,
        machine.frame,
        machine.cpu.pc,
        frame_crc,
        machine.cpu.steps,
        machine.native_blocks,
        audio_frames,
        audio_peak,
        nonzero_samples,
        format_default_float(fps)
    )
}

fn format_success_text(
    options: &Options,
    machine: &Machine,
    frame_crc: u32,
    audio_frames: u64,
    audio_peak: i32,
    nonzero_samples: u64,
    fps: f64,
) -> String {
    format!(
        "SUCCESS set={} seed={} frames={} pc=0x{:x} frame_crc=0x{:x} steps={} native_blocks={} audio_frames={} audio_peak={} nonzero_samples={} fps={fps:.1}",
        options.set,
        options.seed,
        machine.frame,
        machine.cpu.pc,
        frame_crc,
        machine.cpu.steps,
        machine.native_blocks,
        audio_frames,
        audio_peak,
        nonzero_samples
    )
}

fn save_bmp(machine: &mut Machine, path: &Path) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let pixels = machine.native_pixels();
    write_bmp(path, pixels)
}

struct Runner {
    machine: Machine,
    input: SeededScheduleInputSource,
    profile: Option<BlockProfileSession>,
    oracle: Option<Box<OracleVerifier>>,
    audio: AudioCapture,
}

impl Runner {
    fn new(machine: Machine, options: &Options) -> Result<Runner, String> {
        let mut machine = machine;
        if !options.dump_dir.as_os_str().is_empty() {
            machine.enable_sprite_writers();
        }
        let profile = if options.profile_path.as_os_str().is_empty() {
            None
        } else {
            Some(BlockProfileSession::new(
                &machine.roms.main,
                &machine.roms.sound,
                &options.profile_path,
            )?)
        };
        let output = if options.wav_path.as_os_str().is_empty() {
            Output::Discard
        } else {
            Output::Wav(WavWriter::new(
                &options.wav_path,
                machine.audio_sample_rate(),
            )?)
        };
        validate_video_diff(options)?;
        let oracle = if options.video_diff {
            Some(Box::new(OracleVerifier::new(
                &machine.graphics_assets,
                &machine.roms.video,
            )))
        } else {
            None
        };
        Ok(Runner {
            input: SeededScheduleInputSource::new(
                options.seed,
                ScheduleConfig {
                    versus: false,
                    ..ScheduleConfig::default()
                },
            ),
            machine,
            profile,
            oracle,
            audio: AudioCapture::new(output),
        })
    }

    fn run_frames<F>(&mut self, target_frames: u64, mut per_frame: F) -> Result<bool, String>
    where
        F: FnMut(&mut Machine, Option<&mut OracleVerifier>) -> Result<bool, String>,
    {
        while self.machine.frame < target_frames {
            if let Some(profile) = self.profile.as_mut() {
                profile.tick()?;
            }
            let frame = self.machine.frame;
            self.input.apply(&mut self.machine, frame);
            let ok = self.machine.run_frame()?;
            if let Some(oracle) = self.oracle.as_mut() {
                oracle.step(&self.machine);
            }
            if !ok || self.machine.cpu.halted != 0 {
                return Ok(false);
            }
            self.audio.drain(&mut self.machine)?;
            if !per_frame(&mut self.machine, self.oracle.as_deref_mut())? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn finish(&mut self) -> Result<(), String> {
        if let Some(profile) = self.profile.as_mut() {
            profile.flush()?;
        }
        Ok(())
    }

    fn report(&self, output: &mut String) {
        if self.machine.game_video.is_some() {
            if let Some(video) = self.machine.game_video.as_ref() {
                video.report(output);
            }
            if let Some(oracle) = self.oracle.as_ref() {
                oracle.report(output);
            }
        }
    }
}

fn run_with_machine(machine: Machine, options: &Options, started: Instant) -> Result<i32, String> {
    let mut runner = Runner::new(machine, options)?;
    let run_ok = runner.run_frames(options.target_frames, |machine, mut oracle| {
        let frame = machine.frame;
        if machine.cpu.halted != 0 {
            let error = format!("CPU halted at PC 0x{:x}", machine.cpu.pc);
            let state = format_failure_state(machine, options.seed, frame, &error);
            eprint!("{state}");
            return Ok(false);
        }
        if should_compare_frame(options, frame) {
            let result = match oracle.as_mut() {
                Some(oracle) => oracle.compare_layers(machine, frame, options.video_layer_mask),
                None => Err("Layer comparison requires video_diff".to_owned()),
            };
            if let Err(error) = result {
                let mut report = String::new();
                if let Some(video) = machine.game_video.as_ref() {
                    video.report(&mut report);
                }
                if let Some(oracle) = oracle.as_ref() {
                    oracle.report(&mut report);
                }
                eprint!("{report}");
                if !options.dump_dir.as_os_str().is_empty() {
                    dump_machine(machine, &options.dump_dir)?;
                }
                return Err(error);
            }
        }
        Ok(true)
    })?;
    if !run_ok {
        if options.json_output {
            println!(
                "{}",
                serde_json::json!({"status":"FAILURE", "error":"gameplay run aborted (see stderr)"})
            );
        }
        return Ok(1);
    }

    runner.finish()?;
    let elapsed_sec = started.elapsed().as_secs_f64();
    let fps = if elapsed_sec > 0.0 {
        runner.machine.frame as f64 / elapsed_sec
    } else {
        0.0
    };
    let frame_crc = {
        let pixels = runner.machine.native_pixels();
        crc32_pixels(pixels)
    };

    if !options.dump_dir.as_os_str().is_empty() {
        dump_machine(&mut runner.machine, &options.dump_dir)?;
    }
    if !options.capture_surface.as_os_str().is_empty() {
        save_bmp(&mut runner.machine, &options.capture_surface)?;
    }
    if runner.machine.game_video.is_some() {
        let mut report = String::new();
        runner.report(&mut report);
        if options.json_output {
            eprint!("{report}");
        } else {
            print!("{report}");
        }
    }

    if options.json_output {
        println!(
            "{}",
            format_success_json(
                options,
                &runner.machine,
                frame_crc,
                runner.audio.frames,
                runner.audio.peak,
                runner.audio.nonzero,
                fps
            )
        );
    } else {
        println!(
            "{}",
            format_success_text(
                options,
                &runner.machine,
                frame_crc,
                runner.audio.frames,
                runner.audio.peak,
                runner.audio.nonzero,
                fps
            )
        );
    }
    Ok(0)
}

pub(super) fn run(args: &[String], host: &FrontendHost) -> Result<i32, String> {
    let default_set = AppHost::default_set(host);
    let default_rom_dir = PathBuf::from(AppHost::default_rom_dir(host));
    let env_seed = std::env::var_os("SEED").map(|value| value.to_string_lossy().into_owned());
    let options = match parse_args(args, default_set, &default_rom_dir, env_seed.as_deref())? {
        Parsed::Help => {
            print!("{}", help_text(default_set));
            return Ok(0);
        }
        Parsed::Run(options) => options,
    };
    if options.rom_dir.as_os_str().is_empty() {
        return Err(
            "ROM directory must be specified via --rom-dir or compiled F3RT_DEFAULT_ROM_DIR"
                .to_owned(),
        );
    }
    let started = Instant::now();
    let machine = super::open_machine(host, &options.rom_dir, &options.set, options.video_diff)?;
    run_with_machine(machine, &options, started)
}

#[cfg(test)]
mod tests {
    use super::*;
    use f3rt_machine::cpu_abi::{F3Block, F3Cpu, cpu_ptr, idle_c, register_blocks_c};
    use f3rt_machine::crc32::crc32;

    fn options() -> Options {
        Options {
            rom_dir: PathBuf::from("/roms"),
            set: "fixture".to_owned(),
            seed: DEFAULT_SEED,
            target_frames: 1,
            dump_dir: PathBuf::new(),
            capture_surface: PathBuf::new(),
            profile_path: PathBuf::new(),
            wav_path: PathBuf::new(),
            video_diff: false,
            video_layer_mask: DEFAULT_VIDEO_LAYER_MASK,
            video_diff_every: DEFAULT_VIDEO_DIFF_EVERY,
            json_output: false,
        }
    }

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    unsafe extern "C" fn idle_block(cpu: *mut F3Cpu) {
        // SAFETY: dispatch supplies the live CPU for the callback and retains nothing.
        unsafe {
            (*cpu).steps += 1;
            idle_c(cpu);
        }
    }

    fn register_idle(machine: &mut Machine) {
        let blocks = [F3Block {
            address: f3rt_input::fixture::TEST_RESET_PC,
            execute: Some(idle_block),
        }];
        // SAFETY: the block accepts this machine's live CPU and retains no pointers.
        let registered =
            unsafe { register_blocks_c(cpu_ptr(machine), blocks.as_ptr(), blocks.len()) };
        assert_eq!(registered, 1);
    }

    fn temp_dir(name: &str) -> PathBuf {
        let directory =
            std::env::temp_dir().join(format!("f3rt-gameplay-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        directory
    }

    #[test]
    fn parses_defaults_aliases_and_env_seed() {
        let parsed = parse_args(&args(&[]), "landmakrj", Path::new("/roms"), Some("99")).unwrap();
        let Parsed::Run(options) = parsed else {
            panic!("expected options");
        };
        assert_eq!(options.rom_dir, PathBuf::from("/roms"));
        assert_eq!(options.set, "landmakrj");
        assert_eq!(options.seed, 99);
        assert_eq!(options.target_frames, 40_000);
        assert_eq!(options.video_layer_mask, 511);
        assert_eq!(options.video_diff_every, 120);
        assert!(!options.video_diff);
        assert!(!options.json_output);

        let parsed = parse_args(
            &args(&[
                "--rom-dir",
                "/other",
                "--set",
                "other",
                "--seed",
                "7x",
                "--frames",
                "12",
                "--surface",
                "frame.bmp",
                "--video-diff",
                "--video-layer-mask",
                "0x1ff",
                "--video-diff-every",
                "025",
                "--json",
            ]),
            "landmakrj",
            Path::new("/roms"),
            Some("99"),
        )
        .unwrap();
        let Parsed::Run(options) = parsed else {
            panic!("expected options");
        };
        assert_eq!(options.rom_dir, PathBuf::from("/other"));
        assert_eq!(options.set, "other");
        assert_eq!(options.seed, 7);
        assert_eq!(options.target_frames, 12);
        assert_eq!(options.capture_surface, PathBuf::from("frame.bmp"));
        assert!(options.video_diff);
        assert_eq!(options.video_layer_mask, 511);
        assert_eq!(options.video_diff_every, 25);
        assert!(options.json_output);
    }

    #[test]
    fn parse_errors_match_cli_messages() {
        assert_eq!(
            parse_args(&args(&["--bogus"]), "set", Path::new("/roms"), None).unwrap_err(),
            "Unknown argument: --bogus"
        );
        assert_eq!(
            parse_args(&args(&["--seed"]), "set", Path::new("/roms"), None).unwrap_err(),
            "Missing value for argument: --seed"
        );
        assert_eq!(
            parse_args(&args(&["--seed", "abc"]), "set", Path::new("/roms"), None).unwrap_err(),
            "stoull"
        );
        assert_eq!(
            parse_args(
                &args(&["--video-layer-mask", "x"]),
                "set",
                Path::new("/roms"),
                None
            )
            .unwrap_err(),
            "stoul"
        );
        assert_eq!(
            parse_args(&args(&[]), "set", Path::new("/roms"), Some("x")).unwrap_err(),
            "stoull"
        );
        assert!(matches!(
            parse_args(&args(&["--help"]), "set", Path::new("/roms"), None).unwrap(),
            Parsed::Help
        ));
        assert!(help_text("set").contains("default: set"));
        assert_eq!(
            unsigned_prefix("010", 0, "stoul").unwrap(),
            8,
            "base-0 layer mask uses octal"
        );
        assert_eq!(unsigned_prefix("0x20", 0, "stoul").unwrap(), 32);
    }

    #[test]
    fn video_diff_requires_positive_interval_and_nine_layer_mask() {
        let mut config = options();
        config.video_diff = true;
        assert!(validate_video_diff(&config).is_ok());

        config.video_diff_every = 0;
        assert_eq!(
            validate_video_diff(&config).unwrap_err(),
            "Video diff requires a positive interval and nine-layer mask"
        );
        config.video_diff_every = 1;

        config.video_layer_mask = 512;
        assert!(validate_video_diff(&config).is_err());
        config.video_layer_mask = 0;
        assert!(validate_video_diff(&config).is_err());
        config.video_layer_mask = 511;
        config.video_diff = false;
        config.video_diff_every = 0;
        assert!(validate_video_diff(&config).is_ok());
    }

    #[test]
    fn video_diff_sampling_starts_at_frame_600() {
        let mut config = options();
        assert!(!should_compare_frame(&config, 600));
        config.video_diff = true;
        assert!(!should_compare_frame(&config, 599));
        assert!(should_compare_frame(&config, 600));
        assert!(!should_compare_frame(&config, 719));
        assert!(should_compare_frame(&config, 720));
        config.video_diff_every = 0;
        assert!(!should_compare_frame(&config, 600));
    }

    #[test]
    fn success_json_and_text_match_cli_layout() {
        let mut machine = crate::tool::test_machine();
        machine.frame = 412;
        machine.cpu.pc = 0xabcd;
        machine.cpu.steps = 99;
        machine.native_blocks = 7;
        let mut config = options();
        config.set = "la\"nd".to_owned();
        config.seed = 123;
        config.json_output = true;
        assert_eq!(
            format_success_json(&config, &machine, 0x12, 50, 32768, 12, 12.345_678),
            "{\"status\":\"SUCCESS\",\"set\":\"la\\\"nd\",\"seed\":123,\"frames\":412,\"pc\":\"0xabcd\",\"frame_crc\":\"0x12\",\"steps\":99,\"native_blocks\":7,\"audio_frames\":50,\"audio_peak\":32768,\"nonzero_samples\":12,\"fps\":12.3457}"
        );
        assert_eq!(
            format_success_text(&config, &machine, 0x12, 50, 32768, 12, std::f64::consts::PI),
            "SUCCESS set=la\"nd seed=123 frames=412 pc=0xabcd frame_crc=0x12 steps=99 native_blocks=7 audio_frames=50 audio_peak=32768 nonzero_samples=12 fps=3.1"
        );
        assert_eq!(format_default_float(0.000_012_345), "1.2345e-05");
    }

    #[test]
    fn failure_state_dump_matches_cpp_layout() {
        let mut machine = crate::tool::test_machine();
        machine.cpu.pc = 0x123456;
        machine.cpu.sr = 0x2705;
        machine.cpu.halted = 1;
        machine.cpu.stopped = 0;
        machine.cpu.cc_op = 0;
        machine.cpu.steps = 42;
        machine.cpu.d[0] = 1;
        machine.cpu.d[7] = 0xdeadbeef;
        machine.cpu.a[0] = 0x20;
        machine.cpu.a[7] = 0x400000;
        machine.native_blocks = 7;
        machine.write32(0x400004, 0x11223344);
        let output = format_failure_state(&mut machine, 12345, 77, "boom");
        let mut expected = String::from(
            "REGRESSION FAILURE: boom\n  seed: 12345\n  frame: 77\n  pc: 0x123456\n  sr: 0x2705 halted: 1 stopped: 0\n  steps: 42 native_blocks: 7\n  registers:\n    d0=0x00000001 a0=0x00000020\n",
        );
        for index in 1..7 {
            expected.push_str(&format!("    d{index}=0x00000000 a{index}=0x00000000\n"));
        }
        expected.push_str(
            "    d7=0xdeadbeef a7=0x00400000\n  stack dump (a7=0x400000):\n    stk+ 0 (0x400000): 0x00000000\n    stk+ 4 (0x400004): 0x11223344\n",
        );
        for index in 2..8 {
            let offset = index * 4;
            let address = 0x400000 + offset;
            expected.push_str(&format!("    stk+{offset:2} (0x{address:x}): 0x00000000\n"));
        }
        assert_eq!(output, expected);
    }

    #[test]
    fn crc32_pixels_matches_little_endian_bytes() {
        let pixels = [0x0403_0201u32, 0x0807_0605];
        assert_eq!(crc32_pixels(&pixels), crc32(&[1, 2, 3, 4, 5, 6, 7, 8]));
        assert_eq!(crc32_pixels(&[]), 0);
    }

    #[test]
    fn runner_applies_seeded_inputs_and_accumulates_audio() {
        let mut machine = crate::tool::test_machine();
        register_idle(&mut machine);
        machine.audio_set_reset(false);
        let mut config = options();
        config.target_frames = 701;
        let mut runner = Runner::new(*machine, &config).unwrap();
        let mut frames = 0;
        let mut steps = 0;
        let completed = runner
            .run_frames(config.target_frames, |machine, _oracle| {
                assert_eq!(machine.system_inputs & 0x10 == 0, frames == 700);
                frames += 1;
                assert_eq!(machine.frame, frames);
                assert!(machine.cpu.steps > steps);
                steps = machine.cpu.steps;
                Ok(true)
            })
            .unwrap();
        assert!(completed);
        assert_eq!(frames, config.target_frames);
        assert!(runner.audio.frames > 0);
    }

    #[test]
    fn runner_aborts_on_halt_before_draining_or_callback() {
        let mut machine = crate::tool::test_machine();
        machine.cpu.halted = 1;
        let mut runner = Runner::new(*machine, &options()).unwrap();
        let completed = runner
            .run_frames(1, |_, _| {
                panic!("halted frame must not invoke the callback")
            })
            .unwrap();
        assert!(!completed);
        assert_eq!(runner.machine.frame, 0);
        assert_eq!(runner.audio.frames, 0);
    }

    #[test]
    fn save_bmp_creates_parent_directories() {
        let root = temp_dir("bmp");
        let path = root.join("nested").join("frame.bmp");
        let mut machine = crate::tool::test_machine();
        save_bmp(&mut machine, &path).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(&bytes[..2], b"BM");
        assert!(bytes.len() > 54);
        let _ = std::fs::remove_dir_all(root);
    }
}
