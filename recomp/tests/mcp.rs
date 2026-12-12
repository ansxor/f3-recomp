//! End-to-end tests of the MCP servers over stdio:
//! - `f3recomp mcp` on a tiny fixture game: protocol, static tools, errors, session lifecycle errors;
//! - a real `f3rt-tool mcp` (standalone) and the bridge from `f3recomp mcp` to it: session_open, bridged runtime
//!   calls, a5 addresses, PNG passthrough, tools/list_changed, stale-binary refusal, session_close.
//!
//! Tests named `f3recomp_*` and `smoke_*` are ROM-free: `smoke_*` needs only a built f3rt-tool (F3RT_TOOL, default
//! build/<game>/f3rt-tool) and is what CI runs (F3RT_REQUIRE_TOOL=1 turns a missing binary into a failure rather
//! than a skip). Tests named `runtime_*` and `bridge_*` also boot the game and need roms/<game> (F3RT_ROM_DIR), and
//! are skipped without it. F3RT_TEST_GAME picks the game (default commandw).
//!
//! The tests share one machine-wide runtime, so they run one at a time.

#[path = "api_common/mod.rs"]
mod common;

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime};

use common::*;
use serde_json::{Value, json};
use tempfile::TempDir;

static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(PoisonError::into_inner)
}

macro_rules! skip {
    ($why:expr) => {{
        eprintln!("SKIP: {}", $why);
        return;
    }};
}

// ---- the repository and the runtime under test ----

fn find_root(dir: &Path) -> Option<PathBuf> {
    dir.ancestors()
        .find(|d| d.join("flake.nix").exists())
        .map(Path::to_path_buf)
}

fn game() -> String {
    std::env::var("F3RT_TEST_GAME").unwrap_or_else(|_| "commandw".to_owned())
}

/// (root, f3rt-tool) when a built f3rt-tool exists.
fn tool_binary() -> Option<(PathBuf, PathBuf)> {
    let root = find_root(&std::env::current_dir().ok()?)?;
    let tool = match std::env::var("F3RT_TOOL") {
        Ok(path) if !path.is_empty() => PathBuf::from(path),
        _ => root.join(format!("build/{}/f3rt-tool", game())),
    };
    tool.exists().then_some((root, tool))
}

/// The ROM-free cases need f3rt-tool; CI sets F3RT_REQUIRE_TOOL so that a missing binary cannot pass as a skip.
/// `None` means skip.
fn need_tool() -> Option<(PathBuf, PathBuf)> {
    let found = tool_binary();
    if found.is_none() && std::env::var_os("F3RT_REQUIRE_TOOL").is_some() {
        panic!("f3rt-tool not found (set F3RT_TOOL)");
    }
    found
}

/// (root, f3rt-tool, ROM dir) when a game can be booted.
fn runtime() -> Option<(PathBuf, PathBuf, PathBuf)> {
    let (root, tool) = tool_binary()?;
    let rom_dir = match std::env::var("F3RT_ROM_DIR") {
        Ok(dir) => PathBuf::from(dir),
        Err(_) => root.join(format!("roms/{}", game())),
    };
    (!rom_dir.as_os_str().is_empty() && rom_dir.exists()).then_some((root, tool, rom_dir))
}

// ---- JSON ----

fn session_status(listing: &Value) -> &Value {
    &items(field("sessions", listing))[0]
}

// ---- a minimal MCP client over a child process ----

const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);
const NOTIFICATION_TIMEOUT: Duration = Duration::from_secs(30);
const EXIT_TIMEOUT: Duration = Duration::from_secs(30);

fn spawn(scratch: &TempDir, argv: &[String]) -> Client {
    Client::spawn(argv, &[], stderr_in(scratch.path()), REQUEST_TIMEOUT)
}

fn initialize(client: &mut Client) -> Value {
    client.initialize_with("2025-11-25", "mcp_test")
}

fn expect_notification(client: &mut Client, method: &str) {
    client.expect_notification(method, NOTIFICATION_TIMEOUT);
}

fn finish(client: &mut Client) {
    client.finish(EXIT_TIMEOUT, "server did not exit");
}

