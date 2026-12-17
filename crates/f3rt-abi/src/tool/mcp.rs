use std::fs::File;
use std::io::{self, BufRead, BufWriter, Read, Write};
use std::os::fd::{FromRawFd, OwnedFd};
use std::path::PathBuf;

use base64::Engine as _;
use f3rt_frontend::app::FrontendHost as _;
use serde_json::{Value, json};

use crate::frontend::FrontendHost;

mod memory;
mod session;
mod sprites;

use super::VIDEO_DIFF_MIN_FRAME;
use session::Session;

pub(super) struct Args<'a>(pub(super) &'a Value);

impl<'a> Args<'a> {
    pub(super) fn value(&self, key: &str) -> Option<&'a Value> {
        self.0.get(key).filter(|value| !value.is_null())
    }

    pub(super) fn has(&self, key: &str) -> bool {
        self.value(key).is_some()
    }

    pub(super) fn boolean(&self, key: &str) -> Result<Option<bool>, String> {
        self.value(key)
            .map(|value| {
                value
                    .as_bool()
                    .ok_or_else(|| format!("'{key}' must be a boolean"))
            })
            .transpose()
    }

    pub(super) fn str(&self, key: &str) -> Result<Option<&'a str>, String> {
        self.value(key)
            .map(|value| {
                value
                    .as_str()
                    .ok_or_else(|| format!("'{key}' must be a string"))
            })
            .transpose()
    }

    pub(super) fn require_str(&self, key: &str) -> Result<&'a str, String> {
        self.str(key)?.ok_or_else(|| format!("missing '{key}'"))
    }

    pub(super) fn num<T: TryFrom<u64>>(&self, key: &str) -> Result<Option<T>, String> {
        self.value(key).map(|value| number(value, key)).transpose()
    }

    pub(super) fn exclusive(&self, keys: &[&str], what: &str) -> Result<(), String> {
        let mut present = keys.iter().copied().filter(|key| self.has(key));
        if let (Some(first), Some(second)) = (present.next(), present.next()) {
            return Err(format!(
                "{what}: '{first}' and '{second}' are mutually exclusive"
            ));
        }
        Ok(())
    }

    pub(super) fn forbid(&self, keys: &[&str], shape: &str) -> Result<(), String> {
        if let Some(key) = keys.iter().find(|key| self.has(key)) {
            return Err(format!("'{key}' is not valid for {shape}"));
        }
        Ok(())
    }

    fn reject_unknown(&self, properties: &Value) -> Result<(), String> {
        if let Some(args) = self.0.as_object() {
            if let Some(key) = args
                .keys()
                .find(|key| properties.get(key.as_str()).is_none())
            {
                return Err(format!("unknown argument '{key}'"));
            }
        } else if !self.0.is_null() {
            return Err("arguments must be an object".into());
        }
        Ok(())
    }
}

fn number<T: TryFrom<u64>>(value: &Value, key: &str) -> Result<T, String> {
    let maximum = u64::MAX >> (u64::BITS - size_of::<T>() as u32 * 8);
    let range = || format!("'{key}' is out of range (maximum {maximum})");
    if let Some(number) = value.as_u64() {
        return T::try_from(number).map_err(|_| range());
    }
    if value.is_i64() {
        return Err(format!("'{key}' must not be negative"));
    }
    let text = value.as_str().ok_or_else(|| {
        format!("'{key}' must be an unsigned integer or a decimal / 0x hex string")
    })?;
    let invalid = || format!("'{key}' is not an unsigned number: \"{text}\"");
    let (digits, radix) = text
        .strip_prefix("0x")
        .or_else(|| text.strip_prefix("0X"))
        .or_else(|| text.strip_prefix('$'))
        .map_or((text, 10), |digits| (digits, 16));
    if digits.is_empty() {
        return Err(invalid());
    }
    let mut number = 0u64;
    for c in digits.chars() {
        let digit = c.to_digit(radix).ok_or_else(invalid)?;
        number = number
            .checked_mul(u64::from(radix))
            .and_then(|n| n.checked_add(u64::from(digit)))
            .filter(|&n| T::try_from(n).is_ok())
            .ok_or_else(|| format!("{}: \"{text}\"", range()))?;
    }
    T::try_from(number).map_err(|_| range())
}

struct Defaults {
    rom_dir: PathBuf,
    set: String,
    game_video: bool,
    sprite_writers: bool,
    eeprom: PathBuf,
}

