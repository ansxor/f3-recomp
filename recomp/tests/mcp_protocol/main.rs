//! Protocol-level tests of `f3recomp mcp` over stdio: structuredContent shape, protocol version negotiation,
//! JSON-RPC error codes versus `isError` results, omitted arguments, and strict input schemas. None needs a ROM
//! or a runtime.

#[path = "../api_common/mod.rs"]
mod common;

use std::time::Duration;

use common::*;
use serde_json::{Value, json};

/// Every wait for a line from the server is bounded by 60 seconds on its own.
fn spawn() -> Client {
    let mut client = Client::spawn(
        &[F3RECOMP.to_owned(), "mcp".to_owned()],
        &[],
        Stderr::Inherit,
        Duration::from_secs(60),
    );
    client.per_read_timeout = true;
    client
}

/// Runs `body` against a freshly initialized server, then closes its stdin and waits for it to exit.
fn with_server(version: &str, body: impl FnOnce(&mut Client, &Value)) {
    let mut client = spawn();
    let init = client.initialize_with(version, "mcp_protocol_test");
    body(&mut client, &init);
    client.finish_blocking();
}

const LATEST: &str = "2025-11-25";

fn call_raw(client: &mut Client, params: Value) -> Value {
    client.request_raw("tools/call", params)
}

fn call_args(name: &str, arguments: Value) -> Value {
    json!({"name": name, "arguments": arguments})
}

fn disasm_args() -> Value {
    json!({"pc": 0x1000, "hex": "4e75"})
}

#[test]
fn disasm_structured_is_object() {
    with_server(LATEST, |client, _| {
        let result = result_of(call_raw(client, call_args("disasm", disasm_args())));
        let structured = field("structuredContent", &result);
        assert!(
            structured.is_object(),
            "structuredContent is not an object: {structured}"
        );
        match field("lines", structured) {
            Value::Array(lines) if lines.len() == 1 => {
                assert_eq!(lines[0].get("text"), Some(&json!("rts")), "rts");
            }
            other => panic!("expected one line: {other}"),
        }
    });
}

#[test]
fn protocol_version_negotiation() {
    let version_for = |requested: &str| {
        let mut version = String::new();
        with_server(requested, |_, init| {
            if let Value::String(v) = field("protocolVersion", init) {
                version = v.clone();
            }
        });
        version
    };
    assert_eq!(
        version_for("1900-01-01"),
        LATEST,
        "unsupported version gets the latest"
    );
    assert_eq!(
        version_for("2025-03-26"),
        "2025-03-26",
        "a supported version is echoed"
    );
    assert_eq!(version_for(LATEST), LATEST, "the latest is echoed");
    assert_eq!(
        version_for("2024-11-05"),
        "2024-11-05",
        "an older supported version is echoed"
    );
}

#[test]
fn rpc_error_codes() {
    with_server(LATEST, |client, _| {
        assert_eq!(
            error_code(&client.request_raw("no/such/method", json!({}))),
            -32601,
            "unknown method"
        );
        assert_eq!(
            error_code(&call_raw(client, json!({"arguments": {}}))),
            -32602,
            "missing name"
        );
        assert_eq!(
            error_code(&call_raw(client, json!({"name": 3, "arguments": {}}))),
            -32602,
            "name of the wrong type"
        );
        assert_eq!(
            error_code(&call_raw(
                client,
                json!({"name": "disasm", "arguments": "pc=0"})
            )),
            -32602,
            "arguments is a string"
        );
        assert_eq!(
            error_code(&call_raw(
                client,
                json!({"name": "disasm", "arguments": []})
            )),
            -32602,
            "arguments is an array"
        );
        assert_eq!(
            error_code(&call_raw(client, call_args("no_such_tool", json!({})))),
            -32602,
            "unknown tool"
        );
        assert_eq!(
            error_code(&call_raw(client, call_args("rt_step", json!({})))),
            -32602,
            "runtime tool without a session"
        );
        // A tool that exists and fails is a successful JSON-RPC response with isError.
        let failed = result_of(call_raw(client, call_args("disasm", json!({}))));
        assert_eq!(
            failed.get("isError"),
            Some(&json!(true)),
            "missing argument is isError"
        );
        let bogus = result_of(call_raw(
            client,
            call_args("disasm", json!({"pc": 0, "bogus": 1})),
        ));
        assert_eq!(
            bogus.get("isError"),
            Some(&json!(true)),
            "unknown argument is isError"
        );
        // The server keeps serving after every one of those.
        assert_eq!(
            result_of(client.request_raw("ping", json!({}))),
            json!({}),
            "still serving"
        );
    });
}

#[test]
fn omitted_arguments() {
    with_server(LATEST, |client, _| {
        let result = client.request("tools/call", json!({"name": "session_list"}));
        assert_ne!(result.get("isError"), Some(&json!(true)), "not an error");
        field("sessions", field("structuredContent", &result));
        let null_args = client.request(
            "tools/call",
            json!({"name": "session_list", "arguments": null}),
        );
        assert_ne!(
            null_args.get("isError"),
            Some(&json!(true)),
            "null arguments are {{}}"
        );
    });
}

#[test]
fn strict_schemas() {
    with_server(LATEST, |client, _| {
        let listed = client.request("tools/list", json!({}));
        let tools = items(field("tools", &listed));
        assert!(!tools.is_empty(), "tools are listed");
        for tool in tools {
            let name = tool.get("name").and_then(Value::as_str).unwrap_or("?");
            assert_eq!(
                field("inputSchema", tool).get("additionalProperties"),
                Some(&json!(false)),
                "{name} has additionalProperties:false"
            );
        }
    });
}
