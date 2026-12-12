//! The runtime side of `f3recomp mcp`: an MCP client that spawns `build/<game>/f3rt-tool mcp` sessions and
//! bridges their tools, plus the one-shot f3rt-tool commands.
//!
//! A session is one child process speaking MCP over its stdin/stdout. While at least one session is open (or
//! `--game` pinned the tool list) the child's tools are advertised here as `rt_<name>`, each with an optional
//! `session_id` argument. Every forwarded call first re-stats the child's binary and refuses to forward when
//! it changed on disk since the session opened.

use crate::static_tools::safe_game;
use crate::tool_support::{
    Cancel, ToolError, concat, error_result, fields, int_arg, member, parse_address, quoted,
    require_string, string_arg, string_prop, structured,
};
use f3recomp::api;
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::os::unix::process::ExitStatusExt;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

const CLIENT_VERSION: &str = "1.0.0";
pub const PROTOCOL_VERSION: &str = "2025-11-25";
pub const TOOL_PREFIX: &str = "rt_";

/// Protocol versions the runtime child may answer `initialize` with.
const SUPPORTED_PROTOCOL_VERSIONS: [&str; 4] =
    ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

/// How often a waiting call looks at its cancellation flag.
const POLL: Duration = Duration::from_millis(10);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Seconds a child may take before the bridge gives up on it: the handshake (`initialize`, `tools/list`,
/// `init`) and ordinary calls share `call`; `step` runs frames and gets longer. `F3RECOMP_MCP_TIMEOUT`
/// overrides `call` (and scales `step` to four times it).
#[derive(Clone, Copy)]
pub struct Timeouts {
    pub handshake: Duration,
    pub call: Duration,
    pub step: Duration,
}

impl Timeouts {
    pub fn from_env() -> Self {
        let seconds = std::env::var("F3RECOMP_MCP_TIMEOUT")
            .ok()
            .and_then(|text| text.trim().parse::<f64>().ok());
        match seconds {
            Some(seconds) if seconds > 0.0 && seconds.is_finite() => Timeouts {
                handshake: Duration::from_secs_f64(seconds),
                call: Duration::from_secs_f64(seconds),
                step: Duration::from_secs_f64(4.0 * seconds),
            },
            _ => Timeouts {
                handshake: Duration::from_secs(30),
                call: Duration::from_secs(30),
                step: Duration::from_secs(120),
            },
        }
    }
}

/// Everything `stat` can say about a file that changes when it is rebuilt or replaced.
#[derive(Clone, Copy, PartialEq)]
struct Fingerprint {
    dev: u64,
    ino: u64,
    size: u64,
    mtime: (i64, i64),
    ctime: (i64, i64),
}

fn fingerprint(path: &str) -> Option<Fingerprint> {
    let stat = std::fs::metadata(path).ok()?;
    Some(Fingerprint {
        dev: stat.dev(),
        ino: stat.ino(),
        size: stat.size(),
        mtime: (stat.mtime(), stat.mtime_nsec()),
        ctime: (stat.ctime(), stat.ctime_nsec()),
    })
}

#[derive(Clone, Copy, PartialEq)]
pub enum BinaryStatus {
    Fresh,
    Stale,
    Missing,
}

impl BinaryStatus {
    pub fn name(self) -> &'static str {
        match self {
            BinaryStatus::Fresh => "fresh",
            BinaryStatus::Stale => "stale",
            BinaryStatus::Missing => "missing",
        }
    }
}

// ---- exit statuses ----

const SIGNALS: &[(i32, &str)] = &[
    (libc::SIGHUP, "SIGHUP"),
    (libc::SIGINT, "SIGINT"),
    (libc::SIGQUIT, "SIGQUIT"),
    (libc::SIGILL, "SIGILL"),
    (libc::SIGTRAP, "SIGTRAP"),
    (libc::SIGABRT, "SIGABRT"),
    (libc::SIGBUS, "SIGBUS"),
    (libc::SIGFPE, "SIGFPE"),
    (libc::SIGKILL, "SIGKILL"),
    (libc::SIGUSR1, "SIGUSR1"),
    (libc::SIGSEGV, "SIGSEGV"),
    (libc::SIGUSR2, "SIGUSR2"),
    (libc::SIGPIPE, "SIGPIPE"),
    (libc::SIGALRM, "SIGALRM"),
    (libc::SIGTERM, "SIGTERM"),
    (libc::SIGCHLD, "SIGCHLD"),
    (libc::SIGCONT, "SIGCONT"),
    (libc::SIGSTOP, "SIGSTOP"),
    (libc::SIGTSTP, "SIGTSTP"),
    (libc::SIGTTIN, "SIGTTIN"),
    (libc::SIGTTOU, "SIGTTOU"),
    (libc::SIGURG, "SIGURG"),
    (libc::SIGXCPU, "SIGXCPU"),
    (libc::SIGXFSZ, "SIGXFSZ"),
    (libc::SIGVTALRM, "SIGVTALRM"),
    (libc::SIGPROF, "SIGPROF"),
    (libc::SIGSYS, "SIGSYS"),
];

/// The name of a system signal number.
fn signal_name(number: i32) -> String {
    match SIGNALS.iter().find(|(known, _)| *known == number) {
        Some((_, name)) => (*name).to_string(),
        None => format!("signal {number}"),
    }
}

pub fn exit_text(status: ExitStatus) -> String {
    match (status.code(), status.signal()) {
        (Some(code), _) => format!("exited with status {code}"),
        (None, Some(number)) => format!("killed by {} (signal {number})", signal_name(number)),
        (None, None) => "killed by an unknown signal".to_string(),
    }
}

// ---- the child connection ----