pub(super) fn run(args: &[String], host: &FrontendHost) -> Result<i32, String> {
    let mut defaults = Defaults {
        rom_dir: host.default_rom_dir().into(),
        set: host.default_set().into(),
        game_video: true,
        sprite_writers: false,
        eeprom: PathBuf::new(),
    };
    let mut no_init = false;
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let mut value = || {
            args.next()
                .ok_or_else(|| format!("Missing value for argument: {arg}"))
        };
        match arg.as_str() {
            "--rom-dir" => defaults.rom_dir = value()?.as_str().into(),
            "--set" => defaults.set = value()?.clone(),
            "--game-video" => defaults.game_video = parse_01(arg, value()?)?,
            "--sprite-writers" => defaults.sprite_writers = parse_01(arg, value()?)?,
            "--eeprom" => defaults.eeprom = value()?.as_str().into(),
            "--no-init" => no_init = true,
            "--help" | "-h" => {
                help(host.default_set());
                return Ok(0);
            }
            _ => return Err(format!("Unknown argument: {arg}")),
        }
    }

    let mut output = BufWriter::new(isolate_stdout()?);
    let eager = !no_init && !defaults.rom_dir.as_os_str().is_empty();
    let mut session = Session::new(host, defaults);
    if eager {
        session.call("init", &Args(&json!({})))?;
    }
    serve(io::stdin().lock(), &mut output, session).map_err(|error| error.to_string())?;
    Ok(0)
}

fn parse_01(flag: &str, text: &str) -> Result<bool, String> {
    match text {
        "1" | "true" | "on" => Ok(true),
        "0" | "false" | "off" => Ok(false),
        _ => Err(format!("{flag} expects 0 or 1")),
    }
}

fn help(default_set: &str) {
    println!(
        "Usage: f3rt-tool mcp [options]

Model Context Protocol server (stdio) over one process-local Machine.
MCP frames go to stdout; diagnostics and stray runtime prints go to stderr. EOF on stdin exits 0.

Options (defaults for the `init` tool; `init` arguments override them):
  --rom-dir DIR        ROM directory (defaults to F3RT_DEFAULT_ROM_DIR)
  --set SET            ROM set name (default: {default_set})
  --game-video 0|1     Game renderer (1, default) or FDP-oracle scanout (0)
  --sprite-writers 0|1 Record per-sprite-slot writer PCs (default 0)
  --eeprom PATH        EEPROM image loaded at init (missing file = factory contents)
  --no-init            Start uninitialised and wait for an `init` tool call
  --help, -h           Show this help message

When a ROM directory is known (--rom-dir or F3RT_DEFAULT_ROM_DIR), the machine is
initialised before serving unless --no-init is given; an initialisation failure exits 1.

Tools: init shutdown reset step set_input regs read write crc audio_stats save_state load_state
       screenshot sprites video_diff   (run `tools/list` for the schemas)"
    );
}

fn isolate_stdout() -> Result<File, String> {
    io::stdout().flush().map_err(|error| error.to_string())?;
    // SAFETY: fcntl duplicates fd 1 without taking ownership of it.
    let fd = unsafe { libc::fcntl(libc::STDOUT_FILENO, libc::F_DUPFD_CLOEXEC, 3) };
    if fd < 0 {
        return Err("cannot duplicate stdout".into());
    }
    // SAFETY: fd is a fresh descriptor; redirecting fd 1 leaves the duplicate intact.
    let output = unsafe { OwnedFd::from_raw_fd(fd) };
    // SAFETY: these operations change process-wide stdio at the start of the CLI command.
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_IGN);
        libc::fflush(std::ptr::null_mut());
        if libc::dup2(libc::STDERR_FILENO, libc::STDOUT_FILENO) < 0 {
            return Err(format!(
                "cannot redirect stdout: {}",
                io::Error::last_os_error()
            ));
        }
    }
    Ok(output.into())
}

const MAX_FRAME_BYTES: u64 = 16 * 1024 * 1024;
const INSTRUCTIONS: &str = "One Taito F3 machine (68EC020 main CPU, recompiled game) that you can step, inspect and poke. \
     Call `init` first (unless the server was started with --rom-dir and without --no-init), then \
     `step` frames, `set_input`, `regs`, `read`, `write`, `screenshot` (returns a PNG image), `sprites`, \
     `save_state`/`load_state` to checkpoint and replay. `reset` restarts the game; `shutdown` frees the \
     machine. `init` always replaces the running machine. Numbers are unsigned: integers or strict hex \
     strings (\"0x401f54\", \"$401f54\"), range-checked (addresses are 32-bit); negatives, signs and trailing \
     junk are rejected, as are unknown arguments. `regs` and region reads never change `state_crc`; `write` is a \
     real bus write and does. A saved state holds the CPU, RAM, devices, the six input words and `system_inputs`, \
     so `load_state` restores held buttons too; only the audio synthesizer's voices are outside it. A failed \
     `load_state` leaves the machine unchanged.";

