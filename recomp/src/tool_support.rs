//! Shared plumbing for the MCP tools of `f3recomp mcp`: argument access, schemas, result builders and
//! cancellation.

use serde_json::{Map, Value, json};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock};

/// Raised by tool handlers for bad arguments and failed operations; becomes an `isError` result.
/// `Cancelled` ends the call without a response.
#[derive(Debug)]
pub enum ToolError {
    Message(String),
    Cancelled,
}

impl ToolError {
    pub fn msg(message: impl Into<String>) -> Self {
        ToolError::Message(message.into())
    }
}

/// The text of an error the way the OCaml tool printed it: the OS message without Rust's "(os error N)".
pub fn error_text(error: &dyn std::fmt::Display) -> String {
    let text = error.to_string();
    match text.rfind(" (os error ") {
        Some(at) if text.ends_with(')') => text[..at].to_string(),
        _ => text,
    }
}

impl<E: std::error::Error> From<E> for ToolError {
    fn from(error: E) -> Self {
        ToolError::Message(error_text(&error))
    }
}

macro_rules! fail {
    ($($arg:tt)*) => {
        return Err($crate::tool_support::ToolError::Message(format!($($arg)*)))
    };
}

/// An OCaml `%S`-style quoted string.
pub fn quoted(text: &str) -> String {
    format!("{text:?}")
}

/// Cooperative cancellation of one in-flight tool call.
#[derive(Clone, Default)]
pub struct Cancel(Arc<AtomicBool>);

impl Cancel {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }

    pub fn check(&self) -> Result<(), ToolError> {
        if self.is_cancelled() {
            Err(ToolError::Cancelled)
        } else {
            Ok(())
        }
    }
}

/// `Filename.concat`.
pub fn concat(dir: &str, file: &str) -> String {
    if dir.is_empty() || dir.ends_with('/') {
        format!("{dir}{file}")
    } else {
        format!("{dir}/{file}")
    }
}

/// Hexadecimal with an optional `0x` or `$` prefix. Wider than 32 bits is still a number here: callers
/// range-check and name the offending text.
pub fn parse_address(text: &str) -> Result<i64, ToolError> {
    let digits = text
        .strip_prefix("0x")
        .or_else(|| text.strip_prefix('$'))
        .unwrap_or(text);
    if !digits.starts_with(['+', '-'])
        && let Ok(value) = i64::from_str_radix(digits, 16)
    {
        return Ok(value);
    }
    Ok(i64::from(f3recomp::inspect::parse_address(text)?))
}

// ---- arguments ----

type Fields = Map<String, Value>;

pub fn fields(args: &Value) -> Result<&Fields, ToolError> {
    static EMPTY: LazyLock<Fields> = LazyLock::new(Map::new);
    match args {
        Value::Object(map) => Ok(map),
        Value::Null => Ok(&EMPTY),
        _ => fail!("arguments must be an object"),
    }
}

pub fn member<'a>(key: &str, args: &'a Value) -> Result<Option<&'a Value>, ToolError> {
    Ok(fields(args)?.get(key).filter(|value| !value.is_null()))
}

pub fn string_arg(key: &str, args: &Value) -> Result<Option<String>, ToolError> {
    match member(key, args)? {
        None => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(_) => fail!("{} must be a string", quoted(key)),
    }
}

pub fn require_string(key: &str, args: &Value) -> Result<String, ToolError> {
    match string_arg(key, args)? {
        Some(text) => Ok(text),
        None => fail!("missing argument {}", quoted(key)),
    }
}

pub fn int_arg(key: &str, args: &Value) -> Result<Option<i64>, ToolError> {
    match member(key, args)? {
        None => Ok(None),
        Some(Value::Number(number)) => match number.as_i64() {
            Some(n) => Ok(Some(n)),
            None => fail!("{} must be an integer", quoted(key)),
        },
        Some(Value::String(text)) => Ok(Some(parse_address(text)?)),
        Some(_) => fail!("{} must be an integer", quoted(key)),
    }
}

/// Rejects argument names the tool's schema does not declare, so a typo is an error, not a silent default.
pub fn check_known(schema: &Value, args: &Value) -> Result<(), ToolError> {
    let declared = schema.get("properties").and_then(Value::as_object);
    for key in fields(args)?.keys() {
        if !declared.is_some_and(|props| props.contains_key(key)) {
            fail!("unknown argument {}", quoted(key));
        }
    }
    Ok(())
}

// ---- schemas ----

/// `schema` with its description appended last.
fn described(description: &str, mut schema: Value) -> Value {
    schema["description"] = Value::String(description.to_string());
    schema
}

pub fn string_prop(description: &str) -> Value {
    described(description, json!({ "type": "string" }))
}

pub fn bool_prop(description: &str) -> Value {
    described(description, json!({ "type": "boolean" }))
}

pub fn int_prop(description: &str) -> Value {
    described(description, json!({ "type": "integer" }))
}

/// Integers or hex strings ("0x400", "$400").
pub fn address_prop(description: &str) -> Value {
    described(description, json!({ "type": ["integer", "string"] }))
}

pub fn enum_prop(description: &str, values: &[&str]) -> Value {
    described(description, json!({ "type": "string", "enum": values }))
}

pub fn string_array_prop(description: &str) -> Value {
    json!({ "type": "array", "items": { "type": "string" }, "description": description })
}

pub fn object_schema(required: &[&str], properties: Vec<(&str, Value)>) -> Value {
    let properties: Fields = properties
        .into_iter()
        .map(|(key, value)| (key.to_string(), value))
        .collect();
    json!({
        "type": "object",
        "properties": properties,
        "required": required,
        "additionalProperties": false,
    })
}

// ---- results ----

/// A structured result: the JSON object, also serialised as text for clients that only read content. MCP
/// requires structuredContent to be an object, so any other value is wrapped as `{"<key>": value}` (`key`
/// defaults to "result").
pub fn structured(json: Value, key: Option<&str>) -> Value {
    let json = match json {
        Value::Object(_) => json,
        other => {
            let mut wrapped = Map::new();
            wrapped.insert(key.unwrap_or("result").to_string(), other);
            Value::Object(wrapped)
        }
    };
    json!({
        "content": [{ "type": "text", "text": json.to_string() }],
        "structuredContent": json,
    })
}

pub fn error_result(message: impl Into<String>) -> Value {
    json!({ "content": [{ "type": "text", "text": message.into() }], "isError": true })
}

/// Runs a tool body, mapping expected failures to an `isError` result. `None`: the call was cancelled and
/// gets no response.
pub fn protect(body: impl FnOnce() -> Result<Value, ToolError>) -> Option<Value> {
    match body() {
        Ok(result) => Some(result),
        Err(ToolError::Message(message)) => Some(error_result(message)),
        Err(ToolError::Cancelled) => None,
    }
}