/// Runs `body` against a freshly initialized `f3recomp mcp`, then closes its stdin and waits for a clean exit.
fn with_f3recomp(scratch: &TempDir, args: &[&str], body: impl FnOnce(&mut Client)) {
    let mut argv = vec![F3RECOMP.to_owned(), "mcp".to_owned()];
    argv.extend(args.iter().map(|arg| (*arg).to_owned()));
    let mut client = spawn(scratch, &argv);
    initialize(&mut client);
    body(&mut client);
    finish(&mut client);
}

// ---- the fixture game ----

struct Fixture {
    config: String,
    rom_dir: String,
}

impl Fixture {
    fn install(scratch: &TempDir) -> Fixture {
        let config = install_fixture(scratch.path(), &fixture_rom());
        Fixture {
            config: path_str(&config),
            rom_dir: path_str(scratch.path()),
        }
    }

    fn args(&self, extra: Value) -> Value {
        with(
            json!({"config": self.config, "rom_dir": self.rom_dir}),
            extra,
        )
    }
}

// ---- f3recomp mcp: protocol and static tools ----

#[test]
fn f3recomp_protocol() {
    let _guard = serial();
    let scratch = scratch("mcp");
    let mut client = spawn(&scratch, &[F3RECOMP.to_owned(), "mcp".to_owned()]);
    let init = initialize(&mut client);
    assert_eq!(
        string(field("name", field("serverInfo", &init))),
        "f3recomp",
        "server name"
    );
    assert_eq!(
        field("tools", field("capabilities", &init)).get("listChanged"),
        Some(&json!(true)),
        "tools.listChanged"
    );
    let instructions = string(field("instructions", &init));
    for needle in [
        "session_open",
        "session_close",
        "tools/list_changed",
        "rt_",
        "--game",
        "rebuilt",
        "session_list",
    ] {
        check_contains("instructions", needle, instructions);
    }
    let listed = client.request("tools/list", json!({}));
    let tools = items(field("tools", &listed));
    let names: Vec<&str> = tools
        .iter()
        .map(|tool| string(field("name", tool)))
        .collect();
    for name in [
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
        "session_open",
        "session_close",
        "session_list",
        "gameplay",
        "sprite_check",
        "motion",
    ] {
        assert!(names.contains(&name), "{name} is listed");
    }
    assert!(
        !names.iter().any(|n| n.starts_with("rt_")),
        "no runtime tools without a session"
    );
    for tool in tools {
        assert_eq!(
            string(field("type", field("inputSchema", tool))),
            "object",
            "input schema is an object"
        );
    }
    let describe = |name: &str| {
        string(field(
            "description",
            tools
                .iter()
                .find(|t| string(field("name", t)) == name)
                .expect("tool"),
        ))
    };
    check_contains(
        "session_open description",
        "tools/list_changed",
        describe("session_open"),
    );
    check_contains(
        "session_open description",
        "rebuilt",
        describe("session_open"),
    );
    check_contains(
        "session_close description",
        "tools/list_changed",
        describe("session_close"),
    );
    check_contains(
        "session_list description",
        "stale",
        describe("session_list"),
    );
    // A bad line and an unsupported request must not end the session.
    client.send_line("this is not json");
    let unsupported = client.request_raw("completion/nope", json!({}));
    assert!(
        unsupported.get("error").is_some(),
        "unsupported request is a JSON-RPC error"
    );
    let ping = client.request("ping", json!({}));
    assert_eq!(ping, json!({}), "still serving");
    finish(&mut client);
}

