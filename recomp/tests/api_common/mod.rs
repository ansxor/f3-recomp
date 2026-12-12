//! Shared pieces of the API integration tests (cli, mcp, mcp_bridge, mcp_protocol): the fixture game, JSON access
//! and a minimal MCP client over a child process. Each test crate includes this module with `#[path]`, so helpers
//! one crate does not use are fine.
#![allow(dead_code)]

use std::fmt::Write as _;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tempfile::TempDir;

pub const F3RECOMP: &str = env!("CARGO_BIN_EXE_f3recomp");

// ---- files ----

/// A scratch directory under the working directory (the package root when run by cargo).
pub fn scratch(prefix: &str) -> TempDir {
    let cwd = std::env::current_dir().expect("working directory");
    tempfile::Builder::new()
        .prefix(prefix)
        .tempdir_in(cwd)
        .expect("scratch directory")
}

pub fn write_file(path: impl AsRef<Path>, contents: impl AsRef<[u8]>) {
    std::fs::write(path.as_ref(), contents)
        .unwrap_or_else(|e| panic!("write {}: {e}", path.as_ref().display()));
}

pub fn read_file(path: impl AsRef<Path>) -> String {
    String::from_utf8_lossy(&read_bytes(path)).into_owned()
}

pub fn read_bytes(path: impl AsRef<Path>) -> Vec<u8> {
    std::fs::read(path.as_ref()).unwrap_or_else(|e| panic!("read {}: {e}", path.as_ref().display()))
}

pub fn make_executable(path: impl AsRef<Path>) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path.as_ref(), std::fs::Permissions::from_mode(0o755)).expect("chmod");
}

pub fn path_str(path: &Path) -> String {
    path.to_str().expect("UTF-8 path").to_owned()
}

// ---- the fixture game (a5 = 0x410000) ----

pub fn words(list: &[u16]) -> Vec<u8> {
    list.iter().flat_map(|word| word.to_be_bytes()).collect()
}

pub fn fixture_rom() -> Vec<u8> {
    let mut bytes = vec![0u8; 0x1000];
    let mut put =
        |offset: usize, data: Vec<u8>| bytes[offset..offset + data.len()].copy_from_slice(&data);
    put(0, 0x410000u32.to_be_bytes().to_vec());
    put(4, 0x400u32.to_be_bytes().to_vec());
    put(4 * 26, 0x500u32.to_be_bytes().to_vec());
    put(4 * 27, 0x500u32.to_be_bytes().to_vec());
    // reset: lea $410000,a5; bsr.w $420; move.w #1,$4a0000; move.w $410010,d0; jsr $430; rts
    put(
        0x400,
        words(&[
            0x4bf9, 0x0041, 0x0000, 0x6100, 0x0018, 0x33fc, 0x0001, 0x004a, 0x0000, 0x3039, 0x0041,
            0x0010, 0x4eb9, 0x0000, 0x0430, 0x4e75,
        ]),
    );
    // move.w #$ff,$10(a5); tst.w $10(a5); rts
    put(
        0x420,
        words(&[0x3b7c, 0x00ff, 0x0010, 0x4a6d, 0x0010, 0x4e75]),
    );
    // movea.l $20(a5),a0; jsr (a0); rts
    put(0x430, words(&[0x206d, 0x0020, 0x4e90, 0x4e75]));
    // the interrupt handler
    put(0x500, words(&[0x4e73]));
    bytes
}

pub fn rom_crc(rom: &[u8]) -> u32 {
    crc32fast::hash(rom)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut out, byte| {
        let _ = write!(out, "{byte:02x}");
        out
    })
}

pub fn sha1_hex(data: &[u8]) -> String {
    use sha1::{Digest, Sha1};
    hex(&Sha1::digest(data))
}

pub fn sha256_hex(data: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    hex(&Sha256::digest(data))
}