type WriteJob = (Vec<u8>, Sender<io::Result<()>>);

/// Why a request to the child produced no result.
pub enum RpcError {
    Message(String),
    Cancelled,
}

impl RpcError {
    fn into_tool(self, prefix: &str) -> ToolError {
        match self {
            RpcError::Message(message) => ToolError::Message(format!("{prefix}{message}")),
            RpcError::Cancelled => ToolError::Cancelled,
        }
    }
}

pub struct Conn {
    writer: Mutex<Option<Sender<WriteJob>>>,
    /// Request id to the waiting caller; `None` once the child's stdout has ended.
    pending: Mutex<Option<HashMap<u64, Sender<Value>>>>,
    next_id: AtomicU64,
    dead: Mutex<bool>,
    dead_changed: Condvar,
    child: Mutex<Child>,
    status: Mutex<Option<ExitStatus>>,
}

impl Conn {
    pub fn is_dead(&self) -> bool {
        *lock(&self.dead)
    }

    /// Waits for the end of the child's stdout; false when `limit` passes first.
    fn wait_dead(&self, limit: Option<Duration>) -> bool {
        let guard = lock(&self.dead);
        match limit {
            None => *self
                .dead_changed
                .wait_while(guard, |dead| !*dead)
                .unwrap_or_else(|p| p.into_inner()),
            Some(limit) => {
                let (guard, _) = self
                    .dead_changed
                    .wait_timeout_while(guard, limit, |dead| !*dead)
                    .unwrap_or_else(|p| p.into_inner());
                *guard
            }
        }
    }

    fn mark_dead(&self) {
        // Dropping the senders fails every waiting call; a response read before the end is already queued.
        lock(&self.pending).take();
        *lock(&self.dead) = true;
        self.dead_changed.notify_all();
    }

    fn write(&self, message: &Value) -> Result<Receiver<io::Result<()>>, String> {
        let mut bytes = message.to_string().into_bytes();
        bytes.push(b'\n');
        let (ack, acked) = mpsc::channel();
        let writer = lock(&self.writer);
        match writer.as_ref() {
            Some(sender) if sender.send((bytes, ack)).is_ok() => Ok(acked),
            _ => Err("the runtime's input is closed".to_string()),
        }
    }

    fn close_stdin(&self) {
        lock(&self.writer).take();
    }

    fn try_reap(&self) -> Option<ExitStatus> {
        let mut status = lock(&self.status);
        if status.is_none() {
            *status = lock(&self.child).try_wait().ok().flatten();
        }
        *status
    }

    fn kill(&self) {
        if lock(&self.status).is_none() {
            let _ = lock(&self.child).kill();
        }
    }

    pub fn notify(&self, method: &str, params: Option<Value>) -> Result<(), ToolError> {
        let mut message = json!({ "jsonrpc": "2.0", "method": method });
        if let Some(params) = params {
            message["params"] = params;
        }
        match self.write(&message) {
            Ok(_) => Ok(()),
            Err(why) => fail!("cannot reach the runtime process: {why}"),
        }
    }

    /// One request to the child. Fails fast when the child is gone, when it exits while the call is pending,
    /// when the call is cancelled and (with `timeout`) when it does not answer in time.
    pub fn rpc(
        &self,
        method: &str,
        params: Value,
        timeout: Option<Duration>,
        cancel: &Cancel,
    ) -> Result<Value, RpcError> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let (respond, response) = mpsc::channel();
        match lock(&self.pending).as_mut() {
            Some(pending) => pending.insert(id, respond),
            None => {
                return Err(RpcError::Message(
                    "the runtime process has exited".to_string(),
                ));
            }
        };
        let forget = || {
            if let Some(pending) = lock(&self.pending).as_mut() {
                pending.remove(&id);
            }
        };
        let request = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        let acked = match self.write(&request) {
            Ok(acked) => acked,
            Err(why) => {
                forget();
                return Err(RpcError::Message(format!(
                    "cannot reach the runtime process: {why}"
                )));
            }
        };
        let deadline = timeout.map(|limit| Instant::now() + limit);
        let mut sent = false;
        loop {
            let step = deadline.map_or(POLL, |deadline| {
                POLL.min(deadline.saturating_duration_since(Instant::now()))
            });
            match response.recv_timeout(step) {
                Ok(message) => return reply_result(&message),
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(RpcError::Message(
                        "the runtime process exited while handling the call".to_string(),
                    ));
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
            match acked.try_recv() {
                Ok(Ok(())) => sent = true,
                Ok(Err(why)) => {
                    forget();
                    return Err(RpcError::Message(format!(
                        "cannot reach the runtime process: {why}"
                    )));
                }
                Err(_) => {}
            }
            if cancel.is_cancelled() {
                forget();
                return Err(RpcError::Cancelled);
            }
            if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                forget();
                // A request cut off half-written leaves the child's input unframed: it cannot be reused.
                if !sent && !matches!(acked.try_recv(), Ok(Ok(()))) {
                    self.kill();
                }
                let seconds = timeout.map_or(0.0, |limit| limit.as_secs_f64());
                return Err(RpcError::Message(format!(
                    "timed out after {seconds}s waiting for the runtime"
                )));
            }
        }
    }
}

/// The result of a response message, or the message of its error.
fn reply_result(message: &Value) -> Result<Value, RpcError> {
    if let Some(error) = message.get("error") {
        let text = error
            .get("message")
            .and_then(Value::as_str)
            .map_or_else(|| error.to_string(), str::to_string);
        return Err(RpcError::Message(text));
    }
    Ok(message.get("result").cloned().unwrap_or(Value::Null))
}