fn serve(
    mut input: impl BufRead,
    mut output: impl Write,
    mut session: Session<'_>,
) -> io::Result<()> {
    let tools = tools();
    let mut initialized = false;
    let mut line = Vec::new();

    loop {
        line.clear();
        (&mut input)
            .take(MAX_FRAME_BYTES + 1)
            .read_until(b'\n', &mut line)?;
        if line.pop() != Some(b'\n') {
            if line.len() as u64 == MAX_FRAME_BYTES {
                eprintln!("mcp: frame exceeds 16 MiB");
            }
            return Ok(());
        }
        let Ok(message) = serde_json::from_slice::<Value>(&line) else {
            continue;
        };
        if message["jsonrpc"].as_str() != Some("2.0") {
            continue;
        }
        let (Some(method), Some(id)) = (message["method"].as_str(), request_id(&message["id"]))
        else {
            continue;
        };
        let mut response = json!({"jsonrpc": "2.0", "id": id});
        match request(
            method,
            &message["params"],
            &mut initialized,
            &tools,
            &mut session,
        ) {
            Ok(result) => response["result"] = result,
            Err((code, message)) => {
                response["error"] = json!({"code": code, "message": message});
            }
        }
        let sent = serde_json::to_writer(&mut output, &response)
            .map_err(io::Error::from)
            .and_then(|()| output.write_all(b"\n"))
            .and_then(|()| output.flush());
        match sent {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::BrokenPipe => return Ok(()),
            Err(error) => return Err(error),
        }
    }
}

fn request_id(id: &Value) -> Option<Value> {
    if id.is_string() || id.is_i64() || id.is_u64() {
        return Some(id.clone());
    }
    let number = id.as_f64()?;
    let whole = number as i64;
    (number == whole as f64 && number < -(i64::MIN as f64)).then(|| json!(whole))
}

type RpcError = (i32, String);
const INVALID_REQUEST: i32 = -32600;
const METHOD_NOT_FOUND: i32 = -32601;
const INVALID_PARAMS: i32 = -32602;

fn request(
    method: &str,
    params: &Value,
    initialized: &mut bool,
    tools: &[Value],
    session: &mut Session<'_>,
) -> Result<Value, RpcError> {
    match method {
        "initialize" => initialize(params, initialized),
        "ping" => Ok(json!({})),
        "tools/list"
        | "tools/call"
        | "resources/list"
        | "resources/templates/list"
        | "resources/read"
        | "prompts/list"
        | "prompts/get"
        | "completion/complete"
            if !*initialized =>
        {
            Err((INVALID_REQUEST, "not initialized".into()))
        }
        "tools/list" => {
            let offset = cursor(params)?;
            Ok(json!({"tools": tools.get(offset..).unwrap_or_default()}))
        }
        "tools/call" => call_tool(params, tools, session),
        "resources/list" | "resources/templates/list" | "prompts/list" => {
            cursor(params)?;
            let field = match method {
                "resources/list" => "resources",
                "resources/templates/list" => "resourceTemplates",
                _ => "prompts",
            };
            Ok(json!({(field): []}))
        }
        "resources/read" => {
            let uri = required_string(method, params, "uri")?;
            Err((METHOD_NOT_FOUND, format!("resource not found: {uri}")))
        }
        "prompts/get" => {
            let name = required_string(method, params, "name")?;
            Err((METHOD_NOT_FOUND, format!("prompt not found: {name}")))
        }
        "completion/complete" => Err((
            METHOD_NOT_FOUND,
            "completion is not enabled on this server".into(),
        )),
        "logging/setLevel" => Err((METHOD_NOT_FOUND, "logging capability is not enabled".into())),
        _ => Err((METHOD_NOT_FOUND, format!("method not found: {method}"))),
    }
}

