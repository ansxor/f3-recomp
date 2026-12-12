//! Tests of the runtime bridge inside `f3recomp mcp`: concurrency and timeouts, session routing and failover,
//! rt_init / a5 handling, tool_path resolution, and the one-shot runners.
//!
//! No real runtime is needed. The fake runtime is `fake_child.py`: a tool_path script execs it as
//! `python3 fake_child.py <mode> mcp --no-init`, and it speaks just enough MCP over stdio.
//!
//! The timeouts under test are seconds long, so the tests run one at a time.

#[path = "../api_common/mod.rs"]
mod common;

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use common::*;
use serde_json::{Value, json};
use tempfile::TempDir;

static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(PoisonError::into_inner)
}

// ---- the fake runtime ----

const FAKE_CHILD: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/mcp_bridge/fake_child.py"
);

/// The first `python3` on PATH, as an absolute path (the scripts may run with a different PATH).
static PYTHON: LazyLock<String> = LazyLock::new(|| {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .map(|dir| dir.join("python3"))
        .find(|candidate| candidate.is_file())
        .map(|candidate| path_str(&candidate))
        .expect("python3 on PATH (it runs the fake f3rt-tool child)")
});

/// A scratch repository root: games/fixture/config.toml, roms/fixture/main, bin/ for fake tools.
struct Root {
    dir: TempDir,
}

impl Root {
    fn new() -> Root {
        Root {
            dir: scratch("bridge"),
        }
    }

    fn path(&self) -> String {
        path_str(self.dir.path())
    }

    fn in_root(&self, parts: &[&str]) -> PathBuf {
        parts
            .iter()
            .fold(self.dir.path().to_path_buf(), |path, part| path.join(part))
    }

    fn mkdirs(&self, parts: &[&str]) -> PathBuf {
        let path = self.in_root(parts);
        std::fs::create_dir_all(&path).expect("create directory");
        path
    }

    /// An executable shell script.
    fn script(&self, name: &str, body: &str) -> PathBuf {
        let path = self.mkdirs(&["bin"]).join(name);
        write_file(&path, format!("#!/bin/sh\n{body}\n"));
        make_executable(&path);
        path
    }

    fn fake_runtime(&self, name: &str, mode: &str) -> PathBuf {
        self.script(name, &exec_fake(mode))
    }

    fn fixture(&self) {
        let rom = fixture_rom();
        let rom_dir = self.mkdirs(&["roms", "fixture"]);
        let config_dir = self.mkdirs(&["games", "fixture"]);
        write_file(rom_dir.join("main"), &rom);
        write_file(config_dir.join("config.toml"), fixture_config(&rom));
    }
}

fn exec_fake(mode: &str) -> String {
    format!("exec '{}' '{FAKE_CHILD}' {mode} \"$@\"", *PYTHON)
}

// ---- a minimal MCP client over `f3recomp mcp` ----

const TIMEOUT: Duration = Duration::from_secs(20);
const EXIT_TIMEOUT: Duration = Duration::from_secs(15);

fn spawn_server(root: &Root, extra: &[&str], envs: &[(&str, String)]) -> Client {
    let mut argv = vec![
        F3RECOMP.to_owned(),
        "mcp".to_owned(),
        "--root".to_owned(),
        root.path(),
    ];
    argv.extend(extra.iter().map(|arg| (*arg).to_owned()));
    Client::spawn(&argv, envs, stderr_in(root.dir.path()), TIMEOUT)
}

fn initialize(client: &mut Client) {
    client.initialize_with("2025-11-25", "mcp_bridge_test");
}

fn finish(client: &mut Client) {
    client.finish(EXIT_TIMEOUT, "server did not exit after EOF");
}

fn expect_notification(client: &mut Client, method: &str) {
    client.expect_notification(method, TIMEOUT);
}