fn read_loop(conn: &Conn, stdout: impl Read) {
    let mut failures = 0;
    let mut lines = BufReader::new(stdout);
    let mut line = String::new();
    loop {
        line.clear();
        match lines.read_line(&mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let text = line.trim();
        if text.is_empty() {
            continue;
        }
        let message: Value = match serde_json::from_str(text) {
            Ok(message) => message,
            Err(error) => {
                failures += 1;
                eprintln!("runtime sent a malformed line: {error}");
                if failures < 3 {
                    continue;
                }
                break;
            }
        };
        failures = 0;
        let method = message.get("method").and_then(Value::as_str);
        let id = message.get("id").filter(|id| !id.is_null());
        match (method, id) {
            (None, Some(id)) => {
                let waiting = id
                    .as_u64()
                    .and_then(|id| lock(&conn.pending).as_mut().and_then(|p| p.remove(&id)));
                if let Some(waiting) = waiting {
                    let _ = waiting.send(message);
                }
            }
            (Some(method), Some(id)) => {
                let reply = if method == "ping" {
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} })
                } else {
                    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": format!("method not found: {method}") } })
                };
                let _ = conn.write(&reply);
            }
            _ => {}
        }
    }
    conn.mark_dead();
}

/// The runtime's tools from a `tools/list` result.
fn listed_tools(result: &Value) -> Result<Vec<Value>, String> {
    let tools = result
        .get("tools")
        .and_then(Value::as_array)
        .ok_or("the result has no tools array")?;
    for tool in tools {
        if tool.get("name").and_then(Value::as_str).is_none() {
            return Err("a tool has no name".to_string());
        }
    }
    Ok(tools.clone())
}

fn tool_name(tool: &Value) -> &str {
    tool.get("name").and_then(Value::as_str).unwrap_or("")
}

// ---- bridged tool descriptors ----

fn session_id_prop() -> Value {
    string_prop(
        "Runtime session to use (see session_list). Defaults to the most recently opened live session.",
    )
}

fn with_session_id(schema: &mut Value) {
    let Value::Object(fields) = schema else {
        return;
    };
    let mut properties = match fields.shift_remove("properties") {
        Some(Value::Object(properties)) => properties,
        _ => Map::new(),
    };
    properties.insert("session_id".to_string(), session_id_prop());
    fields.insert("properties".to_string(), Value::Object(properties));
}

const A5_NOTE: &str = " Addresses may also be written a5+0x... or a5-0x... : they are resolved with the game's inferred a5 base \
                       (see the inspect tool) before the call is forwarded.";

fn bridged_descriptor(tool: &Value) -> Value {
    let mut bridged = tool.clone();
    let name = tool_name(tool).to_string();
    let base = tool
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or(&name);
    let base = if name == "read" || name == "write" {
        format!("{base}{A5_NOTE}")
    } else {
        base.to_string()
    };
    if let Value::Object(fields) = &mut bridged {
        fields.insert(
            "name".to_string(),
            Value::String(format!("{TOOL_PREFIX}{name}")),
        );
        fields.insert(
            "description".to_string(),
            Value::String(format!("[runtime session] {base}")),
        );
        if let Some(schema) = fields.get_mut("inputSchema") {
            with_session_id(schema);
        }
    }
    bridged
}

// ---- sessions ----

struct SessionState {
    rom_dir: String,
    /// ROM set of the latest successful init.
    current_set: String,
    a5: Option<i64>,
}

pub struct Session {
    pub id: String,
    pub game: String,
    /// Absolute: the path that was stat'ed and spawned.
    pub binary: String,
    /// stat of `binary` taken before the child was spawned.
    opened: Fingerprint,
    config: String,
    /// ROM set the session was opened with.
    opened_set: String,
    pub conn: Arc<Conn>,
    /// The runtime's own tool list, from its tools/list.
    tools: Vec<Value>,
    /// One call at a time per child.
    lock: Mutex<()>,
    state: Mutex<SessionState>,
    closed: AtomicBool,
}

impl Session {
    pub fn rom_dir(&self) -> String {
        lock(&self.state).rom_dir.clone()
    }

    pub fn binary_status(&self) -> BinaryStatus {
        match fingerprint(&self.binary) {
            None => BinaryStatus::Missing,
            Some(now) if now == self.opened => BinaryStatus::Fresh,
            Some(_) => BinaryStatus::Stale,
        }
    }

    fn is_live(&self) -> bool {
        !self.closed.load(Ordering::SeqCst) && !self.conn.is_dead()
    }
}

#[derive(Default)]
struct State {
    sessions: HashMap<String, Arc<Session>>,
    /// Ids of sessions still opening.
    reserved: HashSet<String>,
    /// Open session ids, most recently opened first.
    order: Vec<String>,
    /// Runtime tools kept advertised by --game.
    pinned: Vec<Value>,
    /// Raw tools behind the advertised rt_* list.
    advertised: Vec<Value>,
}

impl State {
    /// The session calls go to when no session_id is given: the most recently opened one whose child is alive.
    fn newest_live(&self) -> Option<Arc<Session>> {
        self.order
            .iter()
            .filter_map(|id| self.sessions.get(id))
            .find(|session| session.is_live())
            .cloned()
    }

    /// Recomputes which runtime tools are advertised (the newest live session's, else the --game pinned
    /// list); true when that changed.
    fn refresh_advertised(&mut self) -> bool {
        let raw = match self.newest_live() {
            Some(session) => session.tools.clone(),
            None => self.pinned.clone(),
        };
        let changed = raw != self.advertised;
        self.advertised = raw;
        changed
    }
}

