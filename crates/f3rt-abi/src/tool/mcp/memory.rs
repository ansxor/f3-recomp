use std::borrow::Cow;

use f3rt_machine::Machine;
use f3rt_machine::memory_map::{
    GRAPHICS_BASE, GRAPHICS_RAM_SIZE, PALETTE_BASE, PALETTE_RAM_SIZE, RAM_BASE, RAM_SIZE,
    SHARED_RAM_SIZE,
};
use serde_json::{Value, json};

use super::Args;

struct Region {
    name: &'static str,
    size: usize,
    bus_base: u32,
}

const REGIONS: [Region; 6] = [
    Region {
        name: "ram",
        size: RAM_SIZE,
        bus_base: RAM_BASE,
    },
    Region {
        name: "graphics",
        size: GRAPHICS_RAM_SIZE,
        bus_base: GRAPHICS_BASE,
    },
    Region {
        name: "palette",
        size: PALETTE_RAM_SIZE,
        bus_base: PALETTE_BASE,
    },
    Region {
        name: "control",
        size: 0x20,
        bus_base: 0x660000,
    },
    Region {
        name: "shared",
        size: SHARED_RAM_SIZE,
        bus_base: 0xc00000,
    },
    Region {
        name: "sprite_writers",
        size: 0x1000 * 4,
        bus_base: 0,
    },
];

fn region_named(name: &str) -> Result<&'static Region, String> {
    REGIONS
        .iter()
        .find(|region| region.name == name)
        .ok_or_else(|| format!("unknown region: {name}"))
}

fn region_bytes<'a>(m: &'a Machine, region: &Region) -> Result<Cow<'a, [u8]>, String> {
    match region.name {
        "ram" => Ok(Cow::Borrowed(&m.ram.0[..])),
        "graphics" => Ok(Cow::Borrowed(&m.graphics[..])),
        "palette" => Ok(Cow::Borrowed(&m.palette[..])),
        "control" => Ok(Cow::Borrowed(&m.control[..])),
        "shared" => Ok(Cow::Borrowed(&m.shared[..])),
        "sprite_writers" => {
            let writer_pcs = m.installed_sprite_writers();
            if writer_pcs.is_empty() {
                return Err("sprite_writers is off: init with sprite_writers:true".to_owned());
            }
            let mut out = Vec::with_capacity(region.size);
            for &pc in writer_pcs {
                out.extend_from_slice(&pc.to_be_bytes());
            }
            Ok(Cow::Owned(out))
        }
        _ => unreachable!(),
    }
}

fn num_or<T: TryFrom<u64>>(p: &Args<'_>, key: &str, fallback: T) -> Result<T, String> {
    Ok(p.num::<T>(key)?.unwrap_or(fallback))
}

fn require_num<T: TryFrom<u64>>(p: &Args<'_>, key: &str) -> Result<T, String> {
    p.num::<T>(key)?.ok_or_else(|| format!("missing '{key}'"))
}

fn access_size(p: &Args<'_>) -> Result<u32, String> {
    if let Some(value) = p.value("size")
        && let Some(text) = value.as_str()
    {
        match text {
            "b" | "byte" => return Ok(1),
            "w" | "word" => return Ok(2),
            "l" | "long" => return Ok(4),
            _ => {}
        }
    }
    let size = p.num::<u8>("size")?.unwrap_or(1);
    if size != 1 && size != 2 && size != 4 {
        return Err("size must be 1, 2 or 4 (or b, w, l)".to_owned());
    }
    Ok(u32::from(size))
}

fn check_bus_span(addr: u32, length: u64) -> Result<(), String> {
    if u64::from(addr) + length > 0x1_0000_0000 {
        return Err(format!(
            "0x{addr:x}+0x{length:x} runs past the 32-bit address space"
        ));
    }
    Ok(())
}

pub(super) fn hex_encode(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(char::from(DIGITS[usize::from(b >> 4)]));
        out.push(char::from(DIGITS[usize::from(b & 0x0f)]));
    }
    out
}