/// Runs `body` against a server on `root` whose runtime timeout is 2 seconds, then closes its stdin: the end of
/// input must also end in-flight calls and every child.
fn with_server(root: &Root, body: impl FnOnce(&mut Client)) {
    root.fixture();
    let mut client = spawn_server(root, &[], &[("F3RECOMP_MCP_TIMEOUT", "2".to_owned())]);
    initialize(&mut client);
    body(&mut client);
    finish(&mut client);
}

fn alive(pid: u32) -> bool {
    Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

fn open_session(client: &mut Client, session_id: Option<&str>, tool: &str) -> Value {
    let mut arguments = json!({"game": "fixture", "tool_path": tool});
    if let Some(id) = session_id {
        arguments = with(arguments, json!({"session_id": id}));
    }
    structured(&client.ok_call("session_open", arguments)).clone()
}

fn sessions(client: &mut Client) -> Vec<Value> {
    let listing = client.ok_call("session_list", json!({}));
    items(field("sessions", structured(&listing))).clone()
}

fn session_state(client: &mut Client, id: &str) -> Value {
    sessions(client)
        .into_iter()
        .find(|session| field("session_id", session) == &json!(id))
        .unwrap_or_else(|| panic!("no session {id}"))
}

fn has_tool(names: &[String], name: &str) -> bool {
    names.iter().any(|n| n == name)
}

fn echo_text(client: &mut Client) -> String {
    text_of(&client.ok_call("rt_echo", json!({})))
}

// ---- concurrency ----

/// A bridged call that never returns neither blocks ping nor session_close, ends in a timeout error on its own,
/// and does not keep the server alive after the client hangs up.
#[test]
fn stalled_call_keeps_the_server_responsive() {
    let _guard = serial();
    let root = Root::new();
    with_server(&root, |client| {
        open_session(
            client,
            None,
            &path_str(&root.fake_runtime("fake-normal", "normal-a")),
        );
        let hang = client.send_call("rt_hang", json!({}));
        let ping = client.send_request("ping", json!({}));
        result_of(client.await_response(ping, Duration::from_secs_f64(1.0)));
        assert!(
            !client.has_response(hang),
            "the stuck call is still pending"
        );
        // tools/list and session_list also stay live.
        assert!(
            has_tool(&client.tool_names(), "rt_echo"),
            "tools/list answers"
        );
        assert!(!sessions(client).is_empty(), "session_list answers");
        let timed_out = client.await_response(hang, Duration::from_secs(10));
        let result = result_of(timed_out);
        assert!(is_error(&result), "timeout is an error result");
        check_contains("timeout message", "timed out", &text_of(&result));
        // Calls queue behind a stuck one per session, but the session is still usable afterwards.
        assert_eq!(
            echo_text(client),
            "from normal-a echo",
            "session still serves"
        );
        // A second stuck call, ended by session_close while in flight.
        let hang2 = client.send_call("rt_hang", json!({}));
        let closed = client.call("session_close", json!({}));
        assert!(
            !is_error(&closed),
            "session_close works during a stuck call"
        );
        let result2 = result_of(client.await_response(hang2, Duration::from_secs(10)));
        assert!(
            is_error(&result2),
            "the in-flight call fails once its session is closed"
        );
        // One more stuck call left in flight when the client hangs up: finish checks the server exits.
        open_session(
            client,
            None,
            &path_str(&root.fake_runtime("fake-normal", "normal-a")),
        );
        client.send_call("rt_hang", json!({}));
    });
}

#[test]
fn cancelled_call() {
    let _guard = serial();
    let root = Root::new();
    with_server(&root, |client| {
        open_session(
            client,
            None,
            &path_str(&root.fake_runtime("fake-normal", "normal-a")),
        );
        let hang = client.send_call("rt_hang", json!({}));
        client.send_line(
            &json!({
                "jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": hang},
            })
            .to_string(),
        );
        // A cancelled request gets no response; the session is free again at once.
        assert_eq!(
            echo_text(client),
            "from normal-a echo",
            "session serves after a cancel"
        );
        assert!(
            !client.has_response(hang),
            "no response to the cancelled call"
        );
    });
}