#[test]
fn f3recomp_static_tools() {
    let _guard = serial();
    let scratch = scratch("mcp");
    let fx = Fixture::install(&scratch);
    with_f3recomp(&scratch, &[], |client| {
        let rom_read = structured(&client.ok_call(
            "rom_read",
            fx.args(json!({"region": "rom", "addr": 0, "len": 8})),
        ))
        .clone();
        assert_eq!(
            string(field("bytes", &rom_read)),
            "0041000000000400",
            "rom_read bytes"
        );
        let rom_read_hex = structured(
            &client.ok_call("rom_read", fx.args(json!({"addr": "0x400", "len": "0x4"}))),
        )
        .clone();
        assert_eq!(
            string(field("bytes", &rom_read_hex)),
            "4bf90041",
            "hex strings are accepted"
        );
        let disasm = client.ok_call("disasm", fx.args(json!({"pc": "0x400", "count": 2})));
        let lines = items(field("lines", structured(&disasm)));
        assert_eq!(
            lines
                .iter()
                .map(|l| string(field("text", l)))
                .collect::<Vec<_>>(),
            ["lea $410000,a5", "bsr $000420"],
            "disasm"
        );
        check_contains(
            "text content mirrors structuredContent",
            "lea $410000,a5",
            &text_of(&disasm),
        );
        let inspect = client.ok_call("inspect", fx.args(json!({"routines": false})));
        assert_eq!(
            int(field("a5", structured(&inspect))),
            0x410000,
            "inferred a5"
        );
        let xref = client.ok_call(
            "xref",
            fx.args(json!({"target": "a5+0x10", "role": "write"})),
        );
        assert!(
            items(field("refs", structured(&xref)))
                .iter()
                .any(|r| r.get("pc") == Some(&json!(0x420))),
            "xref finds the write at 0x420"
        );
        let flow = client.ok_call("flow", fx.args(json!({"target": "reset", "depth": 1})));
        assert_eq!(int(field("entry", structured(&flow))), 0x400, "reset entry");
        client.ok_call("coverage", fx.args(json!({})));
        let irq = client.ok_call("check_irq", fx.args(json!({})));
        assert_eq!(
            string(field(
                "verdict",
                &items(field("handlers", structured(&irq)))[0]
            )),
            "proven",
            "irq verdict"
        );
        client.ok_call("decisions", fx.args(json!({"sprite_only": true})));
        let lower = client.ok_call(
            "lower",
            json!({"pc": 0x1000, "hex": "4e75", "live_out": "none"}),
        );
        assert_eq!(
            items(field("instructions", structured(&lower))).len(),
            1,
            "lower one instruction"
        );
        let profile = scratch.path().join("mcp.profile");
        let merged = scratch.path().join("mcp-merged.profile");
        write_file(&profile, "F3-BLOCK-PROFILE 1\n");
        client.ok_call(
            "profile_merge",
            json!({"inputs": [path_str(&profile)], "output": path_str(&merged)}),
        );
        assert!(merged.exists(), "merged profile written");
    });
}

#[test]
fn f3recomp_tool_errors() {
    let _guard = serial();
    let scratch = scratch("mcp");
    let fx = Fixture::install(&scratch);
    with_f3recomp(&scratch, &[], |client| {
        check_contains(
            "missing argument",
            "missing",
            &client.failed_call("disasm", fx.args(json!({}))),
        );
        check_contains(
            "unknown argument",
            "unknown argument \"bogus\"",
            &client.failed_call("disasm", fx.args(json!({"pc": 0x400, "bogus": 1}))),
        );
        check_contains(
            "odd pc",
            "even",
            &client.failed_call("disasm", fx.args(json!({"pc": 0x401}))),
        );
        check_contains(
            "bad game id",
            "invalid game id",
            &client.failed_call("inspect", json!({"game": "../etc"})),
        );
        check_contains(
            "unknown tool",
            "unknown tool",
            &client.rpc_error_message("no_such_tool"),
        );
        check_contains(
            "no session",
            "session_open",
            &client.failed_call("session_close", json!({})),
        );
        check_contains(
            "runtime tool without a session",
            "session_open",
            &client.rpc_error_message("rt_step"),
        );
        check_contains(
            "missing binary",
            "does not exist",
            &client.failed_call(
                "session_open",
                json!({"game": "fixture", "tool_path": "/nonexistent/f3rt-tool"}),
            ),
        );
        let listing = client.ok_call("session_list", json!({}));
        assert_eq!(
            items(field("sessions", structured(&listing))).len(),
            0,
            "no sessions"
        );
    });
}

/// ROM-free: the bridge with no session, and session_open failing cleanly.
#[test]
fn smoke_bridge_without_a_session() {
    let _guard = serial();
    let scratch = scratch("mcp");
    let root = path_str(scratch.path());
    with_f3recomp(&scratch, &["--root", &root], |client| {
        let names = client.tool_names();
        assert!(
            names.iter().any(|n| n == "session_open") && names.iter().any(|n| n == "disasm"),
            "static tools listed"
        );
        assert!(
            !names.iter().any(|n| n.starts_with("rt_")),
            "no runtime tools without a session"
        );
        let empty = |client: &mut Client| {
            let listing = client.ok_call("session_list", json!({}));
            assert_eq!(
                items(field("sessions", structured(&listing))).len(),
                0,
                "no sessions"
            );
        };
        empty(client);
        check_contains(
            "nonexistent game",
            "does not exist",
            &client.failed_call("session_open", json!({"game": "no_such_game"})),
        );
        empty(client);
        check_contains(
            "no session to close",
            "session_open",
            &client.failed_call("session_close", json!({})),
        );
        assert!(
            !client.tool_names().iter().any(|n| n == "rt_step"),
            "tool list unchanged"
        );
    });
}

