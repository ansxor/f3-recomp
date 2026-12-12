//! The structured analysis API behind the `--json` flags and the `f3recomp mcp` tools. A session
//! caches loaded games, discovery results, profiles and analyses, so repeated queries against one
//! game are cheap.

use std::collections::HashMap;
use std::fs;
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use serde_json::{Value, json};

use crate::analyse::inspect::{self, Analysis, Line};
use crate::analyse::sprite::trace;
use crate::base::ccr::Ccr;
use crate::base::error::{Error, Result};
use crate::base::image::Image;
use crate::base::pc::Pc;
use crate::config::game::Game;
use crate::config::profile::Profile;
use crate::config::rom_manifest::{Region, RomManifest};
use crate::discover::discovery;
use crate::discover::program::Program;
use crate::discover::selection::ProfileSel;
use crate::emit::report::{self, Irq, Lowered};
use crate::fail;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProfileSource {
    Tiers(String),
    Slim(String),
}

impl ProfileSource {
    fn path(&self) -> &str {
        match self {
            ProfileSource::Tiers(path) | ProfileSource::Slim(path) => path,
        }
    }
}

/// Where instruction bytes come from: a ROM region of a game, or literal bytes placed at the
/// requested PC. Sound listings use the sound CPU's 0xc00000 address space, and a PC below the
/// region size is taken as an offset.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    Region {
        config: String,
        rom_dir: String,
        region: String,
    },
    Bytes(Vec<u8>),
}

struct LoadedGame {
    loaded: Game,
    program: Option<Arc<Program>>,
    images: Vec<(Region, Image)>,
    analyses: HashMap<String, Arc<Analysis>>,
    coverage: Option<Vec<(String, u64)>>,
    irq: Option<Irq>,
}

#[derive(Default)]
pub struct Session {
    games: HashMap<(String, String), LoadedGame>,
    profiles: HashMap<(String, u128), Arc<Profile>>,
}

const SOUND_BASE: u32 = 0xc00000;

fn stamp(path: &str) -> u128 {
    fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |elapsed| elapsed.as_nanos())
}

impl Session {
    pub fn new() -> Session {
        Session::default()
    }

    /// Drop cached state for one game, or everything when no game is given.
    pub fn close(&mut self, game: Option<(&str, &str)>) {
        match game {
            Some((config, rom_dir)) => {
                self.games
                    .remove(&(config.to_string(), rom_dir.to_string()));
            }
            None => {
                self.games.clear();
                self.profiles.clear();
            }
        }
    }

    fn game(&mut self, config: &str, rom_dir: &str) -> Result<&mut LoadedGame> {
        let key = (config.to_string(), rom_dir.to_string());
        if !self.games.contains_key(&key) {
            let loaded = Game::load(config, rom_dir)?;
            RomManifest::of_configs(std::slice::from_ref(&loaded.config))?;
            self.games.insert(
                key.clone(),
                LoadedGame {
                    loaded,
                    program: None,
                    images: Vec::new(),
                    analyses: HashMap::new(),
                    coverage: None,
                    irq: None,
                },
            );
        }
        Ok(self.games.get_mut(&key).expect("game inserted above"))
    }

    fn program(&mut self, config: &str, rom_dir: &str) -> Result<Arc<Program>> {
        let game = self.game(config, rom_dir)?;
        if let Some(program) = &game.program {
            return Ok(Arc::clone(program));
        }
        let program = Arc::new(discovery::discover(game.loaded.clone())?);
        game.program = Some(Arc::clone(&program));
        Ok(program)
    }

    fn image_of(&mut self, config: &str, rom_dir: &str, region: Region) -> Result<Image> {
        let game = self.game(config, rom_dir)?;
        if let Some((_, image)) = game.images.iter().find(|(known, _)| *known == region) {
            return Ok(image.clone());
        }
        let image = match region {
            Region::Rom => game.loaded.rom.clone(),
            region => RomManifest::of_configs(std::slice::from_ref(&game.loaded.config))?
                .load_region(&game.loaded.config.game.id, region, rom_dir)?,
        };
        game.images.push((region, image.clone()));
        Ok(image)
    }

    pub fn image(&mut self, config: &str, rom_dir: &str, region: &str) -> Result<Image> {
        let region = inspect::region_of_name(region)?;
        self.image_of(config, rom_dir, region)
    }