fn required_string<'a>(method: &str, params: &'a Value, key: &str) -> Result<&'a str, RpcError> {
    params[key].as_str().ok_or_else(|| {
        (
            INVALID_PARAMS,
            format!("invalid {method} params: '{key}' must be a string"),
        )
    })
}

fn initialize(params: &Value, initialized: &mut bool) -> Result<Value, RpcError> {
    required_string("initialize", params, "protocolVersion")?;
    required_string("initialize", &params["clientInfo"], "name")?;
    required_string("initialize", &params["clientInfo"], "version")?;
    if !params["capabilities"].is_object() {
        return Err((
            INVALID_PARAMS,
            "invalid initialize params: 'capabilities' must be an object".into(),
        ));
    }
    if *initialized {
        return Err((INVALID_REQUEST, "already initialized".into()));
    }
    *initialized = true;
    Ok(json!({
        "protocolVersion": "2025-11-25",
        "capabilities": {"tools": {}},
        "serverInfo": {
            "name": "f3rt-tool",
            "version": "1.0.0",
            "description": "Taito F3 recompiled runtime machine",
        },
        "instructions": INSTRUCTIONS,
    }))
}

fn cursor(params: &Value) -> Result<usize, RpcError> {
    match &params["cursor"] {
        Value::Null => Ok(0),
        Value::String(text) if text.is_empty() => Ok(0),
        Value::String(text) => {
            if text.len() <= 20
                && text.bytes().all(|byte| byte.is_ascii_digit())
                && let Ok(offset) = text.parse()
            {
                return Ok(offset);
            }
            Err((INVALID_PARAMS, format!("invalid pagination cursor: {text}")))
        }
        _ => Err((
            INVALID_PARAMS,
            "invalid params: cursor must be a string".into(),
        )),
    }
}

fn call_tool(
    params: &Value,
    tools: &[Value],
    session: &mut Session<'_>,
) -> Result<Value, RpcError> {
    let name = required_string("tools/call", params, "name")?;
    let tool = tools
        .iter()
        .find(|tool| tool["name"].as_str() == Some(name))
        .ok_or_else(|| (METHOD_NOT_FOUND, format!("tool not found: {name}")))?;
    if !params["task"].is_null() {
        return Err((
            INVALID_REQUEST,
            "tasks/tools/call: server has not enabled the tasks capability".into(),
        ));
    }
    let args = Args(&params["arguments"]);
    let result = args
        .reject_unknown(&tool["inputSchema"]["properties"])
        .and_then(|()| session.call(name, &args));
    match result {
        Ok((structured, png)) => {
            let mut content = Vec::with_capacity(if png.is_some() { 2 } else { 1 });
            if let Some(png) = png {
                let data = base64::engine::general_purpose::STANDARD.encode(png);
                let mut image = json!({"type": "image", "mimeType": "image/png"});
                image["data"] = Value::String(data);
                content.push(image);
            }
            let mut text = json!({"type": "text"});
            text["text"] = Value::String(structured.to_string());
            content.push(text);
            Ok(Value::Object(
                [
                    ("content".into(), Value::Array(content)),
                    ("structuredContent".into(), structured),
                ]
                .into_iter()
                .collect(),
            ))
        }
        Err(error) => Ok(json!({"content": [{"type": "text", "text": error}], "isError": true})),
    }
}

fn tool(name: &str, description: &str, properties: Value) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": {
            "type": "object",
            "properties": properties,
            "required": [],
            "additionalProperties": false,
        },
    })
}