#[test]
fn handshake_timeout() {
    let _guard = serial();
    let root = Root::new();
    with_server(&root, |client| {
        let pid_file = root.in_root(&["stall.pid"]);
        let tool = root.script(
            "fake-stall",
            &format!(
                "echo $$ > {}\n{}",
                pid_file.display(),
                exec_fake("stall-handshake")
            ),
        );
        let started = Instant::now();
        let message = client.failed_call(
            "session_open",
            json!({"game": "fixture", "tool_path": path_str(&tool)}),
        );
        check_contains("handshake timeout", "timed out", &message);
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "bounded by the timeout, not forever"
        );
        let pid: u32 = read_file(&pid_file).trim().parse().expect("pid file");
        assert!(!alive(pid), "the stalled child was cleaned up");
        assert!(sessions(client).is_empty(), "no session was registered");
        // The server is still fine.
        assert_eq!(client.request("ping", json!({})), json!({}), "ping");
    });
}

/// --game discovers the runtime's tools beside the server: a stalled child delays nothing, and the end of input
/// does not wait for it.
#[test]
fn game_discovery_stalls() {
    let _guard = serial();
    let root = Root::new();
    root.fixture();
    let build = root.mkdirs(&["build", "fixture"]);
    let tool = build.join("f3rt-tool");
    write_file(
        &tool,
        format!("#!/bin/sh\n{}\n", exec_fake("stall-handshake")),
    );
    make_executable(&tool);
    let mut client = spawn_server(
        &root,
        &["--game", "fixture"],
        &[("F3RECOMP_MCP_TIMEOUT", "30".to_owned())],
    );
    let started = Instant::now();
    initialize(&mut client);
    client.request("ping", json!({}));
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "initialize does not wait for discovery"
    );
    let ended = Instant::now();
    finish(&mut client);
    assert!(
        ended.elapsed() < Duration::from_secs(10),
        "EOF does not wait out the 30s handshake"
    );
}

#[test]
fn child_protocol_version() {
    let _guard = serial();
    let root = Root::new();
    with_server(&root, |client| {
        let tool = path_str(&root.fake_runtime("fake-badproto", "bad-protocol"));
        let message = client.failed_call(
            "session_open",
            json!({"game": "fixture", "tool_path": tool}),
        );
        check_contains("protocol version", "protocolVersion", &message);
        check_contains("names the bad version", "1999-01-01", &message);
    });
}

// ---- sessions ----

/// The default session is the newest live one; explicit ids are checked against their own tools.
#[test]
fn failover_when_the_newest_child_dies() {
    let _guard = serial();
    let root = Root::new();
    with_server(&root, |client| {
        open_session(
            client,
            Some("a"),
            &path_str(&root.fake_runtime("fake-a", "normal-a")),
        );
        open_session(
            client,
            Some("b"),
            &path_str(&root.fake_runtime("fake-b", "normal-b")),
        );
        assert_eq!(
            field("active", &session_state(client, "b")),
            &json!(true),
            "b is active"
        );
        assert_eq!(
            field("active", &session_state(client, "a")),
            &json!(false),
            "a is not"
        );
        assert_eq!(
            echo_text(client),
            "from normal-b echo",
            "default goes to the newest"
        );
        let names = client.tool_names();
        assert!(
            has_tool(&names, "rt_only_b") && !has_tool(&names, "rt_only_a"),
            "b's tools are advertised"
        );
        // Another session's tool is reachable with its id, and refused without it.
        assert_eq!(
            text_of(&client.ok_call("rt_only_a", json!({"session_id": "a"}))),
            "from normal-a only_a",
            "explicit session, own tool"
        );
        check_contains(
            "not in b",
            "not available",
            &client.failed_call("rt_only_a", json!({})),
        );
        // Kill b's child.
        client.failed_call("rt_die", json!({}));
        expect_notification(client, "notifications/tools/list_changed");
        let b = session_state(client, "b");
        let a = session_state(client, "a");
        assert_eq!(field("alive", &b), &json!(false), "b is dead");
        assert_eq!(field("active", &b), &json!(false), "b is not active");
        assert_eq!(field("active", &a), &json!(true), "a took over");
        assert_eq!(
            echo_text(client),
            "from normal-a echo",
            "default routing skips the dead session"
        );
        let names = client.tool_names();
        assert!(
            has_tool(&names, "rt_only_a") && !has_tool(&names, "rt_only_b"),
            "advertised tools follow"
        );
        check_contains(
            "explicit dead session",
            "exited",
            &client.failed_call("rt_echo", json!({"session_id": "b"})),
        );
        // Closing the dead one with no id would pick a; close it by id.
        client.ok_call("session_close", json!({"session_id": "b"}));
        client.ok_call("session_close", json!({}));
        assert!(sessions(client).is_empty(), "all closed");
    });
}