pub(super) fn hex_decode(input: &str) -> Result<Vec<u8>, String> {
    let mut clean = Vec::with_capacity(input.len());
    for b in input.bytes() {
        if !matches!(b, b' ' | b'\n' | b'\t' | b'\r' | b'_') {
            clean.push(b);
        }
    }
    if clean.len() >= 2 && clean[0] == b'0' && matches!(clean[1], b'x' | b'X') {
        clean.drain(..2);
    }
    if clean.len() % 2 != 0 {
        return Err("hex string has an odd number of digits".to_owned());
    }
    let nibble = |c: u8| -> Option<u8> {
        match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            b'A'..=b'F' => Some(c - b'A' + 10),
            _ => None,
        }
    };
    let mut out = Vec::with_capacity(clean.len() / 2);
    for pair in clean.as_chunks::<2>().0 {
        let hi = nibble(pair[0]).ok_or_else(|| "invalid hex digit".to_owned())?;
        let lo = nibble(pair[1]).ok_or_else(|| "invalid hex digit".to_owned())?;
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

pub(super) fn read(m: &mut Machine, p: &Args<'_>) -> Result<Value, String> {
    let region_form = p.has("region");
    if region_form && p.has("addr") {
        return Err("read: 'region' and 'addr' are mutually exclusive".to_owned());
    }
    if !region_form && !p.has("addr") {
        return Err("read needs 'addr' (scalar or byte run) or 'region'".to_owned());
    }
    if region_form {
        p.forbid(&["size"], "read with 'region'")?;
        let region = region_named(p.require_str("region")?)?;
        let offset = u64::from(num_or::<u32>(p, "offset", 0)?);
        let default_length = region.size as u64 - offset.min(region.size as u64);
        let length = match p.num::<u32>("length")? {
            Some(length) => u64::from(length),
            None => default_length,
        };
        if offset > region.size as u64 || length > region.size as u64 - offset {
            return Err(format!(
                "range 0x{offset:x}+0x{length:x} is outside {} (0x{:x} bytes)",
                region.name, region.size
            ));
        }
        let bytes = region_bytes(m, region)?;
        let start = offset as usize;
        let end = start + length as usize;
        return Ok(json!({
            "region": region.name,
            "offset": offset,
            "length": length,
            "hex": hex_encode(&bytes[start..end]),
        }));
    }
    p.forbid(&["offset"], "read with 'addr'")?;
    p.exclusive(&["length", "size"], "read")?;
    let addr = require_num::<u32>(p, "addr")?;
    if p.has("length") {
        let length = require_num::<u32>(p, "length")?;
        if length as usize > RAM_SIZE {
            return Err(format!("length is too large (maximum {RAM_SIZE})"));
        }
        check_bus_span(addr, u64::from(length))?;
        let mut bytes = Vec::with_capacity(length as usize);
        for i in 0..length {
            bytes.push(m.read8(addr.wrapping_add(i)));
        }
        return Ok(json!({
            "addr": addr,
            "length": length,
            "hex": hex_encode(&bytes),
        }));
    }
    let size = access_size(p)?;
    check_bus_span(addr, u64::from(size))?;
    let value = match size {
        1 => u32::from(m.read8(addr)),
        2 => u32::from(m.read16(addr)),
        _ => m.read32(addr),
    };
    Ok(json!({
        "addr": addr,
        "size": size,
        "value": value,
    }))
}

pub(super) fn write(m: &mut Machine, p: &Args<'_>) -> Result<Value, String> {
    let region_form = p.has("region");
    if region_form && p.has("addr") {
        return Err("write: 'region' and 'addr' are mutually exclusive".to_owned());
    }
    if !region_form && !p.has("addr") {
        return Err("write needs 'addr' (scalar or hex bytes) or 'region' + 'hex'".to_owned());
    }
    if region_form {
        p.forbid(&["size", "value"], "write with 'region'")?;
        let region = region_named(p.require_str("region")?)?;
        if region.bus_base == 0 {
            return Err(format!("{} is read only", region.name));
        }
        let offset = u64::from(num_or::<u32>(p, "offset", 0)?);
        let bytes = hex_decode(p.require_str("hex")?)?;
        if offset > region.size as u64 || bytes.len() as u64 > region.size as u64 - offset {
            return Err(format!("range is outside {}", region.name));
        }
        for (i, &byte) in bytes.iter().enumerate() {
            m.write8(region.bus_base + (offset as u32 + i as u32), byte);
        }
        return Ok(json!({
            "region": region.name,
            "offset": offset,
            "length": bytes.len(),
        }));
    }
    p.forbid(&["offset"], "write with 'addr'")?;
    p.exclusive(&["hex", "value"], "write")?;
    let addr = require_num::<u32>(p, "addr")?;
    if p.has("hex") {
        p.forbid(&["size"], "write with 'hex'")?;
        let bytes = hex_decode(p.require_str("hex")?)?;
        check_bus_span(addr, bytes.len() as u64)?;
        for (i, &byte) in bytes.iter().enumerate() {
            m.write8(addr.wrapping_add(i as u32), byte);
        }
        return Ok(json!({
            "addr": addr,
            "length": bytes.len(),
        }));
    }
    if !p.has("value") {
        return Err("write needs 'value' (scalar) or 'hex' (bytes)".to_owned());
    }
    let size = access_size(p)?;
    let max = if size == 4 {
        0xffff_ffffu64
    } else {
        (1u64 << (8 * size)) - 1
    };
    let value = require_num::<u64>(p, "value")?;
    if value > max {
        return Err(format!(
            "'value' 0x{value:x} does not fit in {size} byte(s)"
        ));
    }
    check_bus_span(addr, u64::from(size))?;
    match size {
        1 => m.write8(addr, value as u8),
        2 => m.write16(addr, value as u16),
        _ => m.write32(addr, value as u32),
    }
    Ok(json!({
        "addr": addr,
        "size": size,
        "value": value,
    }))
}
