//! Compact JSON writer and strict parser.
//!
//! [`Json`] (`serde_json::Value`, insertion-ordered) is the working type. [`Tree`] is the exact
//! parse tree: objects are ordered pair lists that keep duplicate keys, so a document survives
//! [`parse_tree`] and [`Tree::to_string`] unchanged. [`parse`] reads a [`Tree`] and converts it to a
//! [`Json`], where the first occurrence of a duplicated key wins (the same entry [`Tree::member`]
//! and [`member`] find).

use std::fmt::Write;

use serde_json::Number;
pub use serde_json::{Map, Value as Json, json};

fn escape(out: &mut String, text: &str) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => write!(out, "\\u{:04x}", c as u32).unwrap(),
            c => out.push(c),
        }
    }
    out.push('"');
}

/// C `%.17g`.
fn general17(value: f64) -> String {
    let scientific = format!("{value:.16e}");
    let (mantissa, exponent) = scientific.split_once('e').unwrap();
    let exponent: i32 = exponent.parse().unwrap();
    let strip = |text: &str| -> String {
        if text.contains('.') {
            text.trim_end_matches('0').trim_end_matches('.').to_string()
        } else {
            text.to_string()
        }
    };
    if !(-4..17).contains(&exponent) {
        let sign = if exponent < 0 { '-' } else { '+' };
        format!("{}e{}{:02}", strip(mantissa), sign, exponent.abs())
    } else {
        strip(&format!("{:.*}", (16 - exponent) as usize, value))
    }
}

fn float_text(value: f64) -> String {
    if value.fract() == 0.0 && value.abs() < 1e15 {
        format!("{value:.0}")
    } else {
        general17(value)
    }
}

/// An exact JSON parse tree whose objects are ordered `(key, value)` lists.
#[derive(Debug, Clone, PartialEq)]
pub enum Tree {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    String(String),
    Array(Vec<Tree>),
    Object(Vec<(String, Tree)>),
}

fn write_int(out: &mut String, value: impl std::fmt::Display) {
    write!(out, "{value}").unwrap();
}

fn write_float(out: &mut String, value: f64) {
    out.push_str(&if value.is_finite() {
        float_text(value)
    } else {
        "null".to_string()
    });
}

fn write_tree(out: &mut String, tree: &Tree) {
    match tree {
        Tree::Null => out.push_str("null"),
        Tree::Bool(value) => out.push_str(if *value { "true" } else { "false" }),
        Tree::Int(value) => write_int(out, value),
        Tree::Float(value) => write_float(out, *value),
        Tree::String(text) => escape(out, text),
        Tree::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_tree(out, item);
            }
            out.push(']');
        }
        Tree::Object(fields) => {
            out.push('{');
            for (i, (key, item)) in fields.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                escape(out, key);
                out.push(':');
                write_tree(out, item);
            }
            out.push('}');
        }
    }
}

/// Compact JSON, byte for byte what [`to_string`] writes for the equivalent [`Json`].
impl std::fmt::Display for Tree {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut out = String::with_capacity(256);
        write_tree(&mut out, self);
        f.write_str(&out)
    }
}

impl Tree {
    /// Value of the first field with this key; `None` for missing fields and non-objects.
    pub fn member(&self, key: &str) -> Option<&Tree> {
        match self {
            Tree::Object(fields) => fields
                .iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value),
            _ => None,
        }
    }

    /// The working representation. Duplicate keys keep their first value; non-finite floats
    /// become `null`.
    pub fn into_json(self) -> Json {
        match self {
            Tree::Null => Json::Null,
            Tree::Bool(value) => Json::Bool(value),
            Tree::Int(value) => Json::Number(value.into()),
            Tree::Float(value) => Number::from_f64(value).map_or(Json::Null, Json::Number),
            Tree::String(text) => Json::String(text),
            Tree::Array(items) => Json::Array(items.into_iter().map(Tree::into_json).collect()),
            Tree::Object(fields) => {
                let mut map = Map::new();
                for (key, item) in fields {
                    if !map.contains_key(&key) {
                        map.insert(key, item.into_json());
                    }
                }
                Json::Object(map)
            }
        }
    }
}