pub fn fixture_config(rom: &[u8]) -> String {
    format!(
        r#"[game]
id = "fixture"
[rom]
size = 0x1000
interleave = 1
[[rom.lanes]]
file = "main"
size = 0x1000
crc = "{:08x}"
sha1 = "{}"
[sprites]
size = 0
[sprites_hi]
size = 0
[tiles]
size = 0
[tiles_hi]
size = 0
[sound]
size = 0
[samples]
size = 0
"#,
        rom_crc(rom),
        sha1_hex(rom)
    )
}

/// Writes `main` and `config.toml` into `dir`; returns the config path.
pub fn install_fixture(dir: &Path, rom: &[u8]) -> PathBuf {
    write_file(dir.join("main"), rom);
    let config = dir.join("config.toml");
    write_file(&config, fixture_config(rom));
    config
}

// ---- JSON access ----

pub fn field<'a>(key: &str, json: &'a Value) -> &'a Value {
    json.get(key)
        .unwrap_or_else(|| panic!("missing {key:?} in {json}"))
}

pub fn items(json: &Value) -> &Vec<Value> {
    json.as_array()
        .unwrap_or_else(|| panic!("not an array: {json}"))
}

pub fn int(json: &Value) -> i64 {
    json.as_i64()
        .unwrap_or_else(|| panic!("not an int: {json}"))
}

pub fn string(json: &Value) -> &str {
    json.as_str()
        .unwrap_or_else(|| panic!("not a string: {json}"))
}

pub fn ints(json: &Value) -> Vec<i64> {
    items(json).iter().map(int).collect()
}

pub fn strs(json: &Value) -> Vec<&str> {
    items(json).iter().map(string).collect()
}

/// `base` with the members of the object `extra` added.
pub fn with(base: Value, extra: Value) -> Value {
    let mut members = base.as_object().cloned().expect("object");
    members.extend(extra.as_object().cloned().expect("object"));
    Value::Object(members)
}

pub fn parse_json(text: &str) -> Value {
    serde_json::from_str(text).unwrap_or_else(|e| panic!("invalid JSON ({e}): {text}"))
}

pub fn check_contains(what: &str, needle: &str, haystack: &str) {
    assert!(
        haystack.contains(needle),
        "{what}: expected {needle:?} in {haystack:?}"
    );
}

// ---- a minimal MCP client over a child process ----

pub enum Stderr {
    Inherit,
    File(PathBuf),
}

pub struct Client {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
    stderr_file: Option<PathBuf>,
    next_id: i64,
    /// Messages not consumed yet, oldest first.
    pub inbox: Vec<Value>,
    /// How long a request waits for its response unless told otherwise.
    pub timeout: Duration,
    /// Whether `timeout` restarts after every line read (the wait for a response is then bounded per read, not
    /// as a whole).
    pub per_read_timeout: bool,
    reaped: bool,
}

static STDERR_FILES: AtomicUsize = AtomicUsize::new(0);

/// A fresh stderr capture file in `dir`.
pub fn stderr_in(dir: &Path) -> Stderr {
    Stderr::File(dir.join(format!(
        "stderr-{}",
        STDERR_FILES.fetch_add(1, Ordering::Relaxed)
    )))
}

