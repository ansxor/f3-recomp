//! Typed access to a TOML table that reports the dotted path of every bad value.

use toml::{Table as Fields, Value};

use crate::base::error::Result;
use crate::fail;

pub struct Table<'a> {
    pub where_: String,
    fields: Option<&'a Fields>,
}

impl<'a> Table<'a> {
    pub fn create(where_: &str, value: &'a Value) -> Result<Table<'a>> {
        match value {
            Value::Table(fields) => Ok(Table {
                where_: where_.to_string(),
                fields: Some(fields),
            }),
            _ => fail!(where = where_, "expected a table"),
        }
    }

    pub fn reject_unknown(&self, allowed: &[&str]) -> Result<()> {
        let unknown: Vec<&str> = self
            .fields
            .into_iter()
            .flat_map(|fields| fields.keys())
            .map(String::as_str)
            .filter(|key| !allowed.contains(key))
            .collect();
        if unknown.is_empty() {
            Ok(())
        } else {
            fail!(where = &self.where_, "unknown keys: {}", unknown.join(", "))
        }
    }

    fn child(&self, key: &str) -> String {
        format!("{}.{key}", self.where_)
    }

    pub fn optional<T>(
        &self,
        key: &str,
        decode: impl FnOnce(&str, &Value) -> Result<T>,
    ) -> Result<Option<T>> {
        match self.fields.and_then(|fields| fields.get(key)) {
            Some(value) => decode(&self.child(key), value).map(Some),
            None => Ok(None),
        }
    }

    pub fn required<T>(
        &self,
        key: &str,
        decode: impl FnOnce(&str, &Value) -> Result<T>,
    ) -> Result<T> {
        match self.optional(key, decode)? {
            Some(value) => Ok(value),
            None => fail!(where = &self.where_, "missing '{key}'"),
        }
    }

    pub fn default<T>(
        &self,
        key: &str,
        decode: impl FnOnce(&str, &Value) -> Result<T>,
        fallback: T,
    ) -> Result<T> {
        Ok(self.optional(key, decode)?.unwrap_or(fallback))
    }

    /// A sub-table that may be absent, in which case it is empty.
    pub fn section(&self, key: &str) -> Result<Table<'a>> {
        match self.fields.and_then(|fields| fields.get(key)) {
            Some(value) => Table::create(&self.child(key), value),
            None => Ok(Table {
                where_: self.child(key),
                fields: None,
            }),
        }
    }
}

pub fn array<'v>(where_: &str, value: &'v Value) -> Result<&'v Vec<Value>> {
    match value {
        Value::Array(values) => Ok(values),
        _ => fail!(where = where_, "expected an array"),
    }
}

pub fn list<T>(
    decode: impl Fn(&str, &Value) -> Result<T>,
) -> impl Fn(&str, &Value) -> Result<Vec<T>> {
    move |where_, value| {
        array(where_, value)?
            .iter()
            .enumerate()
            .map(|(index, value)| decode(&format!("{where_}[{index}]"), value))
            .collect()
    }
}

pub fn string(where_: &str, value: &Value) -> Result<String> {
    match value {
        Value::String(value) => Ok(value.clone()),
        _ => fail!(where = where_, "expected a string"),
    }
}

pub fn int(where_: &str, value: &Value) -> Result<i64> {
    match value {
        Value::Integer(value) => Ok(*value),
        _ => fail!(where = where_, "expected an integer"),
    }
}

pub fn boolean(where_: &str, value: &Value) -> Result<bool> {
    match value {
        Value::Boolean(value) => Ok(*value),
        _ => fail!(where = where_, "expected a boolean"),
    }
}

/// OCaml `int_of_string_opt` on the spellings an address string can take: an optionally signed
/// decimal with `_` separators, or `0x` hexadecimal.
fn parse_address(text: &str) -> Option<i64> {
    let digits_ok = |digits: &str, radix: u32| {
        digits.chars().next().is_some_and(|c| c.is_digit(radix))
            && digits.chars().all(|c| c == '_' || c.is_digit(radix))
    };
    let lowered = text.to_ascii_lowercase();
    if let Some(hex) = lowered.strip_prefix("0x") {
        return digits_ok(hex, 16)
            .then(|| i64::from_str_radix(&hex.replace('_', ""), 16).ok())
            .flatten();
    }
    let (negative, digits) = match text.as_bytes().first() {
        Some(b'+') => (false, &text[1..]),
        Some(b'-') => (true, &text[1..]),
        _ => (false, text),
    };
    if !digits_ok(digits, 10) {
        return None;
    }
    let magnitude = digits.replace('_', "");
    let signed = if negative {
        format!("-{magnitude}")
    } else {
        magnitude
    };
    signed.parse().ok()
}

pub fn address(where_: &str, value: &Value) -> Result<i64> {
    match value {
        Value::String(value) => match parse_address(value.trim()) {
            Some(address) => Ok(address),
            None => fail!(where = where_, "expected an integer address"),
        },
        value => int(where_, value),
    }
}