fn write_value(out: &mut String, value: &Json) {
    match value {
        Json::Null => out.push_str("null"),
        Json::Bool(value) => out.push_str(if *value { "true" } else { "false" }),
        Json::Number(number) => {
            if let Some(value) = number.as_i64() {
                write_int(out, value);
            } else if let Some(value) = number.as_u64() {
                write_int(out, value);
            } else {
                write_float(out, number.as_f64().unwrap());
            }
        }
        Json::String(text) => escape(out, text),
        Json::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_value(out, item);
            }
            out.push(']');
        }
        Json::Object(fields) => {
            out.push('{');
            for (i, (key, item)) in fields.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                escape(out, key);
                out.push(':');
                write_value(out, item);
            }
            out.push('}');
        }
    }
}

/// Compact JSON. Non-finite floats become `null`; integral floats below 1e15 print without a
/// fraction; other floats print as C `%.17g`.
pub fn to_string(value: &Json) -> String {
    let mut out = String::with_capacity(256);
    write_value(&mut out, value);
    out
}

/// Field of an object; `None` for missing fields and non-objects.
pub fn member<'a>(value: &'a Json, key: &str) -> Option<&'a Json> {
    value.as_object().and_then(|fields| fields.get(key))
}

/// The `"0x%06x"` spelling used for address-like strings.
pub fn hex(value: i64) -> Json {
    Json::String(format!("0x{value:06x}"))
}

struct Input<'a> {
    text: &'a str,
    bytes: &'a [u8],
    pos: usize,
}

type Parse<T> = Result<T, String>;

const MAX_DEPTH: usize = 512;

