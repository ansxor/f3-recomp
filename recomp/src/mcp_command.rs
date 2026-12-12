//! `f3recomp mcp`: one MCP server (stdio) for static analysis of a game's ROM and for a live runtime.
//!
//! Static tools run in this process. `session_open` spawns `build/<game>/f3rt-tool mcp` and bridges its
//! tools as `rt_<name>`, emitting `notifications/tools/list_changed`. See `runtime_bridge`.

use crate::runtime_bridge::{self, Bridge, PROTOCOL_VERSION, Session, TOOL_PREFIX};
use crate::static_tools::{self, safe_game};
use crate::tool_support::{
    Cancel, ToolError, bool_prop, check_known, error_result, int_prop, object_schema, protect,
    string_arg, string_array_prop, string_prop, structured,
};
use f3recomp::api;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fs::File;
use std::io::{self, BufRead, Write};
use std::os::fd::FromRawFd;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const SERVER_NAME: &str = "f3recomp";
const SERVER_VERSION: &str = "1.0.0";

const INSTRUCTIONS: &str = "Taito F3 reverse-engineering server for one repository checkout.\n\
   \n\
   Static analysis (works from games/<game>/config.toml and roms/<game>, or explicit config + rom_dir): rom_read, \
   disasm, inspect, xref, flow, coverage, check_irq, decisions, lower, profile_merge. Pass game=<id> for the \
   repository layout; results are JSON in structuredContent.\n\
   \n\
   Live runtime: session_open(game) spawns build/<game>/f3rt-tool mcp, boots the game, and dynamically registers \
   the runtime's tools as rt_<name> (rt_step, rt_regs, rt_read, rt_write, rt_set_input, rt_screenshot, rt_sprites, \
   rt_save_state, rt_load_state, rt_crc, ...), each with an optional session_id. This server then sends \
   notifications/tools/list_changed: refresh (re-run tools/list) after session_open and after session_close. Clients \
   that ignore list_changed can start the server with --game <game> so the rt_* tools are listed from the start. \
   rt_read and rt_write accept a5+0x... / a5-0x... addresses, resolved from the game's config.\n\
   \n\
   Stale runtimes: if build/<game>/f3rt-tool is rebuilt (or replaced or removed) while a session is open, every \
   rt_* call returns an error instead of running old code. Call session_close, then session_open again. \
   session_list shows whether each session's binary is fresh or stale. Close sessions when done: each owns a \
   live machine.\n\
   \n\
   One-shot runs without a session: gameplay, sprite_check and motion run `f3rt-tool <command> --json` fresh per \
   call (they can take minutes).";

const SESSION_OPEN_DESCRIPTION: &str = "Open a live runtime session: spawns build/<game>/f3rt-tool mcp, boots the game from its ROMs, and dynamically \
   registers the runtime's tools as rt_<name> (rt_step, rt_regs, rt_read, rt_write, rt_screenshot, rt_sprites, ...) \
   with an optional session_id. Emits notifications/tools/list_changed: refresh your tool list after this call (or \
   start f3recomp mcp with --game <game> to have the rt_* tools listed from the start). The binary's mtime, inode \
   and size are recorded now; if build/<game>/f3rt-tool is rebuilt on disk while the session is open, every rt_* \
   call returns an error until you session_close and session_open again.";

const SESSION_CLOSE_DESCRIPTION: &str = "Close a runtime session (default: the most recently opened): ends its f3rt-tool process, which frees the machine. \
   When no session remains the rt_* tools are unregistered (unless pinned by --game) and \
   notifications/tools/list_changed is emitted, so refresh your tool list afterwards. Use this to recover from a \
   stale-binary error, then call session_open again.";

const SESSION_LIST_DESCRIPTION: &str = "List the open runtime sessions: id, game, binary path, ROM directory, process state, and whether the binary on \
   disk is fresh (unchanged since the session opened), stale (rebuilt or replaced: rt_* calls are refused) or \
   missing.";

const JSON_RPC_INVALID_REQUEST: i64 = -32600;
const JSON_RPC_METHOD_NOT_FOUND: i64 = -32601;
const JSON_RPC_INVALID_PARAMS: i64 = -32602;
const JSON_RPC_INTERNAL_ERROR: i64 = -32603;