pub struct Bridge {
    pub root: String,
    pub api: Arc<Mutex<api::Session>>,
    timeouts: Timeouts,
    state: Mutex<State>,
    conns: Mutex<Vec<Arc<Conn>>>,
    /// Cancelled when the server ends: stops discovery and anything else not tied to a call.
    pub shutdown: Cancel,
    /// A session died on its own: the rt_* list may have changed.
    on_tools_changed: Box<dyn Fn() + Send + Sync>,
}

const NO_SESSION_HINT: &str =
    "call session_open first (then refresh the tool list), or start f3recomp mcp with --game";

/// Locks `mutex` unless `cancel` fires first.
fn lock_cancellable<'a>(
    mutex: &'a Mutex<()>,
    cancel: &Cancel,
) -> Result<MutexGuard<'a, ()>, ToolError> {
    loop {
        match mutex.try_lock() {
            Ok(guard) => return Ok(guard),
            Err(std::sync::TryLockError::Poisoned(poisoned)) => return Ok(poisoned.into_inner()),
            Err(std::sync::TryLockError::WouldBlock) => {
                cancel.check()?;
                thread::sleep(Duration::from_millis(2));
            }
        }
    }
}

fn is_executable_file(path: &str) -> bool {
    let regular = std::fs::metadata(path).is_ok_and(|stat| stat.is_file());
    regular
        && std::ffi::CString::new(path)
            // SAFETY: `c_path` is a valid NUL-terminated string for the duration of the call.
            .is_ok_and(|c_path| unsafe { libc::access(c_path.as_ptr(), libc::X_OK) } == 0)
}

fn absolute(path: &str) -> String {
    if path.starts_with('/') {
        return path.to_string();
    }
    let cwd = std::env::current_dir()
        .map(|dir| dir.to_string_lossy().into_owned())
        .unwrap_or_default();
    concat(&cwd, path)
}

/// The first executable named `name` on PATH, like the shell would find it.
fn search_path(name: &str) -> Option<String> {
    let path = std::env::var("PATH").unwrap_or_default();
    path.split(':').find_map(|dir| {
        let candidate = absolute(&concat(if dir.is_empty() { "." } else { dir }, name));
        is_executable_file(&candidate).then_some(candidate)
    })
}

const U32_MAX: i64 = 0xffff_ffff;
const MAX_OUTPUT: usize = 8 * 1024 * 1024;
const MAX_COUNT: i64 = 0x7fff_ffff;

impl Bridge {
    pub fn new(
        root: String,
        api: Arc<Mutex<api::Session>>,
        on_tools_changed: Box<dyn Fn() + Send + Sync>,
    ) -> Arc<Bridge> {
        Arc::new(Bridge {
            root,
            api,
            timeouts: Timeouts::from_env(),
            state: Mutex::new(State::default()),
            conns: Mutex::new(Vec::new()),
            shutdown: Cancel::new(),
            on_tools_changed,
        })
    }

    // ---- paths ----

    pub fn relative(&self, path: &str) -> String {
        let prefix = format!("{}/", self.root);
        path.strip_prefix(&prefix).unwrap_or(path).to_string()
    }

    fn default_binary(&self, game: &str) -> String {
        concat(&self.root, &format!("build/{game}/f3rt-tool"))
    }

    /// The one absolute path that is both stat'ed (fingerprint, freshness) and spawned: a slashless
    /// `tool_path` is looked up on PATH, a relative one against the working directory.
    pub fn resolve_binary(&self, game: &str, tool_path: Option<&str>) -> Result<String, ToolError> {
        let binary = match tool_path {
            None => self.default_binary(game),
            Some("") => fail!("tool_path is empty"),
            Some(path) if path.contains('/') => absolute(path),
            Some(name) => match search_path(name) {
                Some(path) => path,
                None => fail!(
                    "{name} was not found on PATH (use a path containing a slash for a file outside PATH)"
                ),
            },
        };
        if !std::path::Path::new(&binary).exists() {
            let hint = if tool_path.is_none() {
                format!(
                    " Build it first: nix develop -c cmake --build build/{game} --target f3rt-tool (configure with f3-compile {game} if build/{game} is missing)."
                )
            } else {
                String::new()
            };
            fail!("{} does not exist.{hint}", self.relative(&binary));
        }
        if !is_executable_file(&binary) {
            fail!("{} is not an executable file", self.relative(&binary));
        }
        Ok(binary)
    }

    fn stale_message(&self, session: &Session, status: BinaryStatus) -> String {
        format!(
            "{} {} on disk since session {} was opened, so this session's runtime may no longer match the build. Runtime calls \
             are refused: call session_close, then session_open again.",
            self.relative(&session.binary),
            if status == BinaryStatus::Missing {
                "is missing (it was removed or is being rebuilt)"
            } else {
                "changed"
            },
            quoted(&session.id)
        )
    }

    // ---- the child process ----

