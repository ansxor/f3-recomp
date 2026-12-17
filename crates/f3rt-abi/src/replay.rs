//! Offline FDP frame replay and capture comparison.

use std::ffi::{CStr, OsString, c_char};
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use f3rt_fdp::Video;
use f3rt_frontend::capture_io::{read_exact, write_argb, write_bmp};
use f3rt_video::GraphicsAssets;
use f3rt_video::config::VideoConfig;

const SCREEN_WIDTH: usize = 320;
const SCREEN_HEIGHT: usize = 232;
const PALETTE_RAM_SIZE: usize = 0x8000;
const GRAPHICS_RAM_SIZE: usize = 0x40000;
const CONTROL_SIZE: usize = 0x20;
const SPRITE_RAM_SIZE: usize = 0x10000;
const PIXEL_COUNT: usize = SCREEN_WIDTH * SCREEN_HEIGHT;

const USAGE: &str = "Usage: f3rt-replay --rom-dir DIR --captures DIR --output PATH [--set SET]";

#[derive(Debug, PartialEq, Eq)]
struct ReplayArgs {
    rom_dir: PathBuf,
    captures: PathBuf,
    output: PathBuf,
    set: String,
}

struct FrameDiff {
    mismatched: usize,
    max_channel_error: u32,
    channel_error_sum: u64,
}

fn default_set() -> String {
    option_env!("F3RT_DEFAULT_SET").unwrap_or("").to_owned()
}

fn parse_args(argv: &[OsString], default_set: String) -> Result<ReplayArgs, String> {
    let mut args = ReplayArgs {
        rom_dir: PathBuf::new(),
        captures: PathBuf::new(),
        output: PathBuf::new(),
        set: default_set,
    };
    let mut i = 1;
    while i < argv.len() {
        let arg = argv[i].to_str();
        let known = matches!(arg, Some("--rom-dir" | "--captures" | "--output" | "--set"));
        if !known || i + 1 >= argv.len() {
            return Err(USAGE.to_owned());
        }
        let value = &argv[i + 1];
        match arg {
            Some("--rom-dir") => args.rom_dir = PathBuf::from(value),
            Some("--captures") => args.captures = PathBuf::from(value),
            Some("--output") => args.output = PathBuf::from(value),
            Some("--set") => args.set = value.to_string_lossy().into_owned(),
            _ => unreachable!(),
        }
        i += 2;
    }
    if args.rom_dir.as_os_str().is_empty()
        || args.output.as_os_str().is_empty()
        || args.captures.as_os_str().is_empty()
    {
        return Err("--rom-dir, --captures and --output are required".to_owned());
    }
    Ok(args)
}

fn collect_frames(captures: &Path) -> Result<Vec<PathBuf>, String> {
    let mut frames = Vec::new();
    if captures.join("graphics.bin").exists() {
        frames.push(captures.to_path_buf());
    } else {
        let entries = std::fs::read_dir(captures).map_err(|error| error.to_string())?;
        for entry in entries {
            let entry = entry.map_err(|error| error.to_string())?;
            let path = entry.path();
            if path.is_dir() && path.join("graphics.bin").exists() {
                frames.push(path);
            }
        }
    }
    frames.sort();
    if frames.is_empty() {
        return Err("No capture frames found".to_owned());
    }
    Ok(frames)
}

fn compare_frame(pixels: &[u32], reference: &[u8]) -> FrameDiff {
    let mut mismatched = 0usize;
    let mut max_channel_error = 0u32;
    let mut channel_error_sum = 0u64;
    for (index, pixel) in pixels.iter().enumerate() {
        let mut differs = false;
        for (channel, expected) in reference[4 * index..4 * index + 3].iter().enumerate() {
            let rendered = (pixel >> (8 * channel)) & 0xff;
            let difference = rendered.abs_diff(u32::from(*expected));
            max_channel_error = max_channel_error.max(difference);
            channel_error_sum += u64::from(difference);
            differs |= difference != 0;
        }
        mismatched += usize::from(differs);
    }
    FrameDiff {
        mismatched,
        max_channel_error,
        channel_error_sum,
    }
}

fn trim_fraction(mantissa: &str) -> String {
    if !mantissa.contains('.') {
        return mantissa.to_owned();
    }
    let mut out = mantissa.to_owned();
    while out.ends_with('0') {
        out.pop();
    }
    if out.ends_with('.') {
        out.pop();
    }
    out
}