// ---- f3rt-tool mcp, standalone ----

const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

fn decode_base64(text: &str) -> Vec<u8> {
    let value = |c: char| -> i64 {
        match c {
            'A'..='Z' => c as i64 - 65,
            'a'..='z' => c as i64 - 71,
            '0'..='9' => c as i64 + 4,
            '+' => 62,
            '/' => 63,
            _ => -1,
        }
    };
    let mut out = Vec::with_capacity(text.len());
    let (mut acc, mut bits) = (0i64, 0);
    for c in text.chars() {
        let v = value(c);
        if v >= 0 {
            acc = (acc << 6) | v;
            bits += 6;
            if bits >= 8 {
                bits -= 8;
                out.push(((acc >> bits) & 0xff) as u8);
            }
        }
    }
    out
}

fn image_block(result: &Value) -> &Value {
    items(field("content", result))
        .iter()
        .find(|block| block.get("type") == Some(&json!("image")))
        .unwrap_or_else(|| panic!("no image block in {result}"))
}

fn check_png(result: &Value) {
    let block = image_block(result);
    assert_eq!(
        string(field("mimeType", block)),
        "image/png",
        "image mime type"
    );
    let png = decode_base64(string(field("data", block)));
    assert_eq!(&png[..8], PNG_SIGNATURE, "PNG signature");
    assert_eq!(&png[12..16], b"IHDR", "IHDR");
    let be32 =
        |offset: usize| u32::from_be_bytes(png[offset..offset + 4].try_into().expect("4 bytes"));
    assert_eq!(be32(16), 320, "width");
    assert!(be32(20) > 0, "height");
}

const RUNTIME_NAMES: [&str; 15] = [
    "init",
    "shutdown",
    "reset",
    "step",
    "set_input",
    "regs",
    "read",
    "write",
    "crc",
    "audio_stats",
    "save_state",
    "load_state",
    "screenshot",
    "sprites",
    "video_diff",
];

fn tool_argv(tool: &Path) -> Vec<String> {
    vec![path_str(tool), "mcp".to_owned(), "--no-init".to_owned()]
}

fn check_tool_list(client: &mut Client) {
    let listed = client.request("tools/list", json!({}));
    let tools = items(field("tools", &listed));
    let names: Vec<&str> = tools.iter().map(|t| string(field("name", t))).collect();
    for name in RUNTIME_NAMES {
        assert!(names.contains(&name), "{name} is listed");
    }
    for tool in tools {
        assert_eq!(
            string(field("type", field("inputSchema", tool))),
            "object",
            "input schema"
        );
        assert!(tool.get("description").is_some(), "description");
    }
}

/// ROM-free: a standalone f3rt-tool before any game is loaded.
#[test]
fn smoke_standalone_f3rt_tool() {
    let _guard = serial();
    let Some((_, tool)) = need_tool() else {
        skip!("f3rt-tool not built")
    };
    let scratch = scratch("mcp");
    let mut client = spawn(&scratch, &tool_argv(&tool));
    let init = initialize(&mut client);
    assert!(
        !string(field("instructions", &init)).is_empty(),
        "instructions"
    );
    check_tool_list(&mut client);
    check_contains(
        "regs before init",
        "not initialized",
        &client.failed_call("regs", json!({})),
    );
    check_contains(
        "step before init",
        "not initialized",
        &client.failed_call("step", json!({})),
    );
    let unknown = client.request_raw(
        "tools/call",
        json!({"name": "no_such_tool", "arguments": {}}),
    );
    assert!(
        unknown.get("error").is_some(),
        "unknown tool is a JSON-RPC error"
    );
    let shutdown = client.ok_call("shutdown", json!({}));
    assert_eq!(
        field("was_initialized", structured(&shutdown)),
        &json!(false),
        "shutdown without a machine"
    );
    finish(&mut client);
}