#[test]
fn all_sessions_dead() {
    let _guard = serial();
    let root = Root::new();
    with_server(&root, |client| {
        open_session(
            client,
            None,
            &path_str(&root.fake_runtime("fake-a", "normal-a")),
        );
        client.failed_call("rt_die", json!({}));
        expect_notification(client, "notifications/tools/list_changed");
        check_contains(
            "no live session",
            "no live runtime session",
            &client.failed_call("rt_echo", json!({})),
        );
        assert!(
            !client.tool_names().iter().any(|n| n.starts_with("rt_")),
            "no runtime tools advertised"
        );
        // session_close with no id clears the dead one.
        client.ok_call("session_close", json!({}));
        assert!(sessions(client).is_empty(), "closed");
    });
}

// ---- a5 ----

fn read_forwarded(client: &mut Client, address: &str) -> (bool, String) {
    let result = client.call("rt_read", json!({"addr": address}));
    (is_error(&result), text_of(&result))
}

#[test]
fn a5_32_bit_arithmetic() {
    let _guard = serial();
    let root = Root::new();
    with_server(&root, |client| {
        open_session(
            client,
            None,
            &path_str(&root.fake_runtime("fake-a", "normal-a")),
        );
        let (is_err, forwarded) = read_forwarded(client, "a5+0x10");
        assert!(!is_err, "in range");
        check_contains(
            "resolved against a5",
            &(0x410000 + 0x10).to_string(),
            &forwarded,
        );
        let (is_err, forwarded) = read_forwarded(client, "A5 - 0x10");
        assert!(!is_err, "spaces and case");
        check_contains("subtracted", &(0x410000 - 0x10).to_string(), &forwarded);
        let mut reject = |address: &str| {
            let (is_err, message) = read_forwarded(client, address);
            assert!(is_err, "{address} is rejected");
            check_contains(&format!("{address} message"), "32-bit", &message);
        };
        reject("a5-0x500000"); // below zero
        reject("a5+0xffff0000"); // past 0xffffffff
        let (is_err, message) = read_forwarded(client, "a5+0x100000000");
        assert!(is_err, "offset past 32 bits is rejected");
        check_contains("offset message", "0x100000000", &message);
        // Nothing out of range reached the child; an absolute address is untouched.
        let (is_err, forwarded) = read_forwarded(client, "0x1234");
        assert!(!is_err, "plain addresses pass");
        check_contains("verbatim", "0x1234", &forwarded);
    });
}

