//! The zlib/IEEE CRC-32 (`crc32(0, data, len)`) the runtime uses for ROM and snapshot identity.

/// Standard reflected polynomial `0xedb88320`, init/final `0xffffffff`.
const POLYNOMIAL: u32 = 0xedb8_8320;

const fn make_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut index = 0;
    while index < 256 {
        let mut crc = index as u32;
        let mut bit = 0;
        while bit < 8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ POLYNOMIAL
            } else {
                crc >> 1
            };
            bit += 1;
        }
        table[index] = crc;
        index += 1;
    }
    table
}

static TABLE: [u32; 256] = make_table();

/// `crc32(0L, data, len)` continued over `bytes`; `crc` is the previous zlib value.
pub fn crc32_update(mut crc: u32, bytes: &[u8]) -> u32 {
    crc = !crc;
    for &byte in bytes {
        crc = TABLE[((crc ^ u32::from(byte)) & 0xff) as usize] ^ (crc >> 8);
    }
    !crc
}

/// CRC of the ARGB scanout in the same byte order as frame dumps.
pub fn crc32_pixels(pixels: &[u32]) -> u32 {
    pixels
        .iter()
        .fold(0, |crc, pixel| crc32_update(crc, &pixel.to_le_bytes()))
}

/// `crc32(0, data, len)`.
pub fn crc32(bytes: &[u8]) -> u32 {
    crc32_update(0, bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_vectors() {
        assert_eq!(crc32(b""), 0x0000_0000);
        assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
        assert_eq!(crc32(b"a"), 0xe8b7_be43);
        assert_eq!(
            crc32(b"The quick brown fox jumps over the lazy dog"),
            0x414f_a339
        );
    }

    #[test]
    fn update_continues_across_chunks() {
        let whole = crc32(b"123456789");
        let first = crc32_update(0, b"1234");
        assert_eq!(crc32_update(first, b"56789"), whole);
        assert_eq!(crc32_update(0, b""), 0);
    }
}
