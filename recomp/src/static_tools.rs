//! The static analysis tools of `f3recomp mcp`: thin MCP wrappers over `f3recomp::api::call`, which also
//! backs the `--json` flags. A game can be named by `game` (the repository layout:
//! games/<game>/config.toml, roms/<game>, profiles/<game>.profile) or by explicit `config` and `rom_dir`.

use crate::tool_support::{
    ToolError, address_prop, bool_prop, check_known, concat, enum_prop, fields, int_prop,
    object_schema, protect, string_array_prop, string_prop, structured,
};
use f3recomp::api;
use serde_json::{Map, Value};
use std::path::Path;
use std::sync::Mutex;

pub struct StaticTool {
    pub name: &'static str,
    pub description: &'static str,
    pub schema: Value,
    with_profile: bool,
    /// Names the field that holds the result when the API returns a bare array: structuredContent must be a
    /// JSON object. The CLI's --json output keeps the bare array.
    wrap: Option<&'static str>,
}

pub fn safe_game(game: &str) -> Result<(), ToolError> {
    if game.is_empty() || game.contains('/') || game == ".." || game == "." {
        fail!("invalid game id {game:?}");
    }
    Ok(())
}

/// Fills config, rom_dir and the default profile from `game` and returns the parameters for `api::call`.
fn resolve_game(root: &str, with_profile: bool, args: &Value) -> Result<Value, ToolError> {
    let original = fields(args)?;
    let has = |key: &str| original.get(key).is_some_and(|value| !value.is_null());
    let mut params: Map<String, Value> = original.clone();
    match original.get("game") {
        None | Some(Value::Null) => {}
        Some(Value::String(game)) => {
            safe_game(game)?;
            let add = |params: &mut Map<String, Value>, key: &str, value: String| {
                if !has(key) {
                    params.insert(key.to_string(), Value::String(value));
                }
            };
            add(
                &mut params,
                "config",
                concat(root, &format!("games/{game}/config.toml")),
            );
            add(
                &mut params,
                "rom_dir",
                concat(root, &format!("roms/{game}")),
            );
            let profile = concat(root, &format!("profiles/{game}.profile"));
            if with_profile
                && !has("profile_tiers")
                && !has("profile_slim")
                && params.get("no_profile") != Some(&Value::Bool(true))
                && Path::new(&profile).exists()
            {
                params.insert("profile_tiers".to_string(), Value::String(profile));
            }
        }
        Some(_) => fail!("\"game\" must be a string"),
    }
    params.retain(|key, _| key != "game" && key != "no_profile");
    Ok(Value::Object(params))
}

impl StaticTool {
    pub fn run(&self, root: &str, session: &Mutex<api::Session>, args: &Value) -> Option<Value> {
        protect(|| {
            check_known(&self.schema, args)?;
            let params = resolve_game(root, self.with_profile, args)?;
            let result = {
                let mut session = session
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                session.call(self.name, &params)?
            };
            Ok(structured(result, self.wrap))
        })
    }
}

fn game_prop() -> Value {
    string_prop(
        "Game id: resolves games/<game>/config.toml, roms/<game> and (for profile-aware tools) \
         profiles/<game>.profile under the repository root. Alternative to config + rom_dir.",
    )
}

fn game_props() -> Vec<(&'static str, Value)> {
    vec![
        ("game", game_prop()),
        (
            "config",
            string_prop("Path to the game's config.toml (alternative to game)."),
        ),
        (
            "rom_dir",
            string_prop("Directory holding the ROM files (default roms/<game> with game)."),
        ),
    ]
}

fn profile_props() -> Vec<(&'static str, Value)> {
    vec![
        (
            "profile_tiers",
            string_prop(
                "Block profile file whose hit counts are attached (default profiles/<game>.profile with game, if it exists).",
            ),
        ),
        (
            "profile_slim",
            string_prop("Same as profile_tiers (a slim profile)."),
        ),
        (
            "no_profile",
            bool_prop("With game, do not attach the default profile."),
        ),
    ]
}

fn region_prop() -> Value {
    enum_prop("ROM region.", &["rom", "sound"])
}