    pub fn rom_read(
        &mut self,
        config: &str,
        rom_dir: &str,
        region: &str,
        addr: i64,
        len: i64,
    ) -> Result<Value> {
        let image = self.image(config, rom_dir, region)?;
        inspect::rom_read(region, &image, addr, len)
    }

    /// The image to decode and the PC inside it.
    fn decode_image(&mut self, source: &Source, pc: Pc) -> Result<(Image, Pc)> {
        match source {
            Source::Bytes(bytes) => Ok((Image::new(pc, bytes.as_slice()), pc)),
            Source::Region {
                config,
                rom_dir,
                region,
            } => {
                let kind = inspect::region_of_name(region)?;
                if kind != Region::Rom && kind != Region::Sound {
                    fail!("only the rom and sound regions hold 68k code");
                }
                let image = self.image_of(config, rom_dir, kind)?;
                if kind == Region::Sound {
                    let pc = if (pc as usize) < image.len() {
                        pc + SOUND_BASE
                    } else {
                        pc
                    };
                    Ok((
                        Image {
                            base: SOUND_BASE,
                            bytes: image.bytes,
                        },
                        pc,
                    ))
                } else {
                    Ok((image, pc))
                }
            }
        }
    }

    pub fn disassemble(
        &mut self,
        source: &Source,
        pc: Pc,
        count: Option<i64>,
        stop: Option<i64>,
    ) -> Result<Vec<Line>> {
        let (image, pc) = self.decode_image(source, pc)?;
        inspect::disassemble(&image, pc, count, stop)
    }

    pub fn lower(
        &mut self,
        source: &Source,
        pc: Pc,
        count: i64,
        live_out: Ccr,
    ) -> Result<Vec<Lowered>> {
        let (image, pc) = self.decode_image(source, pc)?;
        report::lower(&image, pc, count, live_out)
    }

    fn profile_file(&mut self, source: &ProfileSource) -> Result<Arc<Profile>> {
        let path = source.path();
        let key = (path.to_string(), stamp(path));
        if let Some(profile) = self.profiles.get(&key) {
            return Ok(Arc::clone(profile));
        }
        let profile = Arc::new(Profile::load(path)?);
        self.profiles.insert(key, Arc::clone(&profile));
        Ok(profile)
    }

    fn analysis(
        &mut self,
        config: &str,
        rom_dir: &str,
        profile: Option<&ProfileSource>,
        a5: Option<i64>,
    ) -> Result<Arc<Analysis>> {
        let key = format!(
            "{}|{}",
            profile.map_or(String::new(), |source| format!(
                "{}@{}",
                source.path(),
                stamp(source.path())
            )),
            a5.map_or(String::new(), |value| value.to_string())
        );
        if let Some(analysis) = self.game(config, rom_dir)?.analyses.get(&key) {
            return Ok(Arc::clone(analysis));
        }
        let program = self.program(config, rom_dir)?;
        let profile = profile
            .map(|source| self.profile_file(source))
            .transpose()?;
        let analysis = Arc::new(Analysis::of_program(profile, a5, program)?);
        self.game(config, rom_dir)?
            .analyses
            .insert(key, Arc::clone(&analysis));
        Ok(analysis)
    }