/// rt_init changes what a5 was inferred from.
#[test]
fn rt_init_refreshes_a5() {
    let _guard = serial();
    let root = Root::new();
    with_server(&root, |client| {
        open_session(
            client,
            None,
            &path_str(&root.fake_runtime("fake-a", "normal-a")),
        );
        let empty = root.mkdirs(&["roms", "empty"]);
        let (_, forwarded) = read_forwarded(client, "a5+0x10");
        check_contains("a5 known", "4259856", &forwarded);
        // A ROM directory without the game's ROMs: a5 cannot be resolved there, and must not fall back to the old
        // one.
        let init = client.ok_call("rt_init", json!({"rom_dir": path_str(&empty)}));
        check_contains("init was forwarded", "empty", &text_of(&init));
        let (is_err, message) = read_forwarded(client, "a5+0x10");
        assert!(is_err, "stale a5 is not reused");
        check_contains(
            "says a5 cannot be resolved",
            "cannot resolve an a5-relative address",
            &message,
        );
        check_contains("names the new rom_dir", "empty", &message);
        // Back to the real directory: resolvable again.
        client.ok_call(
            "rt_init",
            json!({"rom_dir": path_str(&root.in_root(&["roms", "fixture"]))}),
        );
        let (is_err, _) = read_forwarded(client, "a5+0x10");
        assert!(!is_err, "resolvable again");
        // A different ROM set: a5 from this config no longer applies.
        client.ok_call("rt_init", json!({"set": "othersetname"}));
        let (is_err, message) = read_forwarded(client, "a5+0x10");
        assert!(is_err, "set change blocks a5");
        check_contains("names the set", "othersetname", &message);
        // init without a rom_dir keeps the session's ROM directory.
        let init = client.ok_call("rt_init", json!({"set": "fixture"}));
        check_contains("rom_dir injected", "fixture", &text_of(&init));
        let (is_err, _) = read_forwarded(client, "a5+0x10");
        assert!(!is_err, "original set resolves again");
    });
}

// ---- tool_path ----

#[test]
fn slashless_name_is_not_a_cwd_file() {
    let _guard = serial();
    let root = Root::new();
    with_server(&root, |client| {
        root.fake_runtime("f3fake-tool", "normal-a");
        // Not on PATH (the server's cwd has no such file either): refused, not looked up in the cwd.
        let message = client.failed_call(
            "session_open",
            json!({"game": "fixture", "tool_path": "f3fake-tool"}),
        );
        check_contains("slashless name needs PATH", "not found on PATH", &message);
        // A relative path with a slash is taken against the working directory and shown absolute.
        let basename = root
            .dir
            .path()
            .file_name()
            .and_then(|n| n.to_str())
            .expect("root name");
        let relative = format!("{basename}/bin/f3fake-tool");
        let opened = open_session(client, None, &relative);
        let binary = string(field("binary", &opened));
        assert!(!binary.is_empty(), "binary is resolved");
        assert!(
            !is_error(&client.call("rt_echo", json!({}))),
            "session works"
        );
        client.ok_call("session_close", json!({}));
    });
}

#[test]
fn slashless_name_found_on_path() {
    let _guard = serial();
    let root = Root::new();
    root.fake_runtime("f3fake-path-tool", "normal-a");
    root.fixture();
    let old_path = std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_owned());
    let path = format!("{}:{old_path}", root.in_root(&["bin"]).display());
    let mut client = spawn_server(
        &root,
        &[],
        &[("F3RECOMP_MCP_TIMEOUT", "2".to_owned()), ("PATH", path)],
    );
    initialize(&mut client);
    let opened = open_session(&mut client, None, "f3fake-path-tool");
    let binary = string(field("binary", &opened));
    let binary = if std::path::Path::new(binary).is_relative() {
        root.in_root(&[binary])
    } else {
        PathBuf::from(binary)
    };
    assert_eq!(
        binary,
        root.in_root(&["bin", "f3fake-path-tool"]),
        "resolved through PATH to the absolute file"
    );
    assert_eq!(
        echo_text(&mut client),
        "from normal-a echo",
        "and it spawns"
    );
    client.ok_call("session_close", json!({}));
    finish(&mut client);
}

// ---- one-shot runners ----

fn one_shot_args(tool: &std::path::Path, extra: Value) -> Value {
    with(
        json!({"game": "fixture", "tool_path": path_str(tool)}),
        extra,
    )
}

