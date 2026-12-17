use std::path::Path;

#[cfg(feature = "rom-tests")]
use f3rt_frontend::app::FrontendHost as _;
use f3rt_machine::Machine;
use f3rt_video::game::enhancements::RenderEnhancements;

use crate::frontend::FrontendHost;

mod audio;
mod gameplay;
mod mcp;
mod sprite_check;

#[cfg(test)]
mod cpu_tests;
#[cfg(feature = "rom-tests")]
mod rom_oracle;
#[cfg(feature = "rom-tests")]
mod rom_video;
#[cfg(test)]
mod sprite_tests;
#[cfg(test)]
mod video_tests;

const VIDEO_DIFF_MIN_FRAME: u64 = 600;

fn unsigned_prefix(text: &str, radix: u32, error: &str) -> Result<u64, String> {
    let text = text.trim_start_matches(|c: char| c.is_ascii_whitespace());
    let digits = text.strip_prefix(['-', '+']).unwrap_or(text);
    let (digits, radix) = match (radix, digits.as_bytes()) {
        (0, [b'0', b'x' | b'X', digit, ..]) if digit.is_ascii_hexdigit() => (&digits[2..], 16),
        (0, [b'0', ..]) => (digits, 8),
        (0, _) => (digits, 10),
        _ => (digits, radix),
    };
    let end = digits
        .find(|c: char| !c.is_digit(radix))
        .unwrap_or(digits.len());
    let n = u64::from_str_radix(&digits[..end], radix).map_err(|_| error.to_owned())?;
    Ok(if text.starts_with('-') {
        n.wrapping_neg()
    } else {
        n
    })
}

fn help(program: &str) {
    println!(
        "Usage: {program} <subcommand> [options]

Taito F3 recompiled runtime tool and regression harness.

Subcommands:
  gameplay       Deterministic strict-native seeded gameplay regression harness
  motion         Strict-native seeded temporal GPU motion proof
  sprite-check   Sprite emit-unit and behaviour verification against native code
  mcp            Model Context Protocol server (stdio) over one live Machine
Run '{program} <subcommand> --help' for details on each subcommand."
    );
}

pub(super) fn run(argv: &[String], host: &FrontendHost) -> i32 {
    let program = argv.first().map_or("f3rt-tool", String::as_str);
    let [_, command, args @ ..] = argv else {
        help(program);
        return 1;
    };
    let result = match command.as_str() {
        "help" | "--help" | "-h" => {
            help(program);
            return 0;
        }
        "gameplay" => gameplay::run(args, host),
        "sprite-check" => sprite_check::run(args, host),
        "mcp" => mcp::run(args, host),
        #[cfg(feature = "gpu")]
        "motion" => return f3rt_frontend::motion::cmd_motion(args, host),
        #[cfg(not(feature = "gpu"))]
        "motion" => {
            eprintln!("motion needs a build with F3RT_SDL=ON and F3RT_GPU=ON");
            return 2;
        }
        #[cfg(feature = "rom-tests")]
        "rom-test" => {
            if host.default_rom_dir().is_empty() {
                eprintln!("SKIP: set F3_ROM_DIR to run ROM-backed tests");
                return 0;
            }
            match args.first().map(String::as_str) {
                Some("sprite-groups") => sprite_check::rom_group_coverage(host),
                Some("sprite-motion") => sprite_check::rom_motion_group_pairing(host),
                Some("oracle") => rom_oracle::run(host),
                Some(case) => rom_video::run(host, case),
                None => Err("A ROM test name is required".into()),
            }
            .map(|()| 0)
        }
        _ => {
            eprintln!("Unknown subcommand: {command}\n");
            help(program);
            return 1;
        }
    };
    result.unwrap_or_else(|error| {
        let (prefix, status, code) = match command.as_str() {
            "gameplay" => ("REGRESSION ERROR", Some("FAILURE"), 1),
            "sprite-check" => ("sprite-check error", Some("ERROR"), 2),
            _ => (command.as_str(), None, 1),
        };
        eprintln!("{prefix}: {error}");
        if let Some(status) = status
            && args.iter().any(|arg| arg == "--json")
        {
            println!("{}", serde_json::json!({"status": status, "error": error}));
        }
        code
    })
}

fn open_machine(
    host: &FrontendHost,
    rom_dir: &Path,
    set: &str,
    game_video: bool,
) -> Result<Machine, String> {
    let mut machine = host.registered_machine(rom_dir, set)?;
    if game_video {
        let video = machine.roms.video;
        let stages = RenderEnhancements::new(f3rt_sprites::config::game_frame_counter());
        machine.install_game_video(video, Some(Box::new(stages)));
    } else {
        install_scanout(&mut machine);
    }
    Ok(machine)
}

fn install_scanout(machine: &mut Machine) {
    let mut fdp = f3rt_fdp::Video::new(machine.roms.video);
    machine.inspect_scanout = Some(Box::new(
        move |assets, palette, graphics, control, pixels| {
            fdp.render_frame(assets, palette, graphics, control, pixels);
        },
    ));
}

#[cfg(test)]
fn test_machine() -> Box<Machine> {
    Box::new(f3rt_input::fixture::machine())
}