    pub fn inspect(
        &mut self,
        config: &str,
        rom_dir: &str,
        profile: Option<&ProfileSource>,
        a5: Option<i64>,
        routines: Option<bool>,
    ) -> Result<Value> {
        let analysis = self.analysis(config, rom_dir, profile, a5)?;
        Ok(analysis.inspect_json(routines.unwrap_or(true)))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn xref(
        &mut self,
        config: &str,
        rom_dir: &str,
        profile: Option<&ProfileSource>,
        a5: Option<i64>,
        role: Option<&str>,
        limit: Option<i64>,
        target: &str,
    ) -> Result<Value> {
        self.analysis(config, rom_dir, profile, a5)?
            .xref_json(role, limit, target)
    }

    pub fn flow(
        &mut self,
        config: &str,
        rom_dir: &str,
        profile: Option<&ProfileSource>,
        depth: Option<i64>,
        target: &str,
    ) -> Result<Value> {
        self.analysis(config, rom_dir, profile, None)?
            .flow_json(depth, target)
    }

    /// The unsupported-instruction counts and the game id.
    pub fn coverage(
        &mut self,
        config: &str,
        rom_dir: &str,
    ) -> Result<(Vec<(String, u64)>, String)> {
        let game = self.game(config, rom_dir)?;
        let counts = match &game.coverage {
            Some(counts) => counts.clone(),
            None => {
                let counts = report::coverage_counts(&game.loaded);
                game.coverage = Some(counts.clone());
                counts
            }
        };
        Ok((counts, game.loaded.config.game.id.clone()))
    }

    pub fn check_irq(&mut self, config: &str, rom_dir: &str) -> Result<Irq> {
        if let Some(irq) = &self.game(config, rom_dir)?.irq {
            return Ok(irq.clone());
        }
        let program = self.program(config, rom_dir)?;
        let irq = report::check_irq(&program)?;
        self.game(config, rom_dir)?.irq = Some(irq.clone());
        Ok(irq)
    }

    /// The decisions TSV and the game id.
    #[allow(clippy::too_many_arguments)]
    pub fn decisions(
        &mut self,
        config: &str,
        rom_dir: &str,
        profile: Option<&ProfileSource>,
        sprite_writers: Option<&str>,
        sprite_header: Option<&str>,
        sprite_stats: Option<&str>,
        sprite_only: bool,
    ) -> Result<(String, String)> {
        let program = self.program(config, rom_dir)?;
        let writers = match sprite_writers {
            Some(path) => trace::load_writer_seeds(path)?,
            None => Vec::new(),
        };
        let loaded = profile
            .map(|source| self.profile_file(source).map(|file| (source, file)))
            .transpose()?;
        let selection = loaded.as_ref().map(|(source, file)| match source {
            ProfileSource::Tiers(_) => ProfileSel::Tiers(file),
            ProfileSource::Slim(_) => ProfileSel::Slim(file),
        });
        let tsv = report::decisions_tsv(
            sprite_header,
            sprite_stats,
            &writers,
            selection,
            sprite_only,
            &program,
        )?;
        Ok((tsv, program.game.config.game.id.clone()))
    }

    /// Run one named call ([`METHODS`]) on a parameter object whose keys are the snake_case option
    /// names (`config`, `rom_dir`, `pc`, `target`, ...). Addresses are integers or hex strings.
    pub fn call(&mut self, method: &str, params: &Value) -> Result<Value> {
        match method {
            "rom_read" => {
                let (config, rom_dir) = game_params(params)?;
                let region = string_param(params, "region")?.unwrap_or("rom");
                let addr = number_param(params, "addr")?.unwrap_or(0);
                self.rom_read(
                    config,
                    rom_dir,
                    region,
                    addr,
                    required_number(params, "len")?,
                )
            }
            "disasm" => {
                let source = source_param(params)?;
                let pc = required_number(params, "pc")?;
                check_pc(pc)?;
                let a5 = number_param(params, "a5")?;
                let (count, stop) = (int_param(params, "count")?, number_param(params, "to")?);
                let count = if count.is_none() && stop.is_none() {
                    Some(16)
                } else {
                    count
                };
                let lines = self.disassemble(&source, pc as Pc, count, stop)?;
                Ok(inspect::disasm_json(a5, &lines))
            }
            "inspect" => {
                let (config, rom_dir) = game_params(params)?;
                self.inspect(
                    config,
                    rom_dir,
                    profile_param(params)?.as_ref(),
                    number_param(params, "a5")?,
                    bool_param(params, "routines")?,
                )
            }
            "xref" => {
                let (config, rom_dir) = game_params(params)?;
                self.xref(
                    config,
                    rom_dir,
                    profile_param(params)?.as_ref(),
                    number_param(params, "a5")?,
                    string_param(params, "role")?,
                    int_param(params, "limit")?,
                    required_string(params, "target")?,
                )
            }
            "flow" => {
                let (config, rom_dir) = game_params(params)?;
                self.flow(
                    config,
                    rom_dir,
                    profile_param(params)?.as_ref(),
                    int_param(params, "depth")?,
                    required_string(params, "target")?,
                )
            }
            "coverage" => {
                let (config, rom_dir) = game_params(params)?;
                let (counts, game) = self.coverage(config, rom_dir)?;
                Ok(report::coverage_json(&game, &counts))
            }
            "check_irq" => {
                let (config, rom_dir) = game_params(params)?;
                Ok(report::check_irq_json(&self.check_irq(config, rom_dir)?))
            }
            "decisions" => {
                let (config, rom_dir) = game_params(params)?;
                let sprite_only = bool_param(params, "sprite_only")?.unwrap_or(false);
                let (tsv, game) = self.decisions(
                    config,
                    rom_dir,
                    profile_param(params)?.as_ref(),
                    string_param(params, "sprite_writers")?,
                    None,
                    None,
                    sprite_only,
                )?;
                report::decisions_json(&game, sprite_only, &tsv)
            }
            "lower" => {
                let source = source_param(params)?;
                let pc = required_number(params, "pc")?;
                check_pc(pc)?;
                let count = int_param(params, "count")?.unwrap_or(1);
                if count < 1 {
                    fail!("count must be positive");
                }
                let live_out =
                    report::parse_live_out(string_param(params, "live_out")?.unwrap_or("XNZVC"))?;
                let lowered = self.lower(&source, pc as Pc, count, live_out)?;
                Ok(report::lower_json(live_out, &lowered))
            }
            "profile_merge" => {
                let inputs = match params.get("inputs") {
                    Some(Value::Array(items)) => items
                        .iter()
                        .map(|item| match item {
                            Value::String(path) => Ok(path.clone()),
                            _ => Err(Error::msg("inputs must be strings")),
                        })
                        .collect::<Result<Vec<_>>>()?,
                    _ => return missing("inputs"),
                };
                profile_merge(required_string(params, "output")?, &inputs)
            }
            other => fail!("unknown method {other:?}"),
        }
    }
}

/// Merge profile files into `output`. Returns `{output, inputs, roms, ever_executed, cold_misses}`.
pub fn profile_merge(output: &str, inputs: &[String]) -> Result<Value> {
    let canonical = |path: &String| {
        fs::canonicalize(path).map_or_else(|_| path.clone(), |real| real.display().to_string())
    };
    let mut paths: Vec<String> = inputs.iter().map(canonical).collect();
    paths.sort();
    let total = paths.len();
    paths.dedup();
    if paths.len() != total {
        fail!("duplicate input paths would double-count one run");
    }
    let profiles = inputs
        .iter()
        .map(Profile::load)
        .collect::<Result<Vec<_>>>()?;
    let mut profiles = profiles.into_iter();
    let Some(first) = profiles.next() else {
        fail!("profile-merge needs at least one input")
    };
    let merged = profiles.try_fold(first, |merged, next| merged.merge(&next))?;
    merged.write(output)?;
    let stats = merged.stats();
    Ok(json!({
        "output": output,
        "inputs": inputs.len(),
        "roms": stats.identities,
        "ever_executed": stats.executed,
        "cold_misses": stats.cold_misses,
    }))
}

// ---- text forms ----

// Text views render the JSON documents, so both forms always agree.
fn list_of<'a>(json: &'a Value, key: &str) -> &'a [Value] {
    match json.get(key) {
        Some(Value::Array(items)) => items,
        _ => &[],
    }
}