/// ROM-free: init with a bad ROM directory fails cleanly and the server keeps serving.
#[test]
fn smoke_standalone_bad_init() {
    let _guard = serial();
    let Some((_, tool)) = need_tool() else {
        skip!("f3rt-tool not built")
    };
    let scratch = scratch("mcp");
    let mut client = spawn(&scratch, &tool_argv(&tool));
    initialize(&mut client);
    let missing = path_str(&scratch.path().join("no-such-rom-dir"));
    for _ in 0..2 {
        assert!(
            !client
                .failed_call("init", json!({"rom_dir": missing}))
                .is_empty(),
            "init reports an error"
        );
    }
    check_contains(
        "still uninitialized",
        "not initialized",
        &client.failed_call("regs", json!({})),
    );
    check_tool_list(&mut client);
    assert_eq!(
        client.request("ping", json!({})),
        json!({}),
        "still serving"
    );
    client.ok_call("shutdown", json!({}));
    finish(&mut client);
}

/// Boots the game: the whole runtime tool surface.
#[test]
fn runtime_standalone_runtime() {
    let _guard = serial();
    let Some((_, tool, rom_dir)) = runtime() else {
        skip!("no f3rt-tool or ROMs")
    };
    let rom_dir = path_str(&rom_dir);
    let scratch = scratch("mcp");
    let mut client = spawn(&scratch, &tool_argv(&tool));
    initialize(&mut client);
    check_tool_list(&mut client);
    check_contains(
        "before init",
        "not initialized",
        &client.failed_call("regs", json!({})),
    );
    let init = client.ok_call("init", json!({"rom_dir": rom_dir}));
    assert_eq!(int(field("frame", structured(&init))), 0, "frame 0");
    let step = client.ok_call("step", json!({"frames": 20}));
    assert_eq!(
        int(field("frames_run", structured(&step))),
        20,
        "frames run"
    );
    assert_eq!(int(field("frame", structured(&step))), 20, "frame");
    let state_crc = string(field("state_crc", structured(&step))).to_owned();
    let regs = client.ok_call("regs", json!({}));
    assert_eq!(items(field("d", structured(&regs))).len(), 8, "d registers");
    let crc = client.ok_call("crc", json!({}));
    assert_eq!(
        string(field("state_crc", structured(&crc))),
        state_crc,
        "regs does not change the state"
    );
    // writes and reads, with hex strings and integers, scalars and regions
    let write = client.ok_call(
        "write",
        json!({"addr": "0x401000", "size": "w", "value": "0xbeef"}),
    );
    assert_eq!(
        int(field("value", structured(&write))),
        0xbeef,
        "written value"
    );
    let read = client.ok_call("read", json!({"addr": "$401000", "size": 2}));
    assert_eq!(int(field("value", structured(&read))), 0xbeef, "read word");
    let read = client.ok_call("read", json!({"addr": 0x401000}));
    assert_eq!(int(field("value", structured(&read))), 0xbe, "read byte");
    client.ok_call(
        "write",
        json!({"region": "ram", "offset": "0x1100", "hex": "0123abcd"}),
    );
    let region = client.ok_call(
        "read",
        json!({"region": "ram", "offset": 0x1100, "length": 4}),
    );
    assert_eq!(
        string(field("hex", structured(&region))),
        "0123abcd",
        "read region"
    );
    check_contains(
        "bad size",
        "size",
        &client.failed_call("read", json!({"addr": 0, "size": 3})),
    );
    check_contains(
        "unknown argument",
        "unknown argument",
        &client.failed_call("step", json!({"frame": 1})),
    );
    // checkpoint and replay
    let checkpoint = client.ok_call("crc", json!({}));
    let checkpoint_crc = string(field("state_crc", structured(&checkpoint))).to_owned();
    let saved = client.ok_call("save_state", json!({"slot": "a", "inline": true}));
    let saved = structured(&saved).clone();
    assert!(string(field("base64", &saved)).len() > 1000, "inline state");
    let after = client.ok_call("step", json!({"frames": 10}));
    let after_crc = string(field("state_crc", structured(&after))).to_owned();
    let loaded = client.ok_call("load_state", json!({"slot": "a"}));
    assert_eq!(
        string(field("state_crc", structured(&loaded))),
        checkpoint_crc,
        "load_state restores state_crc"
    );
    let again = client.ok_call("step", json!({"frames": 10}));
    assert_eq!(
        string(field("state_crc", structured(&again))),
        after_crc,
        "replay is deterministic"
    );
    let from_base64 = client.ok_call("load_state", json!({"base64": field("base64", &saved)}));
    assert_eq!(
        string(field("state_crc", structured(&from_base64))),
        checkpoint_crc,
        "load_state from base64"
    );
    check_contains(
        "empty slot",
        "no saved state",
        &client.failed_call("load_state", json!({"slot": "nope"})),
    );
    // screenshot: a native image block and metadata
    let shot_path = scratch.path().join("shot.png");
    let shot = client.ok_call("screenshot", json!({"path": path_str(&shot_path)}));
    check_png(&shot);
    assert_eq!(
        int(field("width", structured(&shot))),
        320,
        "metadata width"
    );
    assert_eq!(&read_bytes(&shot_path)[..8], PNG_SIGNATURE, "file is a PNG");
    // sprites
    let sprites = client.ok_call("sprites", json!({"drawn_only": false, "limit": 8}));
    let sprites = structured(&sprites);
    assert_eq!(items(field("entries", sprites)).len(), 8, "entries visited");
    assert!(field("summary", sprites).get("drawn").is_some(), "summary");
    assert!(field("writers", sprites).is_null(), "writers off");
    let raw = client.ok_call("sprites", json!({"raw": true, "limit": 1}));
    assert_eq!(
        string(field("hex", structured(&raw))).len(),
        0x10000 * 2,
        "raw sprite RAM"
    );
    client.ok_call("set_input", json!({"port": 0, "mask": 1, "pressed": true}));
    client.ok_call("audio_stats", json!({}));
    client.ok_call("reset", json!({}));
    client.ok_call("shutdown", json!({}));
    check_contains(
        "after shutdown",
        "not initialized",
        &client.failed_call("step", json!({})),
    );
    // init again: the old machine's leases must be free
    client.ok_call("init", json!({"rom_dir": rom_dir}));
    client.ok_call("init", json!({"rom_dir": rom_dir}));
    finish(&mut client);
}