impl Client {
    /// Spawns `argv[0]` with the rest as arguments and `envs` added to the environment.
    pub fn spawn(
        argv: &[String],
        envs: &[(&str, String)],
        stderr: Stderr,
        timeout: Duration,
    ) -> Client {
        let mut command = Command::new(&argv[0]);
        command
            .args(&argv[1..])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        for (key, value) in envs {
            command.env(key, value);
        }
        let stderr_file = match stderr {
            Stderr::Inherit => {
                command.stderr(Stdio::inherit());
                None
            }
            Stderr::File(path) => {
                command.stderr(std::fs::File::create(&path).expect("stderr file"));
                Some(path)
            }
        };
        let mut child = command
            .spawn()
            .unwrap_or_else(|e| panic!("spawn {}: {e}", argv[0]));
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().expect("piped stdout");
        let (sender, lines) = mpsc::channel();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut buffer = Vec::new();
            while matches!(reader.read_until(b'\n', &mut buffer), Ok(n) if n > 0) {
                if buffer.last() == Some(&b'\n') {
                    buffer.pop();
                }
                if sender
                    .send(String::from_utf8_lossy(&buffer).into_owned())
                    .is_err()
                {
                    break;
                }
                buffer.clear();
            }
        });
        Client {
            child,
            stdin,
            lines,
            stderr_file,
            next_id: 0,
            inbox: Vec::new(),
            timeout,
            per_read_timeout: false,
            reaped: false,
        }
    }

    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    pub fn stderr_text(&self) -> String {
        self.stderr_file.as_ref().map(read_file).unwrap_or_default()
    }

    pub fn send_line(&mut self, line: &str) {
        let stdin = self.stdin.as_mut().expect("stdin is closed");
        stdin
            .write_all(format!("{line}\n").as_bytes())
            .and_then(|()| stdin.flush())
            .expect("write to the server");
    }

    pub fn close_stdin(&mut self) {
        self.stdin = None;
    }

    /// One line from the server; `deadline` bounds the whole wait.
    fn read_line(&mut self, deadline: Instant) -> String {
        let remaining = deadline.saturating_duration_since(Instant::now());
        match self.lines.recv_timeout(remaining) {
            Ok(line) => line,
            Err(RecvTimeoutError::Timeout) => {
                panic!(
                    "timed out waiting for the server; stderr: {}",
                    self.stderr_text()
                )
            }
            Err(RecvTimeoutError::Disconnected) => {
                panic!("server closed its stdout; stderr: {}", self.stderr_text())
            }
        }
    }

    /// Kills and reaps the child unless it was already reaped. Idempotent.
    pub fn cleanup(&mut self) {
        self.close_stdin();
        if !self.reaped {
            self.reaped = true;
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    // ---- requests ----

    pub fn send_request(&mut self, method: &str, params: Value) -> i64 {
        self.next_id += 1;
        let id = self.next_id;
        let message = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        self.send_line(&message.to_string());
        id
    }

    pub fn has_response(&self, id: i64) -> bool {
        self.inbox.iter().any(|message| is_response(id, message))
    }

    /// The response to request `id`, waiting at most `timeout`; other messages stay in the inbox.
    pub fn await_response(&mut self, id: i64, timeout: Duration) -> Value {
        let mut deadline = Instant::now() + timeout;
        loop {
            if let Some(index) = self
                .inbox
                .iter()
                .position(|message| is_response(id, message))
            {
                return self.inbox.remove(index);
            }
            assert!(
                Instant::now() < deadline,
                "no response to request {id}; stderr: {}",
                self.stderr_text()
            );
            let line = self.read_line(deadline);
            self.inbox.push(parse_json(&line));
            if self.per_read_timeout {
                deadline = Instant::now() + timeout;
            }
        }
    }

    /// Sends a request and returns the whole response message; other messages are kept in the inbox.
    pub fn request_raw(&mut self, method: &str, params: Value) -> Value {
        let timeout = self.timeout;
        self.request_raw_within(method, params, timeout)
    }

    pub fn request_raw_within(&mut self, method: &str, params: Value, timeout: Duration) -> Value {
        let id = self.send_request(method, params);
        self.await_response(id, timeout)
    }

    pub fn request(&mut self, method: &str, params: Value) -> Value {
        result_of(self.request_raw(method, params))
    }

    pub fn notify(&mut self, method: &str) {
        self.send_line(&json!({"jsonrpc": "2.0", "method": method}).to_string());
    }

    /// `initialize` with `version`, then `notifications/initialized`; returns the result.
    pub fn initialize_with(&mut self, version: &str, client_name: &str) -> Value {
        let result = self.request(
            "initialize",
            json!({
                "protocolVersion": version,
                "capabilities": {},
                "clientInfo": {"name": client_name, "version": "0"},
            }),
        );
        self.notify("notifications/initialized");
        result
    }

    /// Waits for a notification (already received or still in flight) and consumes it.
    pub fn expect_notification(&mut self, method: &str, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        let is_method = |message: &Value| message.get("method") == Some(&json!(method));
        loop {
            if let Some(index) = self.inbox.iter().position(is_method) {
                self.inbox.remove(index);
                return;
            }
            assert!(
                Instant::now() < deadline,
                "no {method} notification; stderr: {}",
                self.stderr_text()
            );
            let line = self.read_line(deadline);
            self.inbox.push(parse_json(&line));
        }
    }

    // ---- tools ----

    pub fn tool_names(&mut self) -> Vec<String> {
        let listed = self.request("tools/list", json!({}));
        items(field("tools", &listed))
            .iter()
            .map(|tool| string(field("name", tool)).to_owned())
            .collect()
    }

    pub fn call(&mut self, name: &str, arguments: Value) -> Value {
        self.request("tools/call", json!({"name": name, "arguments": arguments}))
    }

    pub fn send_call(&mut self, name: &str, arguments: Value) -> i64 {
        self.send_request("tools/call", json!({"name": name, "arguments": arguments}))
    }

    pub fn ok_call(&mut self, name: &str, arguments: Value) -> Value {
        let result = self.call(name, arguments);
        assert!(!is_error(&result), "{name} failed: {}", text_of(&result));
        result
    }

    /// The text of the `isError` result a failing tools/call is answered with.
    pub fn failed_call(&mut self, name: &str, arguments: Value) -> String {
        let result = self.call(name, arguments);
        assert!(is_error(&result), "{name} should have failed: {result}");
        text_of(&result)
    }

    /// The message of the JSON-RPC error (not an isError result) a tools/call is answered with.
    pub fn rpc_error_message(&mut self, name: &str) -> String {
        let response = self.request_raw("tools/call", json!({"name": name, "arguments": {}}));
        match response.get("error") {
            Some(error) => string(field("message", error)).to_owned(),
            None => panic!("{name} should have been a JSON-RPC error"),
        }
    }

    // ---- ending ----

    /// Waits up to `timeout` for the child to exit.
    fn wait_exit(&mut self, timeout: Duration) -> Option<ExitStatus> {
        let deadline = Instant::now() + timeout;
        loop {
            match self.child.try_wait().expect("wait for the server") {
                Some(status) => {
                    self.reaped = true;
                    return Some(status);
                }
                None if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
                None => return None,
            }
        }
    }

    /// Closes the server's stdin and waits up to `timeout` for it to exit 0.
    pub fn finish(&mut self, timeout: Duration, not_exited: &str) {
        self.close_stdin();
        match self.wait_exit(timeout) {
            None => {
                self.cleanup();
                panic!("{not_exited}");
            }
            Some(status) => assert!(
                status.success(),
                "server did not exit cleanly ({status}); stderr: {}",
                self.stderr_text()
            ),
        }
    }

    /// Closes the server's stdin and waits for it to exit, whatever its status.
    pub fn finish_blocking(&mut self) {
        self.close_stdin();
        let _ = self.child.wait();
        self.reaped = true;
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.cleanup();
    }
}

fn is_response(id: i64, message: &Value) -> bool {
    message.get("id") == Some(&json!(id)) && message.get("method").is_none()
}

pub fn result_of(response: Value) -> Value {
    match response.get("result") {
        Some(result) => result.clone(),
        None => panic!("request failed: {response}"),
    }
}

pub fn is_error(result: &Value) -> bool {
    result.get("isError") == Some(&json!(true))
}

pub fn structured(result: &Value) -> &Value {
    field("structuredContent", result)
}

pub fn text_of(result: &Value) -> String {
    items(field("content", result))
        .iter()
        .filter(|block| block.get("type") == Some(&json!("text")))
        .map(|block| string(field("text", block)))
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn error_code(response: &Value) -> i64 {
    match response.get("error") {
        Some(error) => int(field("code", error)),
        None => panic!("expected a JSON-RPC error: {response}"),
    }
}