fn int_of(json: &Value, key: &str) -> Option<i64> {
    json.get(key).and_then(Value::as_i64)
}

fn int_or_zero(json: &Value, key: &str) -> i64 {
    int_of(json, key).unwrap_or(0)
}

fn text_of<'a>(json: &'a Value, key: &str) -> &'a str {
    json.get(key).and_then(Value::as_str).unwrap_or("")
}

fn pc_text(value: Option<i64>) -> String {
    value.map_or_else(|| "-".to_string(), |value| format!("0x{value:06x}"))
}

fn hits_text(json: &Value) -> String {
    json.get("hits")
        .and_then(Value::as_i64)
        .map_or_else(|| "-".to_string(), |count| count.to_string())
}

pub fn inspect_text(json: &Value) -> String {
    let mut text = String::with_capacity(4096);
    let mut line = |row: String| {
        text.push_str(&row);
        text.push('\n');
    };
    line(format!("game\t{}", text_of(json, "game")));
    line(format!("rom_size\t{}", int_or_zero(json, "rom_size")));
    line(format!("rom_sha256\t{}", text_of(json, "rom_sha256")));
    line(format!("a5\t{}", pc_text(int_of(json, "a5"))));
    line(format!("routines\t{}", int_or_zero(json, "routine_count")));
    line(String::new());
    line("vector\tname\ttarget".to_string());
    for vector in list_of(json, "vectors") {
        line(format!(
            "{}\t{}\t{}",
            int_or_zero(vector, "number"),
            text_of(vector, "name"),
            pc_text(int_of(vector, "target"))
        ));
    }
    if json.get("routines").is_some() {
        line(String::new());
        line("entry\tkind\tinsns\tbytes\tcallers\tcallees\thits".to_string());
        for routine in list_of(json, "routines") {
            line(format!(
                "{}\t{}\t{}\t{}\t{}\t{}\t{}",
                pc_text(int_of(routine, "entry")),
                text_of(routine, "kind"),
                int_or_zero(routine, "instructions"),
                int_or_zero(routine, "bytes"),
                list_of(routine, "callers").len(),
                list_of(routine, "callees").len(),
                hits_text(routine)
            ));
        }
    }
    line(String::new());
    line("ram_code\tentry\tlength\tinstructions".to_string());
    for ram in list_of(json, "ram_code") {
        line(format!(
            "{}\t{}\t{}\t{}",
            pc_text(int_of(ram, "destination")),
            pc_text(int_of(ram, "entry")),
            int_or_zero(ram, "length"),
            int_or_zero(ram, "instructions")
        ));
    }
    line(String::new());
    line("unresolved\troutine\ttext".to_string());
    for site in list_of(json, "unresolved_indirect_sites") {
        line(format!(
            "{}\t{}\t{}",
            pc_text(int_of(site, "pc")),
            pc_text(int_of(site, "routine")),
            text_of(site, "text")
        ));
    }
    text
}