    pub fn spawn(&self, binary: &str, args: &[&str]) -> Result<Arc<Conn>, ToolError> {
        let mut child = Command::new(binary)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|error| {
                ToolError::msg(format!(
                    "cannot spawn {}: {}",
                    self.relative(binary),
                    crate::tool_support::error_text(&error)
                ))
            })?;
        let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            let _ = child.kill();
            let _ = child.wait();
            fail!("cannot connect to the runtime process")
        };
        let (writer, jobs) = mpsc::channel::<WriteJob>();
        thread::spawn(move || {
            for (bytes, ack) in jobs {
                let written = stdin.write_all(&bytes).and_then(|()| stdin.flush());
                let failed = written.is_err();
                let _ = ack.send(written);
                if failed {
                    break;
                }
            }
        });
        let conn = Arc::new(Conn {
            writer: Mutex::new(Some(writer)),
            pending: Mutex::new(Some(HashMap::new())),
            next_id: AtomicU64::new(1),
            dead: Mutex::new(false),
            dead_changed: Condvar::new(),
            child: Mutex::new(child),
            status: Mutex::new(None),
        });
        let reader = Arc::clone(&conn);
        thread::spawn(move || read_loop(&reader, stdout));
        let mut conns = lock(&self.conns);
        conns.retain(|conn| conn.try_reap().is_none());
        conns.push(Arc::clone(&conn));
        Ok(conn)
    }

    /// Ends the child: closing its stdin is EOF for the MCP transport, which tears down the machine and
    /// exits; a child that does not exit within `grace` is killed.
    pub fn shutdown_child(&self, conn: &Conn, grace: Duration) -> ExitStatus {
        conn.close_stdin();
        let deadline = Instant::now() + grace;
        let mut killed = false;
        let status = loop {
            if let Some(status) = conn.try_reap() {
                break status;
            }
            if !killed && Instant::now() >= deadline {
                conn.kill();
                killed = true;
            }
            thread::sleep(Duration::from_millis(2));
        };
        conn.wait_dead(Some(Duration::from_secs(2)));
        status
    }

    /// Tears a half-opened child down.
    pub fn abort_child(&self, conn: &Conn) {
        self.shutdown_child(conn, Duration::from_secs(1));
    }

    /// Kills every child still running: the server is ending.
    pub fn kill_all(&self) {
        for conn in lock(&self.conns).iter() {
            conn.kill();
        }
    }

    /// `initialize` then `tools/list`, each bounded by the handshake timeout. The child's protocol version
    /// must be one this bridge speaks.
    pub fn handshake(&self, conn: &Conn, cancel: &Cancel) -> Result<Vec<Value>, ToolError> {
        let timeout = Some(self.timeouts.handshake);
        let params = json!({
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": {},
            "clientInfo": { "name": "f3recomp", "version": CLIENT_VERSION },
        });
        let init = conn
            .rpc("initialize", params, timeout, cancel)
            .map_err(|error| error.into_tool("the runtime did not initialise: "))?;
        let version = init
            .get("protocolVersion")
            .and_then(Value::as_str)
            .unwrap_or("");
        if !SUPPORTED_PROTOCOL_VERSIONS.contains(&version) {
            fail!(
                "the runtime answered initialize with unsupported protocolVersion {} (supported: {})",
                quoted(version),
                SUPPORTED_PROTOCOL_VERSIONS.join(", ")
            );
        }
        conn.notify("notifications/initialized", None)?;
        let listing = conn
            .rpc("tools/list", json!({}), timeout, cancel)
            .map_err(|error| error.into_tool("the runtime did not list its tools: "))?;
        listed_tools(&listing)
            .map_err(|why| ToolError::msg(format!("the runtime did not list its tools: {why}")))
    }

    // ---- state ----

    pub fn runtime_tools(&self) -> Vec<Value> {
        lock(&self.state)
            .advertised
            .iter()
            .map(bridged_descriptor)
            .collect()
    }

    pub fn set_pinned(&self, tools: Vec<Value>) -> bool {
        let mut state = lock(&self.state);
        state.pinned = tools;
        state.refresh_advertised()
    }

    pub fn has_pinned_or_session_tool(&self, name: &str) -> bool {
        let state = lock(&self.state);
        let listed = |tools: &[Value]| tools.iter().any(|tool| tool_name(tool) == name);
        state
            .sessions
            .values()
            .any(|session| listed(&session.tools))
            || listed(&state.pinned)
    }

    pub fn has_pinned(&self) -> bool {
        !lock(&self.state).pinned.is_empty()
    }

    /// Open sessions, most recently opened first.
    pub fn sessions(&self) -> Vec<Arc<Session>> {
        let state = lock(&self.state);
        state
            .order
            .iter()
            .filter_map(|id| state.sessions.get(id).cloned())
            .collect()
    }

    pub fn is_active(&self, session: &Session) -> bool {
        lock(&self.state)
            .newest_live()
            .is_some_and(|live| live.id == session.id)
    }

    pub fn find_session(&self, id: Option<&str>) -> Result<Arc<Session>, ToolError> {
        let state = lock(&self.state);
        match id {
            Some(id) => match state.sessions.get(id) {
                Some(session) => Ok(Arc::clone(session)),
                None => fail!(
                    "no open session {} (open: {})",
                    quoted(id),
                    if state.order.is_empty() {
                        "none".to_string()
                    } else {
                        state.order.join(", ")
                    }
                ),
            },
            None => match state.newest_live() {
                Some(session) => Ok(session),
                None if state.order.is_empty() => {
                    fail!("no runtime session is open: {NO_SESSION_HINT}")
                }
                None => fail!(
                    "no live runtime session: the child process of every open session ({}) has exited. Call session_close \
                     for each, then session_open again.",
                    state.order.join(", ")
                ),
            },
        }
    }

    /// session_close without an id: the newest live session, else the newest one at all (a dead one to clear).
    pub fn find_session_to_close(&self, id: Option<&str>) -> Result<Arc<Session>, ToolError> {
        if id.is_some() {
            return self.find_session(id);
        }
        let state = lock(&self.state);
        if let Some(session) = state.newest_live() {
            return Ok(session);
        }
        match state.order.iter().find_map(|id| state.sessions.get(id)) {
            Some(session) => Ok(Arc::clone(session)),
            None => fail!("no runtime session is open: {NO_SESSION_HINT}"),
        }
    }

    fn fresh_id(state: &State, game: &str) -> String {
        let taken = |id: &str| state.sessions.contains_key(id) || state.reserved.contains(id);
        (1..)
            .map(|n| {
                if n == 1 {
                    game.to_string()
                } else {
                    format!("{game}-{n}")
                }
            })
            .find(|id| !taken(id))
            .unwrap_or_else(|| game.to_string())
    }

    pub fn close_session(&self, session: &Arc<Session>) -> ExitStatus {
        if !session.closed.swap(true, Ordering::SeqCst) {
            let mut state = lock(&self.state);
            state.sessions.remove(&session.id);
            state.order.retain(|id| *id != session.id);
            state.refresh_advertised();
        }
        self.shutdown_child(&session.conn, Duration::from_secs(10))
    }

    /// Spawns the runtime, handshakes, lists its tools and runs its `init`.
    pub fn open_session(
        self: &Arc<Self>,
        args: &Value,
        cancel: &Cancel,
    ) -> Result<(Arc<Session>, Option<Value>), ToolError> {
        let game = require_string("game", args)?;
        safe_game(&game)?;
        let tool_path = string_arg("tool_path", args)?;
        let binary = self.resolve_binary(&game, tool_path.as_deref())?;
        let rom_dir = match string_arg("rom_dir", args)? {
            Some(dir) => dir,
            None => concat(&self.root, &format!("roms/{game}")),
        };
        if !std::path::Path::new(&rom_dir).exists() {
            fail!("ROM directory {rom_dir} does not exist (pass rom_dir)");
        }
        let id = {
            let mut state = lock(&self.state);
            let taken = |id: &str, state: &State| {
                state.sessions.contains_key(id) || state.reserved.contains(id)
            };
            let id = match string_arg("session_id", args)? {
                Some(id) => {
                    if taken(&id, &state) {
                        fail!("session {} is already open", quoted(&id));
                    }
                    id
                }
                None => Self::fresh_id(&state, &game),
            };
            state.reserved.insert(id.clone());
            id
        };
        let opened = self.open_reserved(&id, game, binary, rom_dir, args, cancel);
        lock(&self.state).reserved.remove(&id);
        opened
    }

    fn open_reserved(
        self: &Arc<Self>,
        id: &str,
        game: String,
        binary: String,
        rom_dir: String,
        args: &Value,
        cancel: &Cancel,
    ) -> Result<(Arc<Session>, Option<Value>), ToolError> {
        // The fingerprint is taken before the spawn: a rebuild after this point is what "stale" means.
        let Some(opened) = fingerprint(&binary) else {
            fail!(
                "cannot stat {}: the runtime binary is not accessible",
                self.relative(&binary)
            );
        };
        let conn = self.spawn(&binary, &["mcp", "--no-init"])?;
        let started = (|| {
            let tools = self.handshake(&conn, cancel)?;
            let mut init_args = Map::new();
            init_args.insert("rom_dir".to_string(), Value::String(rom_dir.clone()));
            for key in [
                "set",
                "game_video",
                "sprite_writers",
                "video_diff",
                "eeprom",
            ] {
                if let Some(value) = member(key, args)? {
                    init_args.insert(key.to_string(), value.clone());
                }
            }
            let init = conn
                .rpc(
                    "tools/call",
                    json!({ "name": "init", "arguments": Value::Object(init_args) }),
                    Some(self.timeouts.handshake),
                    cancel,
                )
                .map_err(|error| error.into_tool("the runtime's init failed: "))?;
            Ok::<_, ToolError>((tools, init))
        })();
        let (tools, init) = match started {
            Ok(started) => started,
            Err(error) => {
                self.abort_child(&conn);
                return Err(error);
            }
        };
        if init.get("isError") == Some(&Value::Bool(true)) {
            self.abort_child(&conn);
            fail!("the runtime's init failed: {}", init_text(&init));
        }
        let set = string_arg("set", args)?.unwrap_or_else(|| game.clone());
        let session = Arc::new(Session {
            id: id.to_string(),
            config: concat(&self.root, &format!("games/{game}/config.toml")),
            game,
            binary,
            opened,
            opened_set: set.clone(),
            conn: Arc::clone(&conn),
            tools,
            lock: Mutex::new(()),
            state: Mutex::new(SessionState {
                rom_dir,
                current_set: set,
                a5: None,
            }),
            closed: AtomicBool::new(false),
        });
        {
            let mut state = lock(&self.state);
            state.sessions.insert(id.to_string(), Arc::clone(&session));
            state.order.insert(0, id.to_string());
            state.refresh_advertised();
        }
        // A child that dies on its own changes which session is the default and may change the tool list.
        let bridge = Arc::clone(self);
        let watched = Arc::clone(&session);
        thread::spawn(move || {
            watched.conn.wait_dead(None);
            if watched.closed.load(Ordering::SeqCst) {
                return;
            }
            let changed = lock(&bridge.state).refresh_advertised();
            if changed {
                (bridge.on_tools_changed)();
            }
        });
        Ok((session, init.get("structuredContent").cloned()))
    }

    // ---- addresses relative to a5 ----

    fn session_a5(&self, session: &Session) -> Result<i64, ToolError> {
        let (rom_dir, current_set, cached) = {
            let state = lock(&session.state);
            (state.rom_dir.clone(), state.current_set.clone(), state.a5)
        };
        if let Some(a5) = cached {
            return Ok(a5);
        }
        if current_set != session.opened_set {
            fail!(
                "cannot resolve an a5-relative address: rt_init switched the ROM set to {} (the session was opened with \
                 {}), so the a5 base inferred from {} no longer applies. Pass an absolute address.",
                quoted(&current_set),
                quoted(&session.opened_set),
                self.relative(&session.config)
            );
        }
        if !std::path::Path::new(&session.config).exists() {
            fail!(
                "cannot resolve an a5-relative address: {} does not exist",
                self.relative(&session.config)
            );
        }
        let inspected = lock(&self.api).inspect(&session.config, &rom_dir, None, None, Some(false));
        let result = match inspected {
            Ok(result) => result,
            Err(why) => fail!(
                "cannot resolve an a5-relative address from the ROMs in {rom_dir}: {why} (pass an absolute address)"
            ),
        };
        let a5 = match result.get("a5").and_then(Value::as_i64) {
            Some(a5) if (0..=U32_MAX).contains(&a5) => a5,
            Some(a5) => fail!(
                "cannot resolve an a5-relative address: the inferred a5 base {a5} is not a 32-bit address"
            ),
            None => fail!(
                "cannot resolve an a5-relative address: no a5 base was found in the ROM (pass an absolute address)"
            ),
        };
        lock(&session.state).a5 = Some(a5);
        Ok(a5)
    }

    /// "a5-0x60ac" and "a5+0x10" (case and spaces ignored) -> the absolute address, which must stay inside
    /// the 68020's 32-bit space; anything else is untouched.
    fn resolve_address(&self, session: &Session, value: &Value) -> Result<Value, ToolError> {
        let Value::String(text) = value else {
            return Ok(value.clone());
        };
        let compact: String = text.to_lowercase().chars().filter(|c| *c != ' ').collect();
        let bytes = compact.as_bytes();
        if bytes.len() > 3 && compact.starts_with("a5") && (bytes[2] == b'+' || bytes[2] == b'-') {
            let offset = parse_address(&compact[3..])?;
            if !(0..=U32_MAX).contains(&offset) {
                fail!("the offset in {} is outside 0..0xffffffff", quoted(text));
            }
            let a5 = self.session_a5(session)?;
            let address = if bytes[2] == b'-' {
                a5 - offset
            } else {
                a5 + offset
            };
            if !(0..=U32_MAX).contains(&address) {
                let shown = if address < 0 {
                    format!("-0x{:x}", -address)
                } else {
                    format!("0x{address:x}")
                };
                fail!(
                    "{} resolves to {shown}, outside the 32-bit address space (a5 = 0x{a5:x})",
                    quoted(text)
                );
            }
            return Ok(Value::from(address));
        }
        Ok(value.clone())
    }

    // ---- calls ----

    fn forwarded_arguments(
        &self,
        session: &Session,
        tool: &str,
        args: &Value,
    ) -> Result<Value, ToolError> {
        let mut forwarded = Map::new();
        for (key, value) in fields(args)? {
            if key == "session_id" {
                continue;
            }
            let value = if (tool == "read" || tool == "write") && key == "addr" {
                self.resolve_address(session, value)?
            } else {
                value.clone()
            };
            forwarded.insert(key.clone(), value);
        }
        // init without a rom_dir would load whatever the child defaults to, not what the cached a5 was inferred from.
        if tool == "init" && !forwarded.contains_key("rom_dir") {
            let mut with_dir = Map::new();
            with_dir.insert("rom_dir".to_string(), Value::String(session.rom_dir()));
            with_dir.extend(forwarded);
            forwarded = with_dir;
        }
        Ok(Value::Object(forwarded))
    }

    /// A successful rt_init reloads the machine from rom_dir/set: the cached a5 and ROM source follow it.
    fn note_init(session: &Session, arguments: &Value) {
        let mut state = lock(&session.state);
        if let Some(Value::String(dir)) = arguments.get("rom_dir") {
            state.rom_dir.clone_from(dir);
        }
        state.current_set = match arguments.get("set") {
            Some(Value::String(set)) => set.clone(),
            _ => session.game.clone(),
        };
        state.a5 = None;
    }

    fn call_timeout(&self, tool: &str) -> Duration {
        if tool == "step" {
            self.timeouts.step
        } else {
            self.timeouts.call
        }
    }

    /// Forwards `rt_<tool>` to the child verbatim (content blocks, structuredContent and isError pass
    /// through). Calls to one session are serialised; the tool must exist in that session's own tool list.
    pub fn call_runtime(
        &self,
        tool: &str,
        args: &Value,
        cancel: &Cancel,
    ) -> Result<Value, ToolError> {
        let session = self.find_session(string_arg("session_id", args)?.as_deref())?;
        if !session.tools.iter().any(|listed| tool_name(listed) == tool) {
            let names: Vec<String> = session
                .tools
                .iter()
                .map(|listed| format!("{TOOL_PREFIX}{}", tool_name(listed)))
                .collect();
            return Ok(error_result(format!(
                "{TOOL_PREFIX}{tool} is not available in runtime session {} (its tools: {})",
                quoted(&session.id),
                names.join(", ")
            )));
        }
        let _turn = lock_cancellable(&session.lock, cancel)?;
        if session.closed.load(Ordering::SeqCst) {
            return Ok(error_result(format!(
                "runtime session {} was closed",
                quoted(&session.id)
            )));
        }
        match session.binary_status() {
            status @ (BinaryStatus::Stale | BinaryStatus::Missing) => {
                return Ok(error_result(self.stale_message(&session, status)));
            }
            BinaryStatus::Fresh => {}
        }
        let arguments = self.forwarded_arguments(&session, tool, args)?;
        let outcome = session.conn.rpc(
            "tools/call",
            json!({ "name": tool, "arguments": arguments }),
            Some(self.call_timeout(tool)),
            cancel,
        );
        match outcome {
            Ok(result) => {
                if tool == "init" && result.get("isError") != Some(&Value::Bool(true)) {
                    Self::note_init(&session, &arguments);
                }
                Ok(result)
            }
            Err(RpcError::Cancelled) => Err(ToolError::Cancelled),
            Err(RpcError::Message(message)) => {
                let advice = if message.starts_with("timed out") {
                    ". The runtime may be stalled: session_close it, then session_open again."
                } else {
                    ""
                };
                Ok(error_result(format!(
                    "runtime session {}: {message}{advice}",
                    quoted(&session.id)
                )))
            }
        }
    }

    // ---- one-shot f3rt-tool commands ----

    pub fn run_one_shot(
        &self,
        command: &str,
        args: &Value,
        cancel: &Cancel,
    ) -> Result<Value, ToolError> {
        let game = require_string("game", args)?;
        safe_game(&game)?;
        let binary = self.resolve_binary(&game, string_arg("tool_path", args)?.as_deref())?;
        let rom_dir = match string_arg("rom_dir", args)? {
            Some(dir) => dir,
            None => concat(&self.root, &format!("roms/{game}")),
        };
        let extra: Vec<String> = match member("args", args)? {
            None => Vec::new(),
            Some(Value::Array(items)) => items
                .iter()
                .map(|item| match item {
                    Value::String(text) => Ok(text.clone()),
                    _ => Err(ToolError::msg("\"args\" must be an array of strings")),
                })
                .collect::<Result<_, _>>()?,
            Some(_) => fail!("\"args\" must be an array of strings"),
        };
        let frames = count_arg("frames", args)?;
        let seed = count_arg("seed", args)?;
        check_passthrough_counts(&extra)?;
        let mut argv: Vec<String> = vec![
            command.to_string(),
            "--json".into(),
            "--rom-dir".into(),
            rom_dir,
        ];
        if let Some(set) = string_arg("set", args)? {
            argv.extend(["--set".to_string(), set]);
        }
        if let Some(frames) = frames {
            argv.extend(["--frames".to_string(), frames.to_string()]);
        }
        if let Some(seed) = seed {
            argv.extend(["--seed".to_string(), seed.to_string()]);
        }
        argv.extend(extra);

        // The child's stdin is empty and closed: it must never read the MCP stream.
        let mut child = Command::new(&binary)
            .args(&argv)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|error| ToolError::msg(crate::tool_support::error_text(&error)))?;
        let Some(stdout) = child.stdout.take() else {
            let _ = child.kill();
            let _ = child.wait();
            fail!("cannot read the output of f3rt-tool {command}");
        };
        let (done, output) = mpsc::channel::<Result<Vec<u8>, bool>>();
        thread::spawn(move || {
            let mut bytes = Vec::new();
            let read = stdout.take(MAX_OUTPUT as u64 + 1).read_to_end(&mut bytes);
            let _ = done.send(match read {
                Ok(_) if bytes.len() > MAX_OUTPUT => Err(true),
                Ok(_) => Ok(bytes),
                Err(_) => Err(false),
            });
        });
        let output = loop {
            match output.recv_timeout(POLL) {
                Ok(output) => break output,
                Err(RecvTimeoutError::Timeout) => {
                    if cancel.is_cancelled() {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err(ToolError::Cancelled);
                    }
                }
                Err(RecvTimeoutError::Disconnected) => break Err(false),
            }
        };
        let output = match output {
            Ok(output) => output,
            Err(overflowed) => {
                let _ = child.kill();
                let _ = child.wait();
                return Ok(error_result(if overflowed {
                    format!(
                        "f3rt-tool {command} wrote more than {} MiB to stdout; the process was killed",
                        MAX_OUTPUT / 1024 / 1024
                    )
                } else {
                    format!("f3rt-tool {command}: cannot read its output")
                }));
            }
        };
        let status = child.wait()?;
        let text = String::from_utf8_lossy(&output).into_owned();
        let parsed: Option<Value> = serde_json::from_str(&text).ok();
        let failed = status.code() != Some(0) || parsed.is_none();
        let mut result = Map::new();
        result.insert("command".to_string(), Value::String(command.to_string()));
        result.insert(
            "exit_code".to_string(),
            status.code().map_or(Value::Null, Value::from),
        );
        if status.code().is_none() {
            let signal = match status.signal() {
                Some(number) => json!({ "number": number, "name": signal_name(number) }),
                None => json!({ "number": null, "name": "an unknown signal" }),
            };
            result.insert("signal".to_string(), signal);
        }
        match parsed {
            Some(json) => result.insert("result".to_string(), json),
            None => {
                result.insert("stdout".to_string(), Value::String(text));
                result.insert(
                    "error".to_string(),
                    Value::String("stdout is not JSON".to_string()),
                )
            }
        };
        let mut tool_result = structured(Value::Object(result), None);
        if failed {
            tool_result["isError"] = Value::Bool(true);
        }
        Ok(tool_result)
    }
}

fn init_text(init: &Value) -> String {
    let blocks = init
        .get("content")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    blocks
        .iter()
        .filter(|block| block.get("type").and_then(Value::as_str) == Some("text"))
        .filter_map(|block| block.get("text").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("\n")
}

/// A count-like argument (frames, seed) must be a non-negative integer the child can parse.
fn count_arg(name: &str, args: &Value) -> Result<Option<i64>, ToolError> {
    match int_arg(name, args)? {
        Some(n) if !(0..=MAX_COUNT).contains(&n) => {
            fail!(
                "{} must be between 0 and {MAX_COUNT} (got {n})",
                quoted(name)
            )
        }
        other => Ok(other),
    }
}

fn check_passthrough_counts(args: &[String]) -> Result<(), ToolError> {
    for pair in args.windows(2) {
        if (pair[0] == "--frames" || pair[0] == "--seed") && pair[1].starts_with('-') {
            fail!("args: {} must not be negative (got {})", pair[0], pair[1]);
        }
    }
    Ok(())
}