/// f3-8vp: save_state/load_state carry the input words and the system byte.
#[test]
fn runtime_state_inputs() {
    let _guard = serial();
    let Some((_, tool, rom_dir)) = runtime() else {
        skip!("no f3rt-tool or ROMs")
    };
    let scratch = scratch("mcp");
    let mut client = spawn(&scratch, &tool_argv(&tool));
    initialize(&mut client);
    client.ok_call("init", json!({"rom_dir": path_str(&rom_dir)}));
    client.ok_call("step", json!({"frames": 5}));
    let set_input = |client: &mut Client, args: Value| client.ok_call("set_input", args);
    let ports = |result: &Value| ints(field("inputs", structured(result)));
    let saved = set_input(
        &mut client,
        json!({"inputs": [0x11, 0x22, 0x33, 0x44, 0x55, 0x66], "system_inputs": 0xfd}),
    );
    client.ok_call("save_state", json!({"slot": "inputs"}));
    let straight = client.ok_call("step", json!({"frames": 5}));
    let straight = string(field("state_crc", structured(&straight))).to_owned();
    let changed = set_input(
        &mut client,
        json!({"inputs": [0, 0, 0, 0, 0, 0], "system_inputs": 0xff}),
    );
    assert!(
        ports(&changed) != ports(&saved),
        "inputs changed between save and load"
    );
    client.ok_call("step", json!({"frames": 3}));
    client.ok_call("load_state", json!({"slot": "inputs"}));
    let restored = set_input(&mut client, json!({}));
    assert_eq!(ports(&restored), ports(&saved), "input words restored");
    assert_eq!(
        int(field("system_inputs", structured(&saved))),
        int(field("system_inputs", structured(&restored))),
        "system inputs restored"
    );
    let replayed = client.ok_call("step", json!({"frames": 5}));
    assert_eq!(
        string(field("state_crc", structured(&replayed))),
        straight,
        "replay with the restored inputs is identical"
    );
    finish(&mut client);
}

// ---- f3recomp mcp bridging a runtime session ----

fn copy_file(source: &Path, destination: &Path) {
    write_file(destination, read_bytes(source));
    make_executable(destination);
}