fn tool(
    name: &'static str,
    description: &'static str,
    properties: Vec<(&'static str, Value)>,
    required: &[&str],
) -> StaticTool {
    StaticTool {
        name,
        description,
        schema: object_schema(required, properties),
        with_profile: false,
        wrap: None,
    }
}

fn concat_props(
    mut first: Vec<(&'static str, Value)>,
    rest: Vec<(&'static str, Value)>,
) -> Vec<(&'static str, Value)> {
    first.extend(rest);
    first
}

pub fn all() -> Vec<StaticTool> {
    vec![
        tool(
            "rom_read",
            "Read bytes from an assembled ROM region (rom, sound, sprites, sprites_hi, tiles, tiles_hi, samples, eeprom). \
             Returns the bytes as hex with the region size.",
            concat_props(
                game_props(),
                vec![
                    (
                        "region",
                        enum_prop(
                            "ROM region.",
                            &[
                                "rom",
                                "sound",
                                "sprites",
                                "sprites_hi",
                                "tiles",
                                "tiles_hi",
                                "samples",
                                "eeprom",
                            ],
                        ),
                    ),
                    ("addr", address_prop("Byte offset inside the region.")),
                    ("len", address_prop("Number of bytes.")),
                ],
            ),
            &["len"],
        ),
        StaticTool {
            wrap: Some("lines"),
            ..tool(
                "disasm",
                "List decoded 68020 instructions in Motorola syntax, with operands, branch targets, memory references (resolved \
                 through a5 when given) and escapes, as {lines: [...]}. Reads a ROM region (game or config + rom_dir) or literal hex bytes placed at pc.",
                concat_props(
                    game_props(),
                    vec![
                        (
                            "pc",
                            address_prop(
                                "First address; must be even. Sound PCs use the 0xc00000 space.",
                            ),
                        ),
                        (
                            "hex",
                            string_prop("Decode these bytes at pc instead of reading a ROM."),
                        ),
                        ("region", region_prop()),
                        ("count", int_prop("Instructions to list (default 16).")),
                        (
                            "to",
                            address_prop(
                                "List instructions starting below this address instead of using count.",
                            ),
                        ),
                        (
                            "a5",
                            address_prop(
                                "Small-data base register value for a5-relative references.",
                            ),
                        ),
                    ],
                ),
                &["pc"],
            )
        },
        StaticTool {
            with_profile: true,
            ..tool(
                "inspect",
                "Summarise the program: vectors, routines (with why each is believed live and profile hit counts), RAM code, \
                 unresolved computed jumps and the inferred a5 base.",
                concat_props(
                    concat_props(game_props(), profile_props()),
                    vec![
                        (
                            "a5",
                            address_prop(
                                "Small-data base register value (inferred from the ROM when omitted).",
                            ),
                        ),
                        (
                            "routines",
                            bool_prop("Include the routine list (default true)."),
                        ),
                    ],
                ),
                &[],
            )
        },
        StaticTool {
            with_profile: true,
            ..tool(
                "xref",
                "List the instructions that touch an address, range or named region, with role (read, write, rmw, call, branch, lea), \
                 the containing routine and hit counts.",
                concat_props(
                    concat_props(game_props(), profile_props()),
                    vec![
                        (
                            "target",
                            string_prop(
                                "A hex address, a5+OFFSET / a5-OFFSET, a range START-END, or a region such as ram, palette, sprites, pf0, text, shared, control.",
                            ),
                        ),
                        (
                            "role",
                            enum_prop(
                                "Reference kind to list (default all).",
                                &["all", "read", "write", "rmw", "call", "branch", "lea"],
                            ),
                        ),
                        ("limit", int_prop("Most references to list (default 500).")),
                        (
                            "a5",
                            address_prop("Small-data base register value (inferred when omitted)."),
                        ),
                    ],
                ),
                &["target"],
            )
        },
        StaticTool {
            with_profile: true,
            ..tool(
                "flow",
                "Show the callers and callees of a routine as a tree, plus unresolved computed jumps.",
                concat_props(
                    concat_props(game_props(), profile_props()),
                    vec![
                        (
                            "target",
                            string_prop(
                                "A hex PC, a vector name (reset, irq2, trap5...) or ?dispatch for unresolved dispatch sites.",
                            ),
                        ),
                        ("depth", int_prop("Callee tree depth (default 2).")),
                    ],
                ),
                &["target"],
            )
        },
        tool(
            "coverage",
            "Count the decoded ROM instructions the semantics cannot describe yet, per instruction family.",
            game_props(),
            &[],
        ),
        tool(
            "check_irq",
            "Report the flag observations and verdict (proven, unproven) of each ROM interrupt handler.",
            game_props(),
            &[],
        ),
        StaticTool {
            with_profile: true,
            ..tool(
                "decisions",
                "Dump the discovery, selection and sprite decisions as rows. The unfiltered table is very large (hundreds of \
                 thousands of rows): prefer sprite_only.",
                concat_props(
                    concat_props(game_props(), profile_props()),
                    vec![
                        (
                            "sprite_writers",
                            string_prop(
                                "JSON file of additional sprite writer PCs and optional lanes.",
                            ),
                        ),
                        ("sprite_only", bool_prop("Only the sprite decision rows.")),
                    ],
                ),
                &[],
            )
        },
        tool(
            "lower",
            "Decode instructions and show the C statements the recompiler would emit for them, with the flags live after each.",
            concat_props(
                game_props(),
                vec![
                    ("pc", address_prop("First address; must be even.")),
                    (
                        "hex",
                        string_prop("Instruction bytes (alternative to a ROM)."),
                    ),
                    ("region", region_prop()),
                    ("count", int_prop("Instructions to lower (default 1).")),
                    (
                        "live_out",
                        string_prop(
                            "Flags live at each exit: a subset of XNZVC, or none (default XNZVC).",
                        ),
                    ),
                ],
            ),
            &["pc"],
        ),
        tool(
            "profile_merge",
            "Sum block profile files into one, saturating at the uint64 maximum. Returns the identities and counts.",
            vec![
                (
                    "output",
                    string_prop("Path of the merged profile to write."),
                ),
                ("inputs", string_array_prop("Profile files to merge.")),
            ],
            &["output", "inputs"],
        ),
    ]
}