pub fn xref_text(json: &Value) -> String {
    let mut text = String::from("pc\troutine\trole\ttarget\thits\ttext\n");
    for row in list_of(json, "refs") {
        text.push_str(&format!(
            "{}\t{}\t{}\t{}\t{}\t{}\n",
            pc_text(int_of(row, "pc")),
            pc_text(int_of(row, "routine")),
            text_of(row, "role"),
            pc_text(int_of(row, "target")),
            hits_text(row),
            text_of(row, "text")
        ));
    }
    if let (Some(Value::Bool(true)), Some(total)) = (json.get("truncated"), int_of(json, "total")) {
        text.push_str(&format!("# {total} references in total\n"));
    }
    text
}

pub fn flow_text(json: &Value) -> String {
    fn line(text: &mut String, indent: usize, row: String) {
        text.push_str(&" ".repeat(indent));
        text.push_str(&row);
        text.push('\n');
    }
    fn tree(text: &mut String, indent: usize, edge: &Value) {
        let repeated = if edge.get("repeated") == Some(&Value::Bool(true)) {
            " (repeated)"
        } else {
            ""
        };
        line(
            text,
            indent,
            format!(
                "{} {} at {}{repeated}",
                pc_text(int_of(edge, "routine")),
                text_of(edge, "kind"),
                pc_text(int_of(edge, "site"))
            ),
        );
        for child in list_of(edge, "children") {
            tree(text, indent + 2, child);
        }
    }
    let mut text = String::with_capacity(1024);
    line(
        &mut text,
        0,
        format!(
            "target {} entry {} kind {}",
            text_of(json, "target"),
            pc_text(int_of(json, "entry")),
            text_of(json, "kind")
        ),
    );
    line(&mut text, 0, "callers".to_string());
    for edge in list_of(json, "callers") {
        line(
            &mut text,
            2,
            format!(
                "{} {} at {}",
                pc_text(int_of(edge, "routine")),
                text_of(edge, "kind"),
                pc_text(int_of(edge, "site"))
            ),
        );
    }
    line(&mut text, 0, "callees".to_string());
    for edge in list_of(json, "callees") {
        tree(&mut text, 2, edge);
    }
    line(&mut text, 0, "unresolved".to_string());
    for site in list_of(json, "unresolved") {
        line(
            &mut text,
            2,
            format!(
                "{} in {} {}",
                pc_text(int_of(site, "pc")),
                pc_text(int_of(site, "routine")),
                text_of(site, "text")
            ),
        );
    }
    text
}