#[test]
fn bridge_session_lifecycle() {
    let _guard = serial();
    let Some((root, tool, rom_dir)) = runtime() else {
        skip!("no f3rt-tool or ROMs")
    };
    let game = game();
    let session_args = |extra: Value| {
        with(
            json!({"game": game, "tool_path": path_str(&tool), "rom_dir": path_str(&rom_dir)}),
            extra,
        )
    };
    let scratch = scratch("mcp");
    with_f3recomp(&scratch, &["--root", &path_str(&root)], |client| {
        let before = client.tool_names();
        assert!(
            !before.iter().any(|n| n == "rt_step"),
            "no runtime tools yet"
        );
        let opened = client.ok_call("session_open", session_args(json!({})));
        assert_eq!(
            string(field("session_id", structured(&opened))),
            game,
            "session id defaults to the game"
        );
        expect_notification(client, "notifications/tools/list_changed");
        let after = client.tool_names();
        for n in RUNTIME_NAMES {
            assert!(after.contains(&format!("rt_{n}")), "rt_{n} is listed");
        }
        let listed = client.request("tools/list", json!({}));
        let rt_step = items(field("tools", &listed))
            .iter()
            .find(|t| string(field("name", t)) == "rt_step")
            .expect("rt_step");
        assert!(
            field("properties", field("inputSchema", rt_step))
                .get("session_id")
                .is_some(),
            "session_id in the bridged schema"
        );
        // forwarded calls
        let step = client.ok_call("rt_step", json!({"frames": 20}));
        assert_eq!(int(field("frame", structured(&step))), 20, "rt_step");
        let state_crc = string(field("state_crc", structured(&step))).to_owned();
        let regs = client.ok_call("rt_regs", json!({}));
        assert_eq!(items(field("d", structured(&regs))).len(), 8, "rt_regs");
        let crc = client.ok_call("rt_crc", json!({"session_id": game}));
        assert_eq!(
            string(field("state_crc", structured(&crc))),
            state_crc,
            "explicit session_id"
        );
        // a5-relative addresses resolve through the game's inferred a5
        let inspect = client.ok_call("inspect", json!({"game": game, "routines": false}));
        let a5 = int(field("a5", structured(&inspect)));
        client.ok_call(
            "rt_write",
            json!({"addr": a5 - 0x60ac, "size": 2, "value": 0x1234}),
        );
        let read = client.ok_call("rt_read", json!({"addr": "a5-0x60ac", "size": 2}));
        let read = structured(&read);
        assert_eq!(int(field("addr", read)), a5 - 0x60ac, "a5-0x60ac resolved");
        assert_eq!(
            int(field("value", read)),
            0x1234,
            "value written through the absolute address"
        );
        client.ok_call(
            "rt_write",
            json!({"addr": "a5+0x10", "size": 1, "value": 7}),
        );
        let read = client.ok_call("rt_read", json!({"addr": a5 + 0x10}));
        assert_eq!(int(field("value", structured(&read))), 7, "a5+0x10");
        check_contains(
            "unknown session",
            "no open session",
            &client.failed_call("rt_step", json!({"session_id": "nope"})),
        );
        // image passthrough
        let shot = client.ok_call("rt_screenshot", json!({}));
        check_png(&shot);
        assert_eq!(
            int(field("width", structured(&shot))),
            320,
            "structured metadata passes through"
        );
        // tool errors pass through as errors
        check_contains(
            "runtime error",
            "size",
            &client.failed_call("rt_read", json!({"addr": 0, "size": 3})),
        );
        let listing = client.ok_call("session_list", json!({}));
        match items(field("sessions", structured(&listing))).as_slice() {
            [session] => {
                assert_eq!(
                    string(field("binary_status", session)),
                    "fresh",
                    "binary fresh"
                );
                assert_eq!(field("alive", session), &json!(true), "alive");
            }
            _ => panic!("expected one session"),
        }
        // close
        let closed = client.ok_call("session_close", json!({}));
        let closed = structured(&closed);
        assert_eq!(string(field("closed", closed)), game, "closed");
        check_contains(
            "child exited",
            "exited with status 0",
            string(field("process", closed)),
        );
        expect_notification(client, "notifications/tools/list_changed");
        assert!(
            !client.tool_names().iter().any(|n| n == "rt_step"),
            "runtime tools removed"
        );
        check_contains(
            "rt_ call after close",
            "session_open",
            &client.rpc_error_message("rt_step"),
        );
        // reopening works, and the old machine's audio/EEPROM leases were released
        client.ok_call("session_open", session_args(json!({})));
        expect_notification(client, "notifications/tools/list_changed");
        client.ok_call("rt_step", json!({"frames": 1}));
        // The session is left open: `finish` closes the server's stdin, and the server must end its child and
        // exit 0.
    });
}

