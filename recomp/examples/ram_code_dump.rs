//! `cargo run -p f3recomp --example ram_code_dump CONFIG ROM_DIR`: print each decoded RAM routine's
//! payload and aligned entry lengths in the tab-separated form the OCaml RAM-code test emitted.

use std::fmt::Write as _;

use f3recomp::config::Game;
use f3recomp::discover::ram_code;
use f3recomp::m68k::decode::Decoded;

fn main() -> f3recomp::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [config_path, rom_dir] = args.as_slice() else {
        eprintln!("usage: ram_code_dump CONFIG ROM_DIR");
        std::process::exit(2);
    };
    let game = Game::load(config_path, rom_dir)?;
    let routines = ram_code::decode(&game.config.ram_code, &game.rom)?;
    ram_code::check(&game.config.ram_code, &game.rom, &routines)?;
    for routine in &routines {
        let mut payload = String::new();
        for byte in routine.payload.bytes.iter() {
            let _ = write!(payload, "{byte:02x}");
        }
        println!("payload\t{}\t{payload}", routine.destination);
        for (pc, decoded) in &routine.decoded {
            let length = match decoded {
                Decoded::Insn(insn) => insn.length,
                Decoded::Illegal(illegal) => illegal.length,
            };
            println!("entry\t{pc}\t{length}");
        }
    }
    Ok(())
}