pub(crate) fn format_default_float(value: f64) -> String {
    const PRECISION: i32 = 6;
    if value == 0.0 {
        return if value.is_sign_negative() {
            "-0".to_owned()
        } else {
            "0".to_owned()
        };
    }
    if !value.is_finite() {
        return value.to_string();
    }
    let scientific = format!("{:.*e}", (PRECISION - 1) as usize, value);
    let (mantissa, exponent) = scientific
        .split_once('e')
        .expect("LowerExp always writes an exponent");
    let exponent: i32 = exponent.parse().expect("LowerExp exponent is an integer");
    let (negative, mantissa) = match mantissa.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, mantissa),
    };
    if !(-4..PRECISION).contains(&exponent) {
        let sign = if exponent < 0 { '-' } else { '+' };
        let mut out = String::new();
        if negative {
            out.push('-');
        }
        let _ = write!(
            out,
            "{}e{sign}{:02}",
            trim_fraction(mantissa),
            exponent.unsigned_abs()
        );
        return out;
    }
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    let decimal_position = exponent + 1;
    let mut out = String::new();
    if negative {
        out.push('-');
    }
    if decimal_position <= 0 {
        out.push_str("0.");
        for _ in 0..-decimal_position {
            out.push('0');
        }
        out.push_str(&digits);
    } else if decimal_position as usize >= digits.len() {
        out.push_str(&digits);
        for _ in 0..(decimal_position as usize - digits.len()) {
            out.push('0');
        }
    } else {
        let position = decimal_position as usize;
        out.push_str(&digits[..position]);
        out.push('.');
        out.push_str(&digits[position..]);
    }
    trim_fraction(&out)
}

struct VideoRoms<'a> {
    config: VideoConfig,
    sprites: &'a [u8],
    sprites_hi: &'a [u8],
    tiles: &'a [u8],
    tiles_hi: &'a [u8],
}

fn run_replay(
    roms: VideoRoms<'_>,
    captures: &Path,
    output: &Path,
    out: &mut dyn std::io::Write,
) -> Result<usize, String> {
    let mut assets = GraphicsAssets::default();
    if !Video::valid_config(&roms.config)
        || !assets.load_roms(roms.sprites, roms.sprites_hi, roms.tiles, roms.tiles_hi)
    {
        return Err("Video ROM decode failed".to_owned());
    }
    let frames = collect_frames(captures)?;
    let mut video = Video::new(roms.config);

    let mut palette = vec![0u8; PALETTE_RAM_SIZE];
    let mut graphics = vec![0u8; GRAPHICS_RAM_SIZE];
    let mut control = vec![0u8; CONTROL_SIZE];
    let mut sprites_ram = vec![0u8; SPRITE_RAM_SIZE];
    let mut pixels = vec![0u32; PIXEL_COUNT];
    let mut reference = vec![0u8; PIXEL_COUNT * 4];
    let mut total_bad = 0usize;

    for frame in &frames {
        read_exact(&frame.join("palette.bin"), &mut palette)?;
        read_exact(&frame.join("graphics.bin"), &mut graphics)?;
        read_exact(&frame.join("control.bin"), &mut control)?;
        read_exact(&frame.join("spriteram_active.bin"), &mut sprites_ram)?;
        read_exact(&frame.join("reference.argb"), &mut reference)?;

        video.reset();
        video.set_active_spriteram(&assets, &sprites_ram);
        video.render_frame(&assets, &palette, &graphics, &control, &mut pixels);

        let name = frame
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let directory = output.join(&name);
        std::fs::create_dir_all(&directory).map_err(|error| error.to_string())?;
        write_argb(&directory.join("rendered.argb"), &pixels)?;
        write_bmp(&directory.join("rendered.bmp"), &pixels)?;

        let diff = compare_frame(&pixels, &reference);
        total_bad += diff.mismatched;
        let mean = diff.channel_error_sum as f64 / (PIXEL_COUNT * 3) as f64;
        let _ = writeln!(
            out,
            "{name}: {}/{} mismatched pixels, max_channel_error={}, mean_channel_error={}",
            diff.mismatched,
            pixels.len(),
            diff.max_channel_error,
            format_default_float(mean)
        );
    }
    let _ = writeln!(
        out,
        "frames={} total_mismatched_pixels={total_bad}",
        frames.len()
    );
    Ok(total_bad)
}

fn run_cli(argv: &[OsString]) -> Result<i32, String> {
    let args = parse_args(argv, default_set())?;
    let roms = f3rt_rom::load(&args.rom_dir, &args.set)?;
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    let total_bad = run_replay(
        VideoRoms {
            config: roms.video,
            sprites: &roms.sprites,
            sprites_hi: &roms.sprites_hi,
            tiles: &roms.tiles,
            tiles_hi: &roms.tiles_hi,
        },
        &args.captures,
        &args.output,
        &mut out,
    )?;
    Ok(i32::from(total_bad != 0))
}