/// MCP protocol versions this server speaks, newest first.
const SUPPORTED_PROTOCOL_VERSIONS: [&str; 4] =
    [PROTOCOL_VERSION, "2025-06-18", "2025-03-26", "2024-11-05"];

/// A requested version we support is answered as is; otherwise the server answers with its latest.
fn negotiate_protocol_version(requested: &str) -> &'static str {
    SUPPORTED_PROTOCOL_VERSIONS
        .iter()
        .find(|version| **version == requested)
        .copied()
        .unwrap_or(SUPPORTED_PROTOCOL_VERSIONS[0])
}

/// The methods this server's protocol layer knows: a request for an unimplemented one is not-found, a request
/// for `tools/call` that fails to parse has bad params.
fn is_known_method(method: &str) -> bool {
    matches!(
        method,
        "initialize"
            | "resources/list"
            | "resources/read"
            | "resources/subscribe"
            | "resources/unsubscribe"
            | "resources/templates/list"
            | "prompts/list"
            | "prompts/get"
            | "tools/list"
            | "tools/call"
            | "sampling/createMessage"
            | "elicitation/create"
            | "logging/setLevel"
            | "completion/complete"
            | "roots/list"
            | "ping"
    )
}

// ---- the wire ----

/// Stdout belongs to the MCP transport: it gets a private duplicate of fd 1, and fd 1 itself now points at
/// stderr, so a stray print can never corrupt the framing.
fn take_stdout() -> io::Result<File> {
    io::stdout().flush()?;
    // SAFETY: plain fd duplication; the returned descriptor is owned by the `File` built below.
    let duplicate = unsafe { libc::fcntl(libc::STDOUT_FILENO, libc::F_DUPFD_CLOEXEC, 3) };
    if duplicate < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: both descriptors are open.
    if unsafe { libc::dup2(libc::STDERR_FILENO, libc::STDOUT_FILENO) } < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `duplicate` is a fresh descriptor nothing else owns.
    Ok(unsafe { File::from_raw_fd(duplicate) })
}

/// The transport's writing side: several threads answer at once, one packet at a time on stdout.
struct Output {
    file: Mutex<File>,
    initialized: AtomicBool,
}

impl Output {
    fn send(&self, message: &Value) {
        let mut bytes = message.to_string().into_bytes();
        bytes.push(b'\n');
        let mut file = self
            .file
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Err(error) = file.write_all(&bytes).and_then(|()| file.flush()) {
            eprintln!("cannot write to the client: {error}");
        }
    }

    fn respond(&self, id: &Value, result: Value) {
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "result": result }));
    }

    fn fail(&self, id: &Value, code: i64, message: &str) {
        self.send(
            &json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } }),
        );
    }

    /// Not before the handshake: a client has not asked for the list yet, and will see the current one.
    fn announce_tools_changed(&self) {
        if self.initialized.load(Ordering::SeqCst) {
            self.send(&json!({ "jsonrpc": "2.0", "method": "notifications/tools/list_changed" }));
        }
    }
}

// ---- the tool table ----

type Run = Box<dyn Fn(&Value, &Cancel) -> Option<Value> + Send + Sync>;
type ManagedRun = Box<dyn Fn(&Value, &Cancel) -> Result<Value, ToolError> + Send + Sync>;

struct Entry {
    descriptor: Value,
    run: Run,
}

fn tool_descriptor(name: &str, description: &str, schema: &Value) -> Value {
    json!({ "name": name, "description": description, "inputSchema": schema })
}

fn session_json(bridge: &Bridge, session: &Session) -> Value {
    json!({
        "session_id": session.id,
        "game": session.game,
        "binary": bridge.relative(&session.binary),
        "rom_dir": session.rom_dir(),
        "alive": !session.conn.is_dead(),
        "binary_status": session.binary_status().name(),
        // The session a call without session_id goes to: the newest one whose child is alive.
        "active": bridge.is_active(session),
    })
}

fn sessions_json(bridge: &Bridge) -> Value {
    Value::Array(
        bridge
            .sessions()
            .iter()
            .map(|session| session_json(bridge, session))
            .collect(),
    )
}

fn tool_names(bridge: &Bridge) -> Value {
    Value::Array(
        bridge
            .runtime_tools()
            .iter()
            .map(|tool| tool.get("name").cloned().unwrap_or(Value::Null))
            .collect(),
    )
}