impl Input<'_> {
    fn fail<T>(&self, message: &str) -> Parse<T> {
        Err(format!("{message} at offset {}", self.pos))
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn skip_space(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\r' | b'\n')) {
            self.pos += 1;
        }
    }

    fn expect(&mut self, byte: u8) -> Parse<()> {
        if self.peek() == Some(byte) {
            self.pos += 1;
            Ok(())
        } else {
            self.fail(&format!("expected '{}'", byte as char))
        }
    }

    fn literal(&mut self, word: &str, value: Tree) -> Parse<Tree> {
        if self.bytes[self.pos..].starts_with(word.as_bytes()) {
            self.pos += word.len();
            Ok(value)
        } else {
            self.fail("invalid literal")
        }
    }

    fn hex4(&mut self) -> Parse<u32> {
        if self.pos + 4 > self.bytes.len() {
            return self.fail("truncated \\u escape");
        }
        let digits = &self.bytes[self.pos..self.pos + 4];
        if !digits.iter().all(u8::is_ascii_hexdigit) {
            return self.fail("invalid \\u escape");
        }
        self.pos += 4;
        Ok(u32::from_str_radix(std::str::from_utf8(digits).unwrap(), 16).unwrap())
    }

    fn unicode_escape(&mut self, out: &mut String) -> Parse<()> {
        let high = self.hex4()?;
        let code = if (0xd800..0xdc00).contains(&high) {
            if self.peek() == Some(b'\\') && self.bytes.get(self.pos + 1) == Some(&b'u') {
                self.pos += 2;
                let low = self.hex4()?;
                if !(0xdc00..=0xdfff).contains(&low) {
                    return self.fail("invalid surrogate pair");
                }
                0x10000 + ((high - 0xd800) << 10) + (low - 0xdc00)
            } else {
                return self.fail("lone surrogate");
            }
        } else if (0xdc00..0xe000).contains(&high) {
            return self.fail("lone surrogate");
        } else {
            high
        };
        out.push(char::from_u32(code).unwrap());
        Ok(())
    }

    fn string(&mut self) -> Parse<String> {
        self.expect(b'"')?;
        let mut out = String::new();
        loop {
            match self.peek() {
                None => return self.fail("unterminated string"),
                Some(b'"') => {
                    self.pos += 1;
                    return Ok(out);
                }
                Some(b'\\') => {
                    self.pos += 1;
                    let Some(c) = self.peek() else {
                        return self.fail("unterminated escape");
                    };
                    self.pos += 1;
                    match c {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{8}'),
                        b'f' => out.push('\u{c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => self.unicode_escape(&mut out)?,
                        _ => {
                            self.pos -= 1;
                            return self.fail("invalid escape");
                        }
                    }
                }
                Some(c) if c < 0x20 => return self.fail("control character in string"),
                Some(_) => {
                    let start = self.pos;
                    while !matches!(self.peek(), None | Some(b'"' | b'\\'))
                        && self.peek().unwrap() >= 0x20
                    {
                        self.pos += 1;
                    }
                    out.push_str(&self.text[start..self.pos]);
                }
            }
        }
    }

    fn digits(&mut self) -> Parse<()> {
        let from = self.pos;
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.pos += 1;
        }
        if self.pos == from {
            self.fail("expected digit")
        } else {
            Ok(())
        }
    }

    fn number(&mut self) -> Parse<Tree> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        if self.peek() == Some(b'0') {
            self.pos += 1;
        } else {
            self.digits()?;
        }
        let mut integral = true;
        if self.peek() == Some(b'.') {
            integral = false;
            self.pos += 1;
            self.digits()?;
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            integral = false;
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            self.digits()?;
        }
        let text = &self.text[start..self.pos];
        if integral && let Ok(value) = text.parse::<i64>() {
            return Ok(Tree::Int(value));
        }
        Ok(Tree::Float(text.parse().unwrap()))
    }

    fn value(&mut self, depth: usize) -> Parse<Tree> {
        if depth > MAX_DEPTH {
            return self.fail("nesting too deep");
        }
        self.skip_space();
        match self.peek() {
            None => self.fail("unexpected end of input"),
            Some(b'{') => {
                self.pos += 1;
                self.skip_space();
                let mut fields = Vec::new();
                if self.peek() == Some(b'}') {
                    self.pos += 1;
                    return Ok(Tree::Object(fields));
                }
                loop {
                    self.skip_space();
                    let key = self.string()?;
                    self.skip_space();
                    self.expect(b':')?;
                    let item = self.value(depth + 1)?;
                    fields.push((key, item));
                    self.skip_space();
                    match self.peek() {
                        Some(b',') => self.pos += 1,
                        Some(b'}') => {
                            self.pos += 1;
                            return Ok(Tree::Object(fields));
                        }
                        _ => return self.fail("expected ',' or '}'"),
                    }
                }
            }
            Some(b'[') => {
                self.pos += 1;
                self.skip_space();
                let mut items = Vec::new();
                if self.peek() == Some(b']') {
                    self.pos += 1;
                    return Ok(Tree::Array(items));
                }
                loop {
                    items.push(self.value(depth + 1)?);
                    self.skip_space();
                    match self.peek() {
                        Some(b',') => self.pos += 1,
                        Some(b']') => {
                            self.pos += 1;
                            return Ok(Tree::Array(items));
                        }
                        _ => return self.fail("expected ',' or ']'"),
                    }
                }
            }
            Some(b'"') => Ok(Tree::String(self.string()?)),
            Some(b't') => self.literal("true", Tree::Bool(true)),
            Some(b'f') => self.literal("false", Tree::Bool(false)),
            Some(b'n') => self.literal("null", Tree::Null),
            Some(b'-' | b'0'..=b'9') => self.number(),
            Some(c) => {
                let c = self.text[self.pos..].chars().next().unwrap_or(c as char);
                self.fail(&format!("unexpected character '{c}'"))
            }
        }
    }
}

/// Parse one complete JSON document into its exact tree. Integers that fit `i64` become
/// [`Tree::Int`]; everything else numeric becomes [`Tree::Float`].
pub fn parse_tree(text: &str) -> Result<Tree, String> {
    let mut input = Input {
        text,
        bytes: text.as_bytes(),
        pos: 0,
    };
    let value = input.value(0)?;
    input.skip_space();
    if input.pos == text.len() {
        Ok(value)
    } else {
        Err(format!("trailing data at offset {}", input.pos))
    }
}

/// [`parse_tree`] converted to the working representation; duplicate keys keep their first value.
pub fn parse(text: &str) -> Result<Json, String> {
    parse_tree(text).map(Tree::into_json)
}
