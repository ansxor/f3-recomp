use std::io::Write;
use std::process::ExitCode;

use f3recomp::config::Config;
use f3recomp::config::rom_manifest::{Region, RomManifest};

fn dump(config_path: &str, rom_dir: &str) -> f3recomp::Result<Vec<u8>> {
    let configs = [Config::load(config_path)?];
    let image = RomManifest::of_configs(&configs)?.load_region(
        &configs[0].game.id,
        Region::Rom,
        rom_dir,
    )?;
    Ok(image.bytes.to_vec())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    let [_, config_path, rom_dir] = &args[..] else {
        eprintln!("usage: dump_main_image CONFIG ROM_DIR");
        return ExitCode::from(2);
    };
    match dump(config_path, rom_dir) {
        Ok(bytes) => match std::io::stdout().write_all(&bytes) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("{error}");
                ExitCode::FAILURE
            }
        },
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