fn one_shot_schema(extra: Vec<(&str, Value)>) -> Value {
    let mut properties = vec![
        (
            "game",
            string_prop("Game id; runs build/<game>/f3rt-tool with the ROMs in roms/<game>."),
        ),
        (
            "rom_dir",
            string_prop("ROM directory (default roms/<game>)."),
        ),
        ("set", string_prop("ROM set name.")),
        ("frames", int_prop("Number of frames to advance.")),
        ("seed", int_prop("PRNG seed for the input schedule.")),
        (
            "args",
            string_array_prop(
                "Further f3rt-tool flags, passed verbatim (see f3rt-tool <command> --help).",
            ),
        ),
        (
            "tool_path",
            string_prop("Use this f3rt-tool binary instead of build/<game>/f3rt-tool."),
        ),
    ];
    properties.extend(extra);
    object_schema(&["game"], properties)
}

/// Entries are built once; the stateful ones close over the bridge and the notification flag.
fn entries(bridge: &Arc<Bridge>, notify: &Arc<AtomicBool>) -> Vec<Entry> {
    let mut table: Vec<Entry> = Vec::new();
    for tool in static_tools::all() {
        let descriptor = tool_descriptor(tool.name, tool.description, &tool.schema);
        let bridge = Arc::clone(bridge);
        table.push(Entry {
            descriptor,
            run: Box::new(move |args, _| tool.run(&bridge.root, &bridge.api, args)),
        });
    }

    let managed = |name: &str, description: &str, schema: Value, run: ManagedRun| -> Entry {
        let descriptor = tool_descriptor(name, description, &schema);
        Entry {
            descriptor,
            run: Box::new(move |args, cancel| {
                protect(|| {
                    check_known(&schema, args)?;
                    run(args, cancel)
                })
            }),
        }
    };

    {
        let bridge = Arc::clone(bridge);
        let notify = Arc::clone(notify);
        table.push(managed(
            "session_open",
            SESSION_OPEN_DESCRIPTION,
            object_schema(
                &["game"],
                vec![
                    ("game", string_prop("Game id; the runtime is build/<game>/f3rt-tool and the ROMs roms/<game>.")),
                    ("rom_dir", string_prop("ROM directory (default roms/<game>).")),
                    ("set", string_prop("ROM set name passed to the runtime's init (default: the build's game).")),
                    ("game_video", bool_prop("true: game renderer (default); false: FDP-oracle scanout.")),
                    ("sprite_writers", bool_prop("Record the PC that last wrote each sprite RAM slot.")),
                    ("video_diff", bool_prop("Also build the FDP oracle so rt_step/rt_video_diff can compare layers.")),
                    ("eeprom", string_prop("EEPROM image to load at init.")),
                    ("tool_path", string_prop("Use this f3rt-tool binary instead of build/<game>/f3rt-tool.")),
                    ("session_id", string_prop("Name for the session (default: the game id).")),
                ],
            ),
            Box::new(move |args, cancel| {
                let (session, init) = bridge.open_session(args, cancel)?;
                notify.store(true, Ordering::SeqCst);
                Ok(structured(
                    json!({
                        "session_id": session.id,
                        "game": session.game,
                        "binary": bridge.relative(&session.binary),
                        "rom_dir": session.rom_dir(),
                        "init": init.unwrap_or(Value::Null),
                        "runtime_tools": tool_names(&bridge),
                        "tools_list_changed": true,
                        "note": "notifications/tools/list_changed was sent: refresh the tool list to see the rt_* tools.",
                    }),
                    None,
                ))
            }),
        ));
    }
    {
        let bridge = Arc::clone(bridge);
        let notify = Arc::clone(notify);
        table.push(managed(
            "session_close",
            SESSION_CLOSE_DESCRIPTION,
            object_schema(
                &[],
                vec![(
                    "session_id",
                    string_prop("Session to close (default: the most recently opened)."),
                )],
            ),
            Box::new(move |args, _| {
                let session =
                    bridge.find_session_to_close(string_arg("session_id", args)?.as_deref())?;
                let status = bridge.close_session(&session);
                notify.store(true, Ordering::SeqCst);
                Ok(structured(
                    json!({
                        "closed": session.id,
                        "process": runtime_bridge::exit_text(status),
                        "remaining": sessions_json(&bridge),
                        "runtime_tools": tool_names(&bridge),
                        "tools_list_changed": true,
                    }),
                    None,
                ))
            }),
        ));
    }
    {
        let bridge = Arc::clone(bridge);
        table.push(managed(
            "session_list",
            SESSION_LIST_DESCRIPTION,
            object_schema(&[], vec![]),
            Box::new(move |_, _| {
                Ok(structured(
                    json!({ "sessions": sessions_json(&bridge), "pinned_tools": bridge.has_pinned() }),
                    None,
                ))
            }),
        ));
    }
    let one_shots: [(&str, &str); 3] = [
        (
            "gameplay",
            "Run `f3rt-tool gameplay --json`: the deterministic strict-native seeded gameplay regression harness (default \
             40000 frames; can take minutes). Fresh process per call; no session needed. Returns the harness's JSON \
             result (frame/state CRCs, status) and the exit code.",
        ),
        (
            "sprite_check",
            "Run `f3rt-tool sprite-check --json`: sprite-group coverage, and a check that emulated state is identical with \
             sprite groups on and off. Fresh process per call.",
        ),
        (
            "motion",
            "Run `f3rt-tool motion --json`: the strict-native seeded temporal GPU motion proof. Fresh process per call.",
        ),
    ];
    for (name, description) in one_shots {
        let bridge = Arc::clone(bridge);
        let command = name.replace('_', "-");
        table.push(managed(
            name,
            description,
            one_shot_schema(Vec::new()),
            Box::new(move |args, cancel| bridge.run_one_shot(&command, args, cancel)),
        ));
    }
    table
}