#[test]
fn bridge_stale_binary() {
    let _guard = serial();
    let Some((root, tool, rom_dir)) = runtime() else {
        skip!("no f3rt-tool or ROMs")
    };
    let game = game();
    let scratch = scratch("mcp");
    let copy = scratch.path().join("f3rt-tool-copy");
    let copy_args = json!({
        "game": game, "tool_path": path_str(&copy), "session_id": "copy", "rom_dir": path_str(&rom_dir),
    });
    with_f3recomp(&scratch, &["--root", &path_str(&root)], |client| {
        copy_file(&tool, &copy);
        client.ok_call("session_open", copy_args.clone());
        expect_notification(client, "notifications/tools/list_changed");
        client.ok_call("rt_step", json!({"frames": 2}));
        // touch: the mtime changes
        let later = SystemTime::now() + Duration::from_secs(100);
        std::fs::File::options()
            .write(true)
            .open(&copy)
            .and_then(|file| file.set_modified(later))
            .expect("touch the copy");
        let message = client.failed_call("rt_step", json!({"frames": 1}));
        check_contains("stale message", "changed on disk", &message);
        check_contains("stale message", "session_close", &message);
        check_contains("stale message", "session_open", &message);
        let listing = client.ok_call("session_list", json!({}));
        assert_eq!(
            string(field("binary_status", session_status(structured(&listing)))),
            "stale",
            "session_list reports stale"
        );
        client.failed_call("rt_regs", json!({}));
        let closed = client.ok_call("session_close", json!({"session_id": "copy"}));
        check_contains(
            "closed cleanly",
            "exited with status 0",
            string(field("process", structured(&closed))),
        );
        // replace by rename: new inode and size
        client.ok_call("session_open", copy_args.clone());
        client.ok_call("rt_step", json!({"frames": 1}));
        let replacement = scratch.path().join("f3rt-tool-replacement");
        let mut bytes = read_bytes(&copy);
        bytes.push(0);
        write_file(&replacement, bytes);
        make_executable(&replacement);
        std::fs::rename(&replacement, &copy).expect("rename over the binary");
        check_contains(
            "replaced binary",
            "changed on disk",
            &client.failed_call("rt_step", json!({"frames": 1})),
        );
        client.ok_call("session_close", json!({"session_id": "copy"}));
        // missing: refused too, and the status says so
        copy_file(&tool, &copy);
        client.ok_call("session_open", copy_args.clone());
        std::fs::remove_file(&copy).expect("remove the binary");
        check_contains(
            "missing binary",
            "missing",
            &client.failed_call("rt_step", json!({"frames": 1})),
        );
        let listing = client.ok_call("session_list", json!({}));
        assert_eq!(
            string(field("binary_status", session_status(structured(&listing)))),
            "missing",
            "session_list reports missing"
        );
        client.ok_call("session_close", json!({"session_id": "copy"}));
        assert!(
            !client.tool_names().iter().any(|n| n == "rt_step"),
            "tools unregistered"
        );
    });
}

#[test]
fn bridge_pinned_game() {
    let _guard = serial();
    let Some((root, _, rom_dir)) = runtime() else {
        skip!("no f3rt-tool or ROMs")
    };
    let game = game();
    let tool = root.join(format!("build/{game}/f3rt-tool"));
    if !tool.exists() {
        skip!("no build/<game>/f3rt-tool");
    }
    let scratch = scratch("mcp");
    with_f3recomp(
        &scratch,
        &["--root", &path_str(&root), "--game", &game],
        |client| {
            assert!(
                client.tool_names().iter().any(|n| n == "rt_step"),
                "rt_ tools listed from the start"
            );
            check_contains(
                "no session yet",
                "session_open",
                &client.failed_call("rt_step", json!({})),
            );
            client.ok_call(
                "session_open",
                json!({"game": game, "rom_dir": path_str(&rom_dir)}),
            );
            client.ok_call("rt_step", json!({"frames": 1}));
            client.ok_call("session_close", json!({}));
            assert!(
                client.tool_names().iter().any(|n| n == "rt_step"),
                "pinned tools stay listed"
            );
        },
    );
}
