//! `f3recomp`: the Taito F3 68EC020 static recompiler command line and MCP server.

#[macro_use]
mod tool_support;
mod mcp_command;
mod runtime_bridge;
mod static_tools;

use clap::{Args, Parser, Subcommand, ValueEnum};
use f3recomp::analyse::enhancements;
use f3recomp::analyse::liveness::FlagMode;
use f3recomp::analyse::sprite::trace as sprite_trace;
use f3recomp::api::{self, ProfileSource, Source};
use f3recomp::base::json::{self, Json};
use f3recomp::base::output;
use f3recomp::config::Config;
use f3recomp::config::emit_units::EmitUnits;
use f3recomp::config::game::Game;
use f3recomp::config::profile::Profile;
use f3recomp::config::rom_manifest::RomManifest;
use f3recomp::discover::discovery;
use f3recomp::discover::selection::ProfileSel;
use f3recomp::emit::analysis::Analysis;
use f3recomp::emit::layout::Layout;
use f3recomp::emit::report;
use f3recomp::emit::{program_c, summary};
use f3recomp::{Error, Result, inspect};
use std::io::Write;
use std::path::Path;
use std::process::ExitCode;

// ---- value parsers ----

/// OCaml's `int_of_string`: decimal, or `0x`, `0o`, `0b` prefixed, with an optional sign and `_` separators.
fn parse_int(text: &str) -> std::result::Result<i64, String> {
    let invalid = || format!("invalid value '{text}', expected an integer");
    let (negative, rest) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    let lower = rest.to_ascii_lowercase();
    let (radix, digits) = [("0x", 16), ("0o", 8), ("0b", 2), ("0u", 10)]
        .iter()
        .find_map(|(prefix, radix)| lower.strip_prefix(prefix).map(|digits| (*radix, digits)))
        .unwrap_or((10, lower.as_str()));
    if digits.is_empty() || digits.starts_with('_') {
        return Err(invalid());
    }
    let digits: String = digits.chars().filter(|c| *c != '_').collect();
    let magnitude = i128::from_str_radix(&digits, radix).map_err(|_| invalid())?;
    i64::try_from(if negative { -magnitude } else { magnitude }).map_err(|_| invalid())
}

/// Hexadecimal with an optional 0x or $ prefix.
fn parse_address(text: &str) -> std::result::Result<u32, String> {
    inspect::parse_address(text).map_err(|error| error.what)
}

// ---- shared arguments ----

#[derive(Args)]
struct GameArgs {
    #[arg(long, value_name = "FILE")]
    config: String,
    #[arg(long, value_name = "DIR")]
    rom_dir: String,
}

#[derive(Args)]
struct ProfileArgs {
    /// Attach hit counts from a block profile.
    #[arg(long, value_name = "FILE")]
    profile_tiers: Option<String>,
    /// Attach hit counts from a block profile (same as --profile-tiers).
    #[arg(long, value_name = "FILE")]
    profile_slim: Option<String>,
}

#[derive(Args)]
struct SourceArgs {
    #[arg(long, value_name = "FILE")]
    config: Option<String>,
    #[arg(long, value_name = "DIR")]
    rom_dir: Option<String>,
}

fn json_flag_help() -> &'static str {
    "Print JSON instead of text."
}

fn mutually_exclusive() -> Error {
    Error::msg("--profile-tiers and --profile-slim are mutually exclusive")
}

impl ProfileArgs {
    fn source(&self) -> Result<Option<ProfileSource>> {
        match (&self.profile_tiers, &self.profile_slim) {
            (None, None) => Ok(None),
            (Some(path), None) => Ok(Some(ProfileSource::Tiers(path.clone()))),
            (None, Some(path)) => Ok(Some(ProfileSource::Slim(path.clone()))),
            (Some(_), Some(_)) => Err(mutually_exclusive()),
        }
    }

    /// The loaded profile and whether it is the tiers or the slim kind.
    fn load(&self) -> Result<Option<(Profile, bool)>> {
        match (&self.profile_tiers, &self.profile_slim) {
            (None, None) => Ok(None),
            (Some(path), None) => Ok(Some((Profile::load(path)?, false))),
            (None, Some(path)) => Ok(Some((Profile::load(path)?, true))),
            (Some(_), Some(_)) => Err(mutually_exclusive()),
        }
    }
}