// ---- the server ----

struct Server {
    bridge: Arc<Bridge>,
    out: Arc<Output>,
    table: Vec<Entry>,
    index: HashMap<String, usize>,
    notify: Arc<AtomicBool>,
    /// Set once the `--game` discovery has finished (or when there is none).
    pin_done: Arc<(Mutex<bool>, Condvar)>,
    /// Cancellation of the tools/call requests still running, by request id.
    inflight: Mutex<HashMap<String, Cancel>>,
}

fn unknown_tool_message(name: &str) -> String {
    if name.starts_with(TOOL_PREFIX) {
        format!(
            "unknown tool {name:?}: no runtime session is open. Call session_open (then refresh the tool list), or start \
             f3recomp mcp with --game."
        )
    } else {
        format!("unknown tool {name:?}")
    }
}

impl Server {
    fn runtime_tool_name<'a>(&self, name: &'a str) -> Option<&'a str> {
        let tool = name.strip_prefix(TOOL_PREFIX)?;
        self.bridge.has_pinned_or_session_tool(tool).then_some(tool)
    }

    fn wait_for_pin(&self) {
        let (done, changed) = &*self.pin_done;
        let guard = done.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        // Wait briefly for background --game discovery so clients that call tools/list right after initialize
        // and ignore list_changed see the pinned rt_* tools on their first listing, without hanging on a stall.
        drop(changed.wait_timeout_while(guard, Duration::from_secs(2), |done| !*done));
    }

    fn handle_initialize(&self, id: &Value, params: &Value) {
        let Some(requested) = params.get("protocolVersion").and_then(Value::as_str) else {
            self.out.fail(
                id,
                JSON_RPC_INVALID_PARAMS,
                "initialize: \"protocolVersion\" must be a string",
            );
            return;
        };
        self.out.initialized.store(true, Ordering::SeqCst);
        self.out.respond(
            id,
            json!({
                "protocolVersion": negotiate_protocol_version(requested),
                "capabilities": { "tools": { "listChanged": true } },
                "serverInfo": { "name": SERVER_NAME, "version": SERVER_VERSION },
                "instructions": INSTRUCTIONS,
            }),
        );
    }

    fn handle_tools_list(&self, id: &Value) {
        self.wait_for_pin();
        let mut tools: Vec<Value> = self
            .table
            .iter()
            .map(|entry| entry.descriptor.clone())
            .collect();
        tools.extend(self.bridge.runtime_tools());
        self.out.respond(id, json!({ "tools": tools }));
    }

    /// Request-level validation the protocol layer cannot express: a tools/call for a tool that does not
    /// exist, or whose arguments are not an object, is invalid params (-32602). Tool failures stay `isError`
    /// results.
    fn handle_tools_call(self: &Arc<Self>, id: &Value, params: &Value) {
        let Some(name) = params.get("name").and_then(Value::as_str) else {
            self.out.fail(
                id,
                JSON_RPC_INVALID_PARAMS,
                "tools/call: \"name\" must be a string",
            );
            return;
        };
        let args = match params.get("arguments") {
            None => json!({}),
            Some(args @ (Value::Object(_) | Value::Null)) => args.clone(),
            Some(_) => {
                self.out.fail(
                    id,
                    JSON_RPC_INVALID_PARAMS,
                    "tools/call: \"arguments\" must be an object",
                );
                return;
            }
        };
        let name = name.to_string();
        if !self.index.contains_key(&name) && self.runtime_tool_name(&name).is_none() {
            self.out
                .fail(id, JSON_RPC_INVALID_PARAMS, &unknown_tool_message(&name));
            return;
        }
        // Only tools/call can block (a bridged call waits on a child, a one-shot runs for minutes), so each
        // runs in its own thread while the reader keeps going: ping, tools/list, notifications/cancelled and
        // the end of input are never held up by a running call.
        let cancel = Cancel::new();
        let key = id.to_string();
        lock_map(&self.inflight).insert(key.clone(), cancel.clone());
        let server = Arc::clone(self);
        let id = id.clone();
        thread::spawn(move || {
            let outcome = catch_unwind(AssertUnwindSafe(|| server.run_tool(&name, &args, &cancel)));
            lock_map(&server.inflight).remove(&key);
            let notified = server.notify.swap(false, Ordering::SeqCst);
            match outcome {
                Ok(Some(result)) if !cancel.is_cancelled() => server.out.respond(&id, result),
                Ok(_) => {}
                Err(panic) => {
                    let why = panic
                        .downcast_ref::<String>()
                        .map(String::as_str)
                        .or_else(|| panic.downcast_ref::<&str>().copied())
                        .unwrap_or("internal error");
                    eprintln!("tools/call failed: {why}");
                    server.out.fail(&id, JSON_RPC_INTERNAL_ERROR, why);
                }
            }
            // The response goes first: a client that refetches on the notification must see the new list.
            if notified {
                server.out.announce_tools_changed();
            }
        });
    }

    fn run_tool(&self, name: &str, args: &Value, cancel: &Cancel) -> Option<Value> {
        if let Some(entry) = self.index.get(name).map(|at| &self.table[*at]) {
            return (entry.run)(args, cancel);
        }
        match self.runtime_tool_name(name) {
            Some(tool) => protect(|| self.bridge.call_runtime(tool, args, cancel)),
            None => Some(error_result(unknown_tool_message(name))),
        }
    }

    fn cancel_request(&self, params: &Value) {
        let Some(request_id) = params
            .get("requestId")
            .filter(|id| id.is_string() || id.is_number())
        else {
            return;
        };
        if let Some(cancel) = lock_map(&self.inflight).remove(&request_id.to_string()) {
            cancel.cancel();
        }
    }

    fn handle_request(self: &Arc<Self>, id: &Value, method: &str, params: &Value) {
        match method {
            "initialize" => self.handle_initialize(id, params),
            "ping" => self.out.respond(id, json!({})),
            _ if !is_known_method(method) => {
                self.out.fail(
                    id,
                    JSON_RPC_METHOD_NOT_FOUND,
                    &format!("method not found: {method}"),
                );
            }
            _ if !self.out.initialized.load(Ordering::SeqCst) => {
                self.out.fail(
                    id,
                    JSON_RPC_INVALID_REQUEST,
                    "the server is not initialized",
                );
            }
            "tools/list" => self.handle_tools_list(id),
            "tools/call" => self.handle_tools_call(id, params),
            _ => self.out.fail(
                id,
                JSON_RPC_METHOD_NOT_FOUND,
                &format!("method not found: {method}"),
            ),
        }
    }

    fn handle_notification(&self, method: &str, params: &Value) {
        match method {
            "notifications/initialized" => self.out.initialized.store(true, Ordering::SeqCst),
            "notifications/cancelled" => self.cancel_request(params),
            _ => {}
        }
    }

    /// Reads packets until EOF. A bad line or an unsupported request must not end the server.
    fn serve(self: &Arc<Self>) {
        let mut stdin = io::stdin().lock();
        let mut line = Vec::new();
        let mut failures = 0;
        loop {
            line.clear();
            match stdin.read_until(b'\n', &mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
            let text = String::from_utf8_lossy(&line);
            let text = text.trim();
            if text.is_empty() {
                continue;
            }
            let packet: Option<Value> = serde_json::from_str(text).ok().filter(is_packet);
            let Some(packet) = packet else {
                eprintln!("ignoring a malformed line");
                failures += 1;
                if failures > 3 {
                    break;
                }
                continue;
            };
            failures = 0;
            let params = packet.get("params").cloned().unwrap_or(Value::Null);
            match (
                packet.get("method").and_then(Value::as_str),
                packet.get("id").filter(|id| !id.is_null()),
            ) {
                (Some(method), Some(id)) => self.handle_request(id, method, &params),
                (Some(method), None) => self.handle_notification(method, &params),
                (None, _) => eprintln!("ignoring a message: this server sends no requests"),
            }
        }
    }

    /// End of input: nobody is left to answer, so stop whatever is still running, then end every child.
    fn finish(&self) {
        self.bridge.shutdown.cancel();
        for cancel in lock_map(&self.inflight).values() {
            cancel.cancel();
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        while !lock_map(&self.inflight).is_empty() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        // Every open session owns a child process: end them cleanly.
        for session in self.bridge.sessions() {
            self.bridge.close_session(&session);
        }
        self.bridge.kill_all();
    }
}

fn lock_map<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// A JSON-RPC message: an object with a method, or a response.
fn is_packet(value: &Value) -> bool {
    value.as_object().is_some_and(|message| {
        message.contains_key("method")
            || message.contains_key("result")
            || message.contains_key("error")
    })
}

/// Lists the runtime's tools from a throwaway child, so a client that ignores list_changed still sees them.
/// Bounded by the handshake timeout; runs beside the server, so a slow child never delays `initialize`.
fn pin_game(bridge: &Arc<Bridge>, out: &Output, game: &str) {
    let discovered = (|| {
        safe_game(game)?;
        let binary = bridge.resolve_binary(game, None)?;
        let conn = bridge.spawn(&binary, &["mcp", "--no-init"])?;
        let tools = match bridge.handshake(&conn, &bridge.shutdown) {
            Ok(tools) => tools,
            Err(error) => {
                bridge.abort_child(&conn);
                return Err(error);
            }
        };
        bridge.shutdown_child(&conn, Duration::from_secs(10));
        Ok(tools)
    })();
    match discovered {
        Ok(tools) => {
            if bridge.set_pinned(tools) {
                out.announce_tools_changed();
            }
        }
        Err(ToolError::Message(message)) => eprintln!("f3recomp mcp: --game {game}: {message}"),
        Err(ToolError::Cancelled) => {}
    }
}

pub fn run(root: String, game: Option<String>) -> f3recomp::Result<()> {
    let file = take_stdout()?;
    let out = Arc::new(Output {
        file: Mutex::new(file),
        initialized: AtomicBool::new(false),
    });
    let announcer = Arc::clone(&out);
    let bridge = Bridge::new(
        root,
        Arc::new(Mutex::new(api::Session::new())),
        Box::new(move || announcer.announce_tools_changed()),
    );
    let notify = Arc::new(AtomicBool::new(false));
    let table = entries(&bridge, &notify);
    let index = table
        .iter()
        .enumerate()
        .filter_map(|(at, entry)| Some((entry.descriptor.get("name")?.as_str()?.to_string(), at)))
        .collect();
    let pin_done = Arc::new((Mutex::new(game.is_none()), Condvar::new()));
    let server = Arc::new(Server {
        bridge: Arc::clone(&bridge),
        out: Arc::clone(&out),
        table,
        index,
        notify,
        pin_done: Arc::clone(&pin_done),
        inflight: Mutex::new(HashMap::new()),
    });
    if let Some(game) = game {
        let bridge = Arc::clone(&bridge);
        let out = Arc::clone(&out);
        thread::spawn(move || {
            pin_game(&bridge, &out, &game);
            let (done, changed) = &*pin_done;
            *lock_map(done) = true;
            changed.notify_all();
        });
    }
    server.serve();
    server.finish();
    Ok(())
}
