use std::fmt::Write;

fn quote(value: &str, control: impl Fn(&mut String, u32)) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 32 => control(&mut out, c as u32),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

pub fn json(value: &str) -> String {
    quote(value, |out, code| write!(out, "\\u{code:04x}").unwrap())
}

pub fn c(value: &str) -> String {
    quote(value, |out, code| write!(out, "\\{code:03o}").unwrap())
}