fn tools() -> Vec<Value> {
    let unsigned = json!({
        "type": ["integer", "string"],
        "minimum": 0,
        "pattern": r"^(0[xX][0-9a-fA-F]+|\$[0-9a-fA-F]+|[0-9]+)$",
        "description": "An unsigned integer or a hex string such as \"0x400000\" or \"$400000\".",
    });
    vec![
        tool(
            "init",
            "Build (or rebuild) the machine from a ROM set and boot it to frame 0. Replaces any running machine and \
             clears the saved-state slots. All arguments default to the server's startup options.",
            json!({
                "rom_dir": {"type": "string", "description": "Directory holding the ROM set files."},
                "set": {"type": "string", "description": "ROM set name."},
                "game_video": {"type": "boolean", "description": "true: game renderer (default); false: FDP-oracle scanout."},
                "sprite_writers": {"type": "boolean", "description": "Record the PC that last wrote each sprite RAM slot."},
                "video_diff": {"type": "boolean", "description": "Also build the FDP oracle so `step` and `video_diff` can compare layers."},
                "eeprom": {"type": "string", "description": "EEPROM image to load; a missing file means factory contents."},
            }),
        ),
        tool(
            "shutdown",
            "Destroy the machine and release the audio board and EEPROM. `init` builds a new one.",
            json!({}),
        ),
        tool(
            "reset",
            "Reset the CPU and devices (the audio clock keeps running). Returns frame, pc and state_crc.",
            json!({}),
        ),
        tool(
            "step",
            "Run N emulated frames. Returns frame/pc/step counters, frame_crc and state_crc, and audio counters. \
             Stops early if the CPU halts (unless stop_on_halt is false). With video_diff:true the FDP comparison only \
             runs once the frame reaches video_diff_min_frame (default 600, where the oracle becomes meaningful); earlier \
             frames are skipped and reported as video_diff_skipped / video_diff_skipped_frames, never as a failure.",
            json!({
                "frames": {"type": "integer", "minimum": 0, "default": 1},
                "audio": {"type": "string", "enum": ["discard", "capture", "wav"],
                          "description": "discard (default): count only; capture: return PCM as base64 (<= 6 MiB); wav: write wav_path."},
                "wav_path": {"type": "string", "description": "Output file for audio:\"wav\"."},
                "video_diff": {"type": "boolean", "description": "Compare layers with the FDP oracle after each frame (needs init video_diff:true)."},
                "video_layer_mask": {"type": "integer", "minimum": 1, "maximum": 511, "default": 511,
                                     "description": "Layers to compare: PF0..3, SP0..3, text (bits 0..8)."},
                "video_diff_min_frame": {"type": "integer", "minimum": 0, "default": VIDEO_DIFF_MIN_FRAME,
                                         "description": "First frame that is compared; earlier frames are skipped."},
                "stop_on_halt": {"type": "boolean", "default": true},
                "crc": {"type": "boolean", "default": true, "description": "Include frame_crc and state_crc."},
            }),
        ),
        tool(
            "set_input",
            "Set controller and system inputs. `mask` with `pressed` presses/releases buttons of `port`; `inputs` sets all \
             six port words; `system_inputs` is the coin/service/test byte (active low).",
            json!({
                "port": {"type": "integer", "minimum": 0, "maximum": 5, "default": 0,
                         "description": "Port for `mask`; only valid together with `mask`."},
                "mask": unsigned,
                "pressed": {"type": "boolean", "default": true, "description": "Only valid together with `mask`."},
                "system_inputs": unsigned,
                "inputs": {"type": "array", "items": unsigned, "maxItems": 6},
            }),
        ),
        tool(
            "regs",
            "Read the main CPU registers (pc, sr, d0-d7, a0-a7, usp/isp/msp, vbr, caches). Pending lazy flags are flushed \
             on a copy, so state_crc is unchanged.",
            json!({}),
        ),
        tool(
            "read",
            "Read memory in exactly one shape. Scalar: `addr` + optional `size` (1|2|4 or b|w|l) returns `value`. Byte run: \
             `addr` + `length` through the bus (no `size`). Region: `region` (ram, graphics, palette, control, shared, \
             sprite_writers) + optional offset/length returns hex (no `addr`/`size`). `{}` or mixed shapes are rejected. \
             Addresses are 32-bit and accesses must not wrap past 0xffffffff.",
            json!({
                "addr": unsigned,
                "size": {"type": ["integer", "string"], "default": 1},
                "length": unsigned,
                "region": {"type": "string", "enum": ["ram", "graphics", "palette", "control", "shared", "sprite_writers"]},
                "offset": unsigned,
            }),
        ),
        tool(
            "write",
            "Write memory through the bus (hardware side effects apply, state_crc changes) in exactly one shape. Scalar: \
             `addr` + optional `size` + `value` (must fit the size). Bytes: `addr` + `hex` (no size/value). Region: `region` \
             (ram, graphics, palette, control, shared) + optional `offset` + `hex` (no addr/size/value). `{}` or mixed shapes \
             are rejected.",
            json!({
                "addr": unsigned,
                "size": {"type": ["integer", "string"], "default": 1},
                "value": unsigned,
                "hex": {"type": "string", "description": "Bytes as hex digits."},
                "region": {"type": "string", "enum": ["ram", "graphics", "palette", "control", "shared"]},
                "offset": unsigned,
            }),
        ),
        tool(
            "crc",
            "CRC32 of the current frame (frame_crc) and of the full machine state (state_crc).",
            json!({}),
        ),
        tool(
            "audio_stats",
            "Audio board performance counters and the output sample rate.",
            json!({}),
        ),
        tool(
            "save_state",
            "Checkpoint the machine (CPU, RAM, devices, input words and system_inputs; not the audio synth voices): into an \
             in-memory `slot`, a `path` file (.f3s: header with ROM CRCs, size and CRC, then the state), and/or inline base64 \
             (the raw state of this session).",
            json!({"slot": {"type": "string"}, "path": {"type": "string"}, "inline": {"type": "boolean", "default": false}}),
        ),
        tool(
            "load_state",
            "Restore a checkpoint from exactly one of `slot`, `path` (.f3s) or `base64`. Input words and system_inputs are \
             part of the state and are restored with it. The load is atomic: a corrupt, incompatible or wrong-size state is \
             rejected and the machine is left unchanged.",
            json!({"slot": {"type": "string"}, "path": {"type": "string"}, "base64": {"type": "string"}}),
        ),
        tool(
            "screenshot",
            "Capture the current native frame. Returns an image/png content block plus metadata (width, height, frame_crc). \
             `path` also writes a file (.bmp for BMP, anything else PNG).",
            json!({"path": {"type": "string"}}),
        ),
        tool(
            "sprites",
            "Decode the sprite list the way the chip walks it: entries (tile, colour, x/y, scale, control, notes), a summary \
             (commands, jumps, bank switches, end slot) and, when init used sprite_writers, writer PCs (`writers` per 16-byte \
             slot and `writer_pc` per entry). Follows the renderer's walker (crates/f3rt-video/src/decode.rs): command entries \
             switch bank/flipscreen for the entries after them, jumps are followed, and an entry is `drawn` only if its tile \
             is non-zero and it survives the scanout-crop cull (`culled` marks the rest). `x`/`y` are the coordinates as \
             drawn (flipscreen applied), `raw_x`/`raw_y` before the mirror; `flip_x`/`flip_y` are inverted under \
             flipscreen. The walk starts from `start_bank`/`start_flipscreen` (the renderer carries these across frames; \
             summary.end_state is the state it ends in) and visits at most `limit` <= 1024 entries, the renderer's budget. \
             Only drawn entries are listed unless drawn_only is false. `raw` adds the 64 KiB sprite RAM as hex.",
            json!({
                "drawn_only": {"type": "boolean", "default": true},
                "start_bank": {"type": "integer", "enum": [0, 1], "default": 0},
                "start_flipscreen": {"type": "boolean", "default": false},
                "limit": {"type": "integer", "minimum": 1, "maximum": 1024, "default": 1024,
                          "description": "Most list entries to visit (the renderer's budget is 1024)."},
                "raw": {"type": "boolean", "default": false},
            }),
        ),
        tool(
            "video_diff",
            "Compare the game renderer's layers with the FDP oracle for the current frame (needs init video_diff:true). \
             Below `min_frame` (default 600, where the oracle becomes meaningful) the comparison is skipped and the result \
             has skipped:true, ok:null.",
            json!({
                "layer_mask": {"type": "integer", "minimum": 1, "maximum": 511, "default": 511},
                "min_frame": {"type": "integer", "minimum": 0, "default": VIDEO_DIFF_MIN_FRAME},
            }),
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsigned_arguments_are_strict_and_checked_at_the_destination_width() {
        for value in [
            json!(255),
            json!("255"),
            json!("0xFF"),
            json!("0XFF"),
            json!("$ff"),
        ] {
            assert_eq!(number::<u8>(&value, "byte"), Ok(255));
        }
        for value in [
            json!("-0"),
            json!("+1"),
            json!(" 1"),
            json!("0x"),
            json!("$1_0"),
            json!("1junk"),
        ] {
            assert!(
                number::<u8>(&value, "byte")
                    .unwrap_err()
                    .contains("not an unsigned number")
            );
        }
        for value in [json!(256), json!("$100"), json!("18446744073709551616")] {
            assert!(
                number::<u8>(&value, "byte")
                    .unwrap_err()
                    .contains("maximum 255")
            );
        }
        assert_eq!(
            number::<u64>(&json!("18446744073709551615"), "n"),
            Ok(u64::MAX)
        );
        assert_eq!(
            number::<u64>(&json!(-1), "n"),
            Err("'n' must not be negative".into())
        );
        assert!(number::<u64>(&json!(1.0), "n").is_err());
    }
}