// ---- named calls (the MCP tools of `f3recomp mcp`) ----

/// The static analysis tools served by `f3recomp mcp`, by name.
pub const METHODS: &[&str] = &[
    "rom_read",
    "disasm",
    "inspect",
    "xref",
    "flow",
    "coverage",
    "check_irq",
    "decisions",
    "lower",
    "profile_merge",
];

fn missing<T>(key: &str) -> Result<T> {
    fail!("missing parameter {key:?}")
}

fn present<'a>(params: &'a Value, key: &str) -> Option<&'a Value> {
    match params.get(key) {
        None | Some(Value::Null) => None,
        other => other,
    }
}

fn string_param<'a>(params: &'a Value, key: &str) -> Result<Option<&'a str>> {
    match present(params, key) {
        None => Ok(None),
        Some(Value::String(text)) => Ok(Some(text)),
        Some(_) => fail!("parameter {key:?} must be a string"),
    }
}

fn required_string<'a>(params: &'a Value, key: &str) -> Result<&'a str> {
    match string_param(params, key)? {
        Some(text) => Ok(text),
        None => missing(key),
    }
}

/// Addresses may be integers or hex strings.
fn number_param(params: &Value, key: &str) -> Result<Option<i64>> {
    match present(params, key) {
        None => Ok(None),
        Some(Value::String(text)) => Ok(Some(inspect::parse_address(text)?.into())),
        Some(Value::Number(number)) if number.as_i64().is_some() => Ok(number.as_i64()),
        Some(_) => fail!("parameter {key:?} must be an integer or hex string"),
    }
}

fn required_number(params: &Value, key: &str) -> Result<i64> {
    match number_param(params, key)? {
        Some(value) => Ok(value),
        None => missing(key),
    }
}

fn int_param(params: &Value, key: &str) -> Result<Option<i64>> {
    match present(params, key) {
        None => Ok(None),
        Some(Value::Number(number)) if number.as_i64().is_some() => Ok(number.as_i64()),
        Some(_) => fail!("parameter {key:?} must be an integer"),
    }
}

fn bool_param(params: &Value, key: &str) -> Result<Option<bool>> {
    match present(params, key) {
        None => Ok(None),
        Some(Value::Bool(value)) => Ok(Some(*value)),
        Some(_) => fail!("parameter {key:?} must be a boolean"),
    }
}

fn profile_param(params: &Value) -> Result<Option<ProfileSource>> {
    match (
        string_param(params, "profile_tiers")?,
        string_param(params, "profile_slim")?,
    ) {
        (None, None) => Ok(None),
        (Some(path), None) => Ok(Some(ProfileSource::Tiers(path.to_string()))),
        (None, Some(path)) => Ok(Some(ProfileSource::Slim(path.to_string()))),
        (Some(_), Some(_)) => fail!("profile_tiers and profile_slim are mutually exclusive"),
    }
}

fn game_params(params: &Value) -> Result<(&str, &str)> {
    Ok((
        required_string(params, "config")?,
        required_string(params, "rom_dir")?,
    ))
}

fn source_param(params: &Value) -> Result<Source> {
    match (
        string_param(params, "hex")?,
        string_param(params, "config")?,
    ) {
        (Some(hex), None) => Ok(Source::Bytes(report::parse_hex(hex)?)),
        (None, Some(config)) => Ok(Source::Region {
            config: config.to_string(),
            rom_dir: required_string(params, "rom_dir")?.to_string(),
            region: string_param(params, "region")?.unwrap_or("rom").to_string(),
        }),
        (Some(_), Some(_)) => fail!("pass either hex or config and rom_dir"),
        (None, None) => fail!("pass hex, or config and rom_dir"),
    }
}

fn check_pc(pc: i64) -> Result<()> {
    if !(0..=0xffff_ffff).contains(&pc) || pc & 1 != 0 {
        fail!("pc must be an even 32-bit address");
    }
    Ok(())
}

/// The message to show for an error returned by [`Session::call`].
pub fn describe_error(error: &Error) -> String {
    error.to_string()
}