fn os_string_from_cstr(value: &CStr) -> OsString {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        OsString::from_vec(value.to_bytes().to_vec())
    }
    #[cfg(not(unix))]
    {
        OsString::from(value.to_string_lossy().into_owned())
    }
}

unsafe fn collect_argv(argc: i32, argv: *const *const c_char) -> Result<Vec<OsString>, String> {
    if argc <= 0 {
        return Ok(Vec::new());
    }
    if argv.is_null() {
        return Err("Invalid argument vector".to_owned());
    }
    let mut args = Vec::with_capacity(argc as usize);
    // SAFETY: the C launcher supplies `argc` valid pointers in `argv`.
    for pointer in unsafe { std::slice::from_raw_parts(argv, argc as usize) } {
        if pointer.is_null() {
            return Err("Invalid argument vector".to_owned());
        }
        // SAFETY: each entry is a NUL-terminated string for the process lifetime.
        let value = unsafe { CStr::from_ptr(*pointer) };
        args.push(os_string_from_cstr(value));
    }
    Ok(args)
}

/// # Safety
/// `argv` must point to `argc` valid NUL-terminated C strings for the duration of the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn f3rt_replay_main(argc: i32, argv: *const *const c_char) -> i32 {
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // SAFETY: the launcher passes `argc`/`argv` from `main`.
        let args = unsafe { collect_argv(argc, argv) };
        match args.and_then(|args| run_cli(&args)) {
            Ok(code) => code,
            Err(message) => {
                let _ = writeln!(std::io::stderr().lock(), "{message}");
                2
            }
        }
    }));
    outcome.unwrap_or_else(|_| {
        let _ = writeln!(std::io::stderr().lock(), "Replay failed");
        2
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> TempDir {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_nanos());
            let path = std::env::temp_dir().join(format!(
                "f3rt-replay-{nanos}-{}",
                COUNTER.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&path).expect("temp dir");
            TempDir(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn args(values: &[&str]) -> Vec<OsString> {
        values.iter().map(|value| OsString::from(*value)).collect()
    }

    #[test]
    fn parses_cli_options_and_defaults() {
        let parsed = parse_args(
            &args(&[
                "f3rt-replay",
                "--rom-dir",
                "roms",
                "--captures",
                "caps",
                "--output",
                "out",
            ]),
            "landmakrj".to_owned(),
        )
        .unwrap();
        assert_eq!(
            parsed,
            ReplayArgs {
                rom_dir: PathBuf::from("roms"),
                captures: PathBuf::from("caps"),
                output: PathBuf::from("out"),
                set: "landmakrj".to_owned(),
            }
        );

        let parsed = parse_args(
            &args(&[
                "f3rt-replay",
                "--set",
                "bubblemj",
                "--rom-dir",
                "r",
                "--captures",
                "c",
                "--output",
                "o",
            ]),
            "landmakrj".to_owned(),
        )
        .unwrap();
        assert_eq!(parsed.set, "bubblemj");

        let usage = parse_args(&args(&["f3rt-replay", "--rom-dir"]), String::new()).unwrap_err();
        assert_eq!(usage, USAGE);
        let unknown =
            parse_args(&args(&["f3rt-replay", "--bogus", "x"]), String::new()).unwrap_err();
        assert_eq!(unknown, USAGE);
        let missing = parse_args(&args(&["f3rt-replay"]), String::new()).unwrap_err();
        assert_eq!(missing, "--rom-dir, --captures and --output are required");
        let empty = parse_args(
            &args(&[
                "f3rt-replay",
                "--rom-dir",
                "",
                "--captures",
                "c",
                "--output",
                "o",
            ]),
            String::new(),
        )
        .unwrap_err();
        assert_eq!(empty, "--rom-dir, --captures and --output are required");
    }

    #[test]
    fn frame_diff_compares_only_rgb_channels() {
        let pixels = [0x0000_0000, 0x0011_2233, 0x00ff_ffff];
        let mut reference = vec![0u8; pixels.len() * 4];
        reference[0..4].copy_from_slice(&[0, 0, 0, 0xff]);
        reference[4..8].copy_from_slice(&[0x34, 0x20, 0x33, 0xff]);
        reference[8..12].copy_from_slice(&[0xfe, 0xff, 0xff, 0x00]);
        let diff = compare_frame(&pixels, &reference);
        assert_eq!(diff.mismatched, 2);
        assert_eq!(diff.max_channel_error, 0x22);
        assert_eq!(diff.channel_error_sum, 1 + 2 + 0x22 + 1);
        assert_eq!(
            format_default_float(diff.channel_error_sum as f64 / (pixels.len() * 3) as f64),
            "4.22222"
        );
    }

    #[test]
    fn default_float_matches_cpp_g_formatting() {
        assert_eq!(format_default_float(0.0), "0");
        assert_eq!(format_default_float(1.0), "1");
        assert_eq!(format_default_float(0.5), "0.5");
        assert_eq!(format_default_float(1.234_567_89), "1.23457");
        assert_eq!(format_default_float(123_456.0), "123456");
        assert_eq!(format_default_float(1_234_567.0), "1.23457e+06");
        assert_eq!(format_default_float(0.000_1), "0.0001");
        assert_eq!(format_default_float(0.000_012_345), "1.2345e-05");
        assert_eq!(format_default_float(-0.0), "-0");
    }

    #[test]
    fn collects_direct_and_child_capture_frames_sorted() {
        let root = TempDir::new();
        let captures = root.path().join("captures");
        std::fs::create_dir_all(captures.join("frame_b")).unwrap();
        std::fs::create_dir_all(captures.join("frame_a")).unwrap();
        std::fs::create_dir_all(captures.join("empty")).unwrap();
        std::fs::write(captures.join("frame_b").join("graphics.bin"), b"b").unwrap();
        std::fs::write(captures.join("frame_a").join("graphics.bin"), b"a").unwrap();
        std::fs::write(captures.join("stray.bin"), b"x").unwrap();
        let frames = collect_frames(&captures).unwrap();
        assert_eq!(
            frames,
            vec![captures.join("frame_a"), captures.join("frame_b")]
        );

        let direct = captures.join("frame_a");
        assert_eq!(collect_frames(&direct).unwrap(), vec![direct]);

        let empty = root.path().join("none");
        std::fs::create_dir_all(&empty).unwrap();
        assert_eq!(
            collect_frames(&empty).unwrap_err(),
            "No capture frames found"
        );
    }

    #[test]
    fn replays_synthetic_frame_and_writes_rendered_outputs() {
        let root = TempDir::new();
        let captures = root.path().join("captures");
        let frame = captures.join("frame_0000");
        let output = root.path().join("output");
        std::fs::create_dir_all(&frame).unwrap();
        std::fs::write(frame.join("palette.bin"), vec![0u8; PALETTE_RAM_SIZE]).unwrap();
        std::fs::write(frame.join("graphics.bin"), vec![0u8; GRAPHICS_RAM_SIZE]).unwrap();
        std::fs::write(frame.join("control.bin"), vec![0u8; CONTROL_SIZE]).unwrap();
        std::fs::write(
            frame.join("spriteram_active.bin"),
            vec![0u8; SPRITE_RAM_SIZE],
        )
        .unwrap();
        std::fs::write(frame.join("reference.argb"), vec![0u8; PIXEL_COUNT * 4]).unwrap();

        let video = VideoConfig {
            visible_height: 1,
            ..VideoConfig::default()
        };
        let sprites = vec![0u8; 128];
        let tiles = vec![0u8; 128];
        let mut log = Vec::new();
        run_replay(
            VideoRoms {
                config: video,
                sprites: &sprites,
                sprites_hi: &[],
                tiles: &tiles,
                tiles_hi: &[],
            },
            &captures,
            &output,
            &mut log,
        )
        .unwrap();
        let rendered = output.join("frame_0000").join("rendered.argb");
        let rendered_bytes = std::fs::read(&rendered).unwrap();
        assert_eq!(rendered_bytes.len(), PIXEL_COUNT * 4);
        assert!(output.join("frame_0000").join("rendered.bmp").is_file());
        let first_log = String::from_utf8(log).unwrap();
        assert!(first_log.starts_with("frame_0000: "));
        assert!(first_log.contains("/74240 mismatched pixels, max_channel_error="));

        std::fs::write(frame.join("reference.argb"), &rendered_bytes).unwrap();
        let mut log = Vec::new();
        let total_bad = run_replay(
            VideoRoms {
                config: video,
                sprites: &sprites,
                sprites_hi: &[],
                tiles: &tiles,
                tiles_hi: &[],
            },
            &captures,
            &output,
            &mut log,
        )
        .unwrap();
        assert_eq!(total_bad, 0);
        assert_eq!(
            String::from_utf8(log).unwrap(),
            "frame_0000: 0/74240 mismatched pixels, max_channel_error=0, mean_channel_error=0\nframes=1 total_mismatched_pixels=0\n"
        );
    }
}