/// Where instruction bytes come from: literal `--hex` bytes, or a ROM region named by `--config`/`--rom-dir`.
fn source_of(hex: Option<&str>, from: &SourceArgs, region: &str) -> Result<Source> {
    match (hex, &from.config, &from.rom_dir) {
        (Some(hex), None, None) => Ok(Source::Bytes(report::parse_hex(hex)?)),
        (None, Some(config), Some(rom_dir)) => Ok(Source::Region {
            config: config.clone(),
            rom_dir: rom_dir.clone(),
            region: region.to_string(),
        }),
        (None, None, _) | (None, _, None) => {
            Err(Error::msg("pass --hex, or --config with --rom-dir"))
        }
        (Some(_), _, _) => Err(Error::msg("--hex cannot be combined with --config")),
    }
}

// ---- output ----

fn put(bytes: impl AsRef<[u8]>) {
    let mut stdout = std::io::stdout().lock();
    if stdout
        .write_all(bytes.as_ref())
        .and_then(|()| stdout.flush())
        .is_err()
    {
        // A closed pipe: the reader has all it wants.
        std::process::exit(0);
    }
}

fn put_json(value: &Json) {
    put(format!("{}\n", json::to_string(value)));
}

// ---- commands ----

#[derive(Parser)]
#[command(name = "f3recomp")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Generate the C header for sprite emit units.
    SpriteUnits {
        #[arg(long, value_name = "FILE")]
        config: String,
        #[arg(long, value_name = "DIR")]
        output_dir: String,
    },
    /// Generate the Rust enhancement table.
    Enhancements {
        #[arg(long, value_name = "FILE")]
        config: String,
        #[arg(long, value_name = "DIR")]
        output_dir: String,
        /// Read sprite groups from a generated sprite_groups.json instead of the empty default.
        #[arg(long, value_name = "FILE")]
        groups_json: Option<String>,
    },
    /// Generate the native Rust sprite table from sprite_groups.json.
    SpriteGroups {
        #[arg(long, value_name = "FILE")]
        json: String,
        #[arg(long, value_name = "PATH")]
        rust_output: String,
    },
    CheckGame {
        #[arg(value_name = "CONFIG")]
        config: String,
        #[arg(value_name = "GAME")]
        game: String,
    },
    CompileRoms {
        /// Read CONFIG followed by any additional config paths.
        #[arg(long, value_name = "CONFIG", required = true, num_args = 1..)]
        configs: Vec<String>,
        #[arg(value_name = "CONFIG")]
        more_configs: Vec<String>,
        #[arg(long, value_name = "PATH")]
        rust_output: String,
    },
    /// Dump discovery, selection and sprite decisions.
    Decisions {
        #[command(flatten)]
        game: GameArgs,
        #[command(flatten)]
        profile: ProfileArgs,
        /// Load additional sprite writer PCs and optional lanes.
        #[arg(long, value_name = "JSON")]
        sprite_writers: Option<String>,
        /// Print only sprite decision rows.
        #[arg(long)]
        sprite_only: bool,
        /// Write the generated sprite_groups.rs to PATH.
        #[arg(long, value_name = "PATH")]
        sprite_rust_output: Option<String>,
        /// Write sprite trace counters as key/value TSV.
        #[arg(long, value_name = "PATH")]
        sprite_stats: Option<String>,
        #[arg(long, help = json_flag_help())]
        json: bool,
    },
    /// Report the flag observations of each ROM interrupt handler.
    CheckIrq {
        #[command(flatten)]
        game: GameArgs,
        #[arg(long, help = json_flag_help())]
        json: bool,
    },
    /// Decode instructions and print their C statements.
    Lower {
        #[arg(long, value_name = "ADDRESS", value_parser = parse_int, allow_negative_numbers = true)]
        pc: i64,
        /// Instruction bytes. Alternatively read them from a ROM with --config and --rom-dir.
        #[arg(long, value_name = "BYTES")]
        hex: Option<String>,
        #[command(flatten)]
        from: SourceArgs,
        /// ROM region to read with --config: rom or sound.
        #[arg(long, value_name = "REGION", default_value = "rom")]
        region: String,
        #[arg(long, value_name = "N", default_value = "1", value_parser = parse_int, allow_negative_numbers = true)]
        count: i64,
        /// Live flags at each instruction exit, as a subset of XNZVC or none.
        #[arg(long, value_name = "FLAGS", default_value = "XNZVC")]
        live_out: String,
        #[arg(long, help = json_flag_help())]
        json: bool,
    },
    /// Count decoded ROM instructions the semantics cannot describe yet.
    Coverage {
        #[command(flatten)]
        game: GameArgs,
        #[arg(long, help = json_flag_help())]
        json: bool,
    },
    /// Generate the native main CPU program.
    Emit(EmitArgs),
    /// Read bytes from an assembled ROM region.
    RomRead {
        #[command(flatten)]
        game: GameArgs,
        /// One of rom, sound, sprites, sprites_hi, tiles, tiles_hi, samples, eeprom.
        #[arg(long, value_name = "REGION")]
        region: String,
        /// Hexadecimal byte offset inside the region.
        #[arg(long, value_name = "ADDRESS", default_value = "0", value_parser = parse_address)]
        addr: u32,
        /// Number of bytes.
        #[arg(long, value_name = "N", value_parser = parse_int, allow_negative_numbers = true)]
        len: i64,
        /// json (default), hex or raw.
        #[arg(long, value_name = "FORMAT", value_enum, default_value = "json")]
        format: ReadFormat,
    },
    /// List decoded instructions in Motorola syntax.
    Disasm {
        #[arg(long, value_name = "ADDRESS", value_parser = parse_address)]
        pc: u32,
        /// Decode these bytes placed at --pc instead of reading a ROM.
        #[arg(long, value_name = "BYTES")]
        hex: Option<String>,
        #[command(flatten)]
        from: SourceArgs,
        /// rom or sound. Sound PCs are in the 0xc00000 address space.
        #[arg(long, value_name = "REGION", default_value = "rom")]
        region: String,
        /// Instructions to list (default 16).
        #[arg(long, value_name = "N", value_parser = parse_int, allow_negative_numbers = true)]
        count: Option<i64>,
        /// List instructions starting below this address.
        #[arg(long = "to", value_name = "ADDRESS", value_parser = parse_address)]
        stop: Option<u32>,
        /// Small-data base register value. Inferred from the ROM when omitted.
        #[arg(long, value_name = "ADDRESS", value_parser = parse_address)]
        a5: Option<u32>,
        #[arg(long, help = json_flag_help())]
        json: bool,
    },
    /// Summarise vectors, routines, RAM code and unresolved computed jumps.
    Inspect {
        #[command(flatten)]
        game: GameArgs,
        #[command(flatten)]
        profile: ProfileArgs,
        /// Small-data base register value. Inferred from the ROM when omitted.
        #[arg(long, value_name = "ADDRESS", value_parser = parse_address)]
        a5: Option<u32>,
        /// Omit the routine list.
        #[arg(long)]
        summary: bool,
        #[arg(long, help = json_flag_help())]
        json: bool,
    },
    /// List the instructions that touch an address, range or region.
    Xref {
        #[command(flatten)]
        game: GameArgs,
        #[command(flatten)]
        profile: ProfileArgs,
        /// Small-data base register value. Inferred from the ROM when omitted.
        #[arg(long, value_name = "ADDRESS", value_parser = parse_address)]
        a5: Option<u32>,
        /// A hex address, a5+OFFSET or a5-OFFSET, a hex range START-END, or a named F3 region such as ram,
        /// palette, sprites, pf0, text, shared.
        #[arg(long, value_name = "TARGET")]
        target: String,
        /// all, read, write (includes rmw), rmw, call, branch or lea.
        #[arg(long, value_name = "ROLE", default_value = "all")]
        role: String,
        /// Most references to list.
        #[arg(long, value_name = "N", default_value = "500", value_parser = parse_int, allow_negative_numbers = true)]
        limit: i64,
        #[arg(long, help = json_flag_help())]
        json: bool,
    },
    /// Show the callers and callees of a routine.
    Flow {
        #[command(flatten)]
        game: GameArgs,
        #[command(flatten)]
        profile: ProfileArgs,
        /// A hex PC, a vector name such as reset or irq2, or ?dispatch.
        #[arg(long, value_name = "TARGET")]
        target: String,
        /// Callee tree depth.
        #[arg(long, value_name = "N", default_value = "2", value_parser = parse_int, allow_negative_numbers = true)]
        depth: i64,
        #[arg(long, help = json_flag_help())]
        json: bool,
    },
    /// Sum block profiles, saturating at the uint64 maximum.
    ProfileMerge {
        #[arg(long, value_name = "PATH")]
        output: String,
        #[arg(value_name = "INPUT", required = true)]
        inputs: Vec<String>,
        #[arg(long, help = json_flag_help())]
        json: bool,
    },
    /// Serve static analysis and live runtime sessions over the Model Context Protocol (stdio).
    ///
    /// Static tools (rom_read, disasm, inspect, xref, flow, coverage, check_irq, decisions, lower,
    /// profile_merge) run in this process. session_open spawns build/<game>/f3rt-tool mcp and registers its
    /// tools as rt_<name>, sending notifications/tools/list_changed; session_close removes them. A rebuilt
    /// f3rt-tool makes rt_* calls fail until the session is reopened.
    Mcp {
        /// Repository root: games/<game>/config.toml, roms/<game>, profiles/ and build/<game>/f3rt-tool
        /// resolve under it (default: the current directory).
        #[arg(long, value_name = "DIR")]
        root: Option<String>,
        /// Discover build/<game>/f3rt-tool's tools at startup and list them as rt_<name> from the start,
        /// before any session_open.
        #[arg(long, value_name = "GAME")]
        game: Option<String>,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum ReadFormat {
    Json,
    Hex,
    Raw,
}

#[derive(Clone, Copy, ValueEnum)]
enum FlagsArg {
    Lazy,
    Eager,
}

#[derive(Args)]
struct EmitArgs {
    #[arg(long)]
    config: String,
    #[arg(long)]
    rom_dir: String,
    #[arg(long)]
    output: String,
    #[arg(long)]
    config_output_dir: Option<String>,
    #[command(flatten)]
    profile: ProfileArgs,
    #[arg(long)]
    sprite_writers: Option<String>,
    #[arg(long)]
    parity_from: Option<String>,
    #[arg(long, value_enum, default_value = "lazy")]
    flags: FlagsArg,
    #[arg(long, default_value = "32", value_parser = parse_int, allow_negative_numbers = true)]
    max_block_instructions: i64,
    /// Temporarily warn about unknown interrupt handlers.
    #[arg(long)]
    allow_unproven_irq: bool,
}

fn run_emit(args: EmitArgs) -> Result<()> {
    if args.max_block_instructions < 1 {
        return Err(Error::msg("--max-block-instructions must be positive"));
    }
    let flags = match args.flags {
        FlagsArg::Lazy => FlagMode::Lazy,
        FlagsArg::Eager => FlagMode::Eager,
    };
    if args.parity_from.is_some() && matches!(flags, FlagMode::Eager) {
        return Err(Error::msg(
            "--parity-from and --flags eager are mutually exclusive",
        ));
    }
    let profile = args.profile.load()?;
    let selection_profile = profile.as_ref().map(|(profile, slim)| {
        if *slim {
            ProfileSel::Slim(profile)
        } else {
            ProfileSel::Tiers(profile)
        }
    });
    let writers = match &args.sprite_writers {
        Some(path) => sprite_trace::load_writer_seeds(path)?,
        None => Vec::new(),
    };
    let program = discovery::discover(Game::load(&args.config, &args.rom_dir)?)?;
    let selection = program.select(selection_profile)?;
    let analysis = Analysis::run(
        &selection,
        args.parity_from.as_deref().map(Path::new),
        args.allow_unproven_irq,
        &writers,
    )?;
    let lowered = analysis.lower(flags)?;
    let max_block = u32::try_from(args.max_block_instructions)
        .map_err(|_| Error::msg("--max-block-instructions is too large"))?;
    let layout = Layout::make(max_block, &selection, &analysis.idle, lowered);
    let mut sources = analysis.sources(&layout)?;
    let groups = &analysis.groups;
    let generated = enhancements::of_config(selection.config(), groups)?.render();
    let summary = summary::of_layout(&layout, &analysis);
    sources.push((
        "sprite_groups.rs".to_string(),
        groups.render_rs().into_bytes(),
    ));
    sources.push((
        "sprite_groups.json".to_string(),
        groups.render_json().into_bytes(),
    ));
    program_c::write(Path::new(&args.output), &sources)?;
    output::write(
        args.config_output_dir.as_deref().unwrap_or(&args.output),
        &generated,
    )?;
    summary::print(&summary);
    Ok(())
}

fn run(command: Command) -> Result<()> {
    match command {
        Command::SpriteUnits { config, output_dir } => {
            let files = EmitUnits::of_config(&Config::load(&config)?).render();
            output::write(output_dir, &files)
        }
        Command::Enhancements {
            config,
            output_dir,
            groups_json,
        } => {
            let config = Config::load(&config)?;
            let spec = match groups_json {
                Some(path) => {
                    let text = std::fs::read_to_string(&path)
                        .map_err(|error| Error::at(path.clone(), error.to_string()))?;
                    let groups = f3recomp::analyse::sprite::groups::groups_from_json(&text)
                        .map_err(|message| Error::at(path.clone(), message))?;
                    enhancements::of_config(&config, &groups)?
                }
                None => enhancements::default(&config),
            };
            output::write(output_dir, &spec.render())
        }
        Command::SpriteGroups { json, rust_output } => {
            let text = std::fs::read_to_string(&json)
                .map_err(|error| Error::at(json.clone(), error.to_string()))?;
            let rendered = f3recomp::analyse::sprite::groups::render_rs_from_json(&text)
                .map_err(|message| Error::at(json.clone(), message))?;
            output::write_file(rust_output, rendered)
        }
        Command::CheckGame { config, game } => Config::check_id(&config, &game),
        Command::CompileRoms {
            mut configs,
            more_configs,
            rust_output,
        } => {
            configs.extend(more_configs);
            let configs = Config::load_all(&configs)?;
            output::write_file(rust_output, RomManifest::of_configs(&configs)?.render())
        }
        Command::Decisions {
            game,
            profile,
            sprite_writers,
            sprite_only,
            sprite_rust_output,
            sprite_stats,
            json,
        } => {
            let mut session = api::Session::new();
            let (tsv, game) = session.decisions(
                &game.config,
                &game.rom_dir,
                profile.source()?.as_ref(),
                sprite_writers.as_deref(),
                sprite_rust_output.as_deref(),
                sprite_stats.as_deref(),
                sprite_only,
            )?;
            if json {
                put_json(&report::decisions_json(&game, sprite_only, &tsv)?);
            } else {
                put(tsv);
            }
            Ok(())
        }
        Command::CheckIrq { game, json } => {
            let irq = api::Session::new().check_irq(&game.config, &game.rom_dir)?;
            if json {
                put_json(&report::check_irq_json(&irq));
            } else {
                put(report::check_irq_text(&irq));
            }
            Ok(())
        }
        Command::Lower {
            pc,
            hex,
            from,
            region,
            count,
            live_out,
            json,
        } => {
            if !(0..=0xffff_ffff).contains(&pc) || pc % 2 != 0 {
                return Err(Error::msg("--pc must be an even 32-bit address"));
            }
            if count < 1 {
                return Err(Error::msg("--count must be positive"));
            }
            let live_out = report::parse_live_out(&live_out)?;
            let source = source_of(hex.as_deref(), &from, &region)?;
            let lowered = api::Session::new().lower(
                &source,
                u32::try_from(pc).unwrap_or(0),
                count,
                live_out,
            )?;
            if json {
                put_json(&report::lower_json(live_out, &lowered));
            } else {
                put(report::lower_text(count, &lowered)?);
            }
            Ok(())
        }
        Command::Coverage { game, json } => {
            let (counts, game) = api::Session::new().coverage(&game.config, &game.rom_dir)?;
            if json {
                put_json(&report::coverage_json(&game, &counts));
            } else {
                put(report::coverage_text(&counts));
            }
            Ok(())
        }
        Command::Emit(args) => run_emit(args),
        Command::RomRead {
            game,
            region,
            addr,
            len,
            format,
        } => {
            let mut session = api::Session::new();
            match format {
                ReadFormat::Json => put_json(&session.rom_read(
                    &game.config,
                    &game.rom_dir,
                    &region,
                    i64::from(addr),
                    len,
                )?),
                ReadFormat::Hex => {
                    let image = session.image(&game.config, &game.rom_dir, &region)?;
                    let bytes = inspect::read_bytes(&image, i64::from(addr), len)?;
                    put(format!("{}\n", inspect::hex_of_bytes(&bytes)));
                }
                ReadFormat::Raw => {
                    let image = session.image(&game.config, &game.rom_dir, &region)?;
                    put(inspect::read_bytes(&image, i64::from(addr), len)?);
                }
            }
            Ok(())
        }
        Command::Disasm {
            pc,
            hex,
            from,
            region,
            count,
            stop,
            a5,
            json,
        } => {
            if count.is_some() && stop.is_some() {
                return Err(Error::msg("--count and --to are exclusive"));
            }
            if count.is_some_and(|n| n < 1) {
                return Err(Error::msg("--count must be positive"));
            }
            if pc & 1 != 0 {
                return Err(Error::msg("--pc must be even"));
            }
            let source = source_of(hex.as_deref(), &from, &region)?;
            let count = match (count, stop) {
                (None, None) => Some(16),
                (count, _) => count,
            };
            let lines = api::Session::new().disassemble(&source, pc, count, stop.map(i64::from))?;
            if json {
                put_json(&inspect::disasm_json(a5.map(i64::from), &lines));
            } else {
                for line in &lines {
                    put(format!("{}\n", line.to_text()));
                }
            }
            Ok(())
        }
        Command::Inspect {
            game,
            profile,
            a5,
            summary,
            json,
        } => {
            let result = api::Session::new().inspect(
                &game.config,
                &game.rom_dir,
                profile.source()?.as_ref(),
                a5.map(i64::from),
                Some(!summary),
            )?;
            if json {
                put_json(&result);
            } else {
                put(api::inspect_text(&result));
            }
            Ok(())
        }
        Command::Xref {
            game,
            profile,
            a5,
            target,
            role,
            limit,
            json,
        } => {
            if limit < 0 {
                return Err(Error::msg("--limit must not be negative"));
            }
            let result = api::Session::new().xref(
                &game.config,
                &game.rom_dir,
                profile.source()?.as_ref(),
                a5.map(i64::from),
                Some(&role),
                Some(limit),
                &target,
            )?;
            if json {
                put_json(&result);
            } else {
                put(api::xref_text(&result));
            }
            Ok(())
        }
        Command::Flow {
            game,
            profile,
            target,
            depth,
            json,
        } => {
            let result = api::Session::new().flow(
                &game.config,
                &game.rom_dir,
                profile.source()?.as_ref(),
                Some(depth),
                &target,
            )?;
            if json {
                put_json(&result);
            } else {
                put(api::flow_text(&result));
            }
            Ok(())
        }
        Command::ProfileMerge {
            output,
            inputs,
            json,
        } => {
            let result = api::profile_merge(&output, &inputs)?;
            if json {
                put_json(&result);
            } else {
                put(format!("merged {} profiles into {output}\n", inputs.len()));
            }
            Ok(())
        }
        Command::Mcp { root, game } => {
            let root = match root {
                Some(root) => root,
                None => std::env::current_dir()?.to_string_lossy().into_owned(),
            };
            mcp_command::run(root, game)
        }
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli.command) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::from(1)
        }
    }
}