#[test]
fn one_shot_bad_counts_rejected_before_spawning() {
    let _guard = serial();
    let root = Root::new();
    with_server(&root, |client| {
        let marker = root.in_root(&["ran-marker"]);
        let tool = root.script(
            "marker-tool",
            &format!("touch {}\necho '{{}}'", marker.display()),
        );
        let cases = [
            ("negative frames", json!({"frames": -1}), "frames"),
            ("huge frames", json!({"frames": 0x8000_0000_i64}), "frames"),
            ("negative seed", json!({"seed": -5}), "seed"),
            (
                "negative frames via args",
                json!({"args": ["--frames", "-3"]}),
                "--frames",
            ),
        ];
        for (what, args, needle) in cases {
            let message = client.failed_call("gameplay", one_shot_args(&tool, args));
            check_contains(what, needle, &message);
            assert!(!marker.exists(), "{what}: nothing was spawned");
        }
        client.ok_call("gameplay", one_shot_args(&tool, json!({"frames": 10})));
        assert!(marker.exists(), "valid frames run");
    });
}

#[test]
fn one_shot_signals_are_reported() {
    let _guard = serial();
    let root = Root::new();
    with_server(&root, |client| {
        let tool = root.script("killed-tool", "kill -KILL $$");
        let result = client.call("gameplay", one_shot_args(&tool, json!({})));
        assert!(is_error(&result), "a killed run is an error");
        let body = structured(&result);
        assert!(field("exit_code", body).is_null(), "exit_code is null");
        let signal = field("signal", body);
        assert_eq!(field("number", signal), &json!(9), "POSIX number");
        assert_eq!(field("name", signal), &json!("SIGKILL"), "POSIX name");
        let tool = root.script("term-tool", "kill -TERM $$");
        let result = client.call("motion", one_shot_args(&tool, json!({})));
        let signal = field("signal", structured(&result));
        assert_eq!(field("number", signal), &json!(15), "SIGTERM");
        let tool = root.script("exit-tool", "echo '{\"ok\": true}'; exit 3");
        let result = client.call("sprite_check", one_shot_args(&tool, json!({})));
        assert!(is_error(&result), "nonzero exit is an error");
        assert_eq!(
            field("exit_code", structured(&result)),
            &json!(3),
            "exit code kept"
        );
        assert!(
            structured(&result).get("signal").is_none(),
            "no signal field"
        );
    });
}

#[test]
fn one_shot_stdin_is_isolated() {
    let _guard = serial();
    let root = Root::new();
    with_server(&root, |client| {
        let tool = root.script(
            "stdin-tool",
            "n=$(cat | wc -c)\necho \"{\\\"stdin_bytes\\\": $n}\"",
        );
        // If the child inherited the MCP stream, cat would wait for the client; EOF returns at once.
        let result = client.ok_call("gameplay", one_shot_args(&tool, json!({})));
        assert_eq!(
            field("stdin_bytes", field("result", structured(&result))),
            &json!(0),
            "stdin is empty"
        );
    });
}

#[test]
fn one_shot_output_is_capped() {
    let _guard = serial();
    let root = Root::new();
    with_server(&root, |client| {
        let tool = root.script("flood-tool", "yes | head -c 40000000");
        let message = client.failed_call("gameplay", one_shot_args(&tool, json!({})));
        check_contains("cap message", "more than", &message);
    });
}

#[test]
fn one_shot_stdout_must_be_json() {
    let _guard = serial();
    let root = Root::new();
    with_server(&root, |client| {
        let tool = root.script("plain-tool", "echo not json");
        let result = client.call("gameplay", one_shot_args(&tool, json!({})));
        assert!(is_error(&result), "non-JSON stdout is an error");
        assert!(
            structured(&result).to_string().contains("not json"),
            "stdout kept for diagnosis"
        );
        let tool = root.script("silent-tool", "exit 0");
        assert!(
            is_error(&client.call("gameplay", one_shot_args(&tool, json!({})))),
            "empty stdout is an error"
        );
        let tool = root.script("json-tool", "echo '{\"frames\": 3}'");
        let result = client.ok_call("gameplay", one_shot_args(&tool, json!({})));
        assert_eq!(
            field("frames", field("result", structured(&result))),
            &json!(3),
            "JSON passes"
        );
    });
}
