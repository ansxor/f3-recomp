//! `runtime/capture_io.hpp`: capture read/write helpers, WAV audio, ARGB/BMP/PPM/PNG frames and
//! machine dumps.

use std::io::{Seek, SeekFrom, Write};
use std::path::Path;

use f3rt_machine::Machine;
use f3rt_machine::cpu_abi::f3_cc_flush;
use f3rt_machine::crc32::crc32;

const NATIVE_WIDTH: u32 = 320;

pub fn read_exact(path: &Path, out: &mut [u8]) -> Result<(), String> {
    let wrong_size = || format!("Wrong capture size: {}", path.display());
    let mut file = std::fs::File::open(path).map_err(|_| wrong_size())?;
    let size = file.metadata().map(|metadata| metadata.len()).unwrap_or(0);
    if size != out.len() as u64 {
        return Err(wrong_size());
    }
    std::io::Read::read_exact(&mut file, out)
        .map_err(|_| format!("Capture read failed: {}", path.display()))
}

pub fn write_bytes(path: &Path, data: &[u8]) -> Result<(), String> {
    std::fs::write(path, data).map_err(|_| format!("Capture write failed: {}", path.display()))
}

fn le16(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn le32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

/// `write_argb`: raw little-endian 32-bit pixels.
pub fn write_argb(path: &Path, pixels: &[u32]) -> Result<(), String> {
    let mut out = Vec::with_capacity(pixels.len() * 4);
    for pixel in pixels {
        le32(&mut out, *pixel);
    }
    std::fs::write(path, out).map_err(|_| format!("Frame write failed: {}", path.display()))
}

/// `write_bmp`: one 320-wide 32-bit BITMAPINFOHEADER image.
pub fn write_bmp(path: &Path, pixels: &[u32]) -> Result<(), String> {
    let height = (pixels.len() / NATIVE_WIDTH as usize) as u32;
    let bytes = (pixels.len() * 4) as u32;
    let mut out = Vec::with_capacity(54 + pixels.len() * 4);
    out.extend_from_slice(b"BM");
    le32(&mut out, 54 + bytes);
    le32(&mut out, 0);
    le32(&mut out, 54);
    le32(&mut out, 40);
    le32(&mut out, NATIVE_WIDTH);
    le32(&mut out, 0u32.wrapping_sub(height));
    le16(&mut out, 1);
    le16(&mut out, 32);
    le32(&mut out, 0);
    le32(&mut out, bytes);
    le32(&mut out, 2835);
    le32(&mut out, 2835);
    le32(&mut out, 0);
    le32(&mut out, 0);
    for pixel in pixels {
        le32(&mut out, *pixel);
    }
    std::fs::write(path, out).map_err(|_| format!("BMP write failed: {}", path.display()))
}

/// `write_ppm`: binary P6 RGB, 320 pixels wide.
pub fn write_ppm(path: &Path, pixels: &[u32]) -> Result<(), String> {
    let height = (pixels.len() / NATIVE_WIDTH as usize) as u32;
    let mut out = Vec::with_capacity(32 + pixels.len() * 3);
    out.extend_from_slice(format!("P6\n{NATIVE_WIDTH} {height}\n255\n").as_bytes());
    for pixel in pixels {
        out.extend_from_slice(&[
            ((pixel >> 16) & 0xff) as u8,
            ((pixel >> 8) & 0xff) as u8,
            (pixel & 0xff) as u8,
        ]);
    }
    std::fs::write(path, out).map_err(|_| format!("PPM write failed: {}", path.display()))
}

fn adler32(bytes: &[u8]) -> u32 {
    const MODULUS: u32 = 65521;
    let mut a = 1u32;
    let mut b = 0u32;
    for byte in bytes {
        a = (a + u32::from(*byte)) % MODULUS;
        b = (b + a) % MODULUS;
    }
    (b << 16) | a
}

fn be32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_be_bytes());
}

fn png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    be32(out, data.len() as u32);
    let start = out.len();
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let checksum = crc32(&out[start..]);
    be32(out, checksum);
}

/// 8-bit RGBA PNG with stored (uncompressed) deflate blocks.
pub fn encode_png_argb(pixels: &[u32], width: u32, height: u32) -> Vec<u8> {
    let mut raw = Vec::with_capacity((width as usize * 4 + 1) * height as usize);
    for row in pixels
        .chunks_exact(width.max(1) as usize)
        .take(height as usize)
    {
        raw.push(0); // filter: none
        for pixel in row {
            raw.extend_from_slice(&[
                ((pixel >> 16) & 0xff) as u8,
                ((pixel >> 8) & 0xff) as u8,
                (pixel & 0xff) as u8,
                ((pixel >> 24) & 0xff) as u8,
            ]);
        }
    }
    let mut zlib = Vec::with_capacity(raw.len() + raw.len() / 65535 * 5 + 16);
    zlib.extend_from_slice(&[0x78, 0x01]);
    let mut remaining = raw.as_slice();
    loop {
        let length = remaining.len().min(65535);
        let last = length == remaining.len();
        zlib.push(u8::from(last));
        let length = length as u16;
        zlib.extend_from_slice(&length.to_le_bytes());
        zlib.extend_from_slice(&(!length).to_le_bytes());
        zlib.extend_from_slice(&remaining[..usize::from(length)]);
        remaining = &remaining[usize::from(length)..];
        if last {
            break;
        }
    }
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());

    let mut png = Vec::with_capacity(zlib.len() + 128);
    png.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]);
    let mut ihdr = Vec::with_capacity(13);
    be32(&mut ihdr, width);
    be32(&mut ihdr, height);
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    png_chunk(&mut png, b"IHDR", &ihdr);
    png_chunk(&mut png, b"IDAT", &zlib);
    png_chunk(&mut png, b"IEND", &[]);
    png
}

/// `write_png_argb`: 8-bit RGBA PNG framed with stored (uncompressed) deflate blocks.
pub fn write_png_argb(path: &Path, pixels: &[u32]) -> Result<(), String> {
    let height = (pixels.len() / NATIVE_WIDTH as usize) as u32;
    write_png_argb_sized(path, pixels, NATIVE_WIDTH, height)
}

/// [`write_png_argb`] for any frame geometry (scaled/bordered captures and tools).
pub fn write_png_argb_sized(
    path: &Path,
    pixels: &[u32],
    width: u32,
    height: u32,
) -> Result<(), String> {
    std::fs::write(path, encode_png_argb(pixels, width, height))
        .map_err(|_| format!("PNG write failed: {}", path.display()))
}

pub fn frame_name(frame: u64) -> String {
    format!("frame_{frame:04}")
}

/// `dump_machine`: the full per-frame capture directory a regression run compares.
pub fn dump_machine(machine: &mut Machine, root: &Path) -> Result<(), String> {
    let directory = root.join(frame_name(machine.frame));
    std::fs::create_dir_all(&directory).map_err(|error| error.to_string())?;
    write_bytes(&directory.join("palette.bin"), &machine.palette[..])?;
    write_bytes(&directory.join("graphics.bin"), &machine.graphics[..])?;
    write_bytes(&directory.join("control.bin"), &machine.control)?;
    write_bytes(&directory.join("mainram.bin"), &machine.ram[..])?;
    write_bytes(&directory.join("shared.bin"), &machine.shared)?;
    let pixels = machine.native_pixels().to_vec();
    write_argb(&directory.join("rendered.argb"), &pixels)?;
    write_bmp(&directory.join("rendered.bmp"), &pixels)?;
    let writers = machine.installed_sprite_writers();
    if !writers.is_empty() {
        let mut out = Vec::with_capacity(writers.len() * 4);
        for pc in writers {
            le32(&mut out, *pc);
        }
        std::fs::write(directory.join("sprite_writers.bin"), out)
            .map_err(|_| "Sprite writers write failed".to_owned())?;
    }
    #[cfg(feature = "trace_stacked_sr")]
    {
        use std::fmt::Write as _;
        let mut stacked = String::new();
        for offset in 0..=f3rt_machine::memory_map::RAM_MIRROR_MASK as usize {
            if machine.stacked_sr_low_bytes.contains(offset) {
                let _ = writeln!(stacked, "{offset}");
            }
        }
        std::fs::write(directory.join("stacked_sr_low_bytes.txt"), stacked)
            .map_err(|_| "Stacked SR offsets write failed".to_owned())?;
    }
    f3_cc_flush(&mut machine.cpu);
    let cpu = &machine.cpu;
    let mut state = format!(
        "{{\"frame\":{},\"steps\":{},\"pc\":{},\"sr\":{},\"d\":[",
        machine.frame, cpu.steps, cpu.pc, cpu.sr
    );
    for (index, value) in cpu.d.iter().enumerate() {
        if index > 0 {
            state.push(',');
        }
        state.push_str(&value.to_string());
    }
    state.push_str("],\"a\":[");
    for (index, value) in cpu.a.iter().enumerate() {
        if index > 0 {
            state.push(',');
        }
        state.push_str(&value.to_string());
    }
    state.push_str("]}\n");
    std::fs::write(directory.join("cpu.json"), state)
        .map_err(|_| "CPU state write failed".to_owned())
}

/// `WavWriter`: 16-bit stereo PCM with a header rewritten on finish.
pub struct WavWriter {
    out: std::fs::File,
    rate: u32,
    bytes: u32,
}

impl WavWriter {
    pub fn new(path: &Path, sample_rate: u32) -> Result<WavWriter, String> {
        let out = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(path)
            .map_err(|_| "WAV open failed".to_owned())?;
        let mut writer = WavWriter {
            out,
            rate: sample_rate,
            bytes: 0,
        };
        writer.header().map_err(|_| "WAV write failed".to_owned())?;
        Ok(writer)
    }

    fn header(&mut self) -> std::io::Result<()> {
        let mut bytes = Vec::with_capacity(44);
        bytes.extend_from_slice(b"RIFF");
        le32(&mut bytes, 36 + self.bytes);
        bytes.extend_from_slice(b"WAVEfmt ");
        le32(&mut bytes, 16);
        le16(&mut bytes, 1);
        le16(&mut bytes, 2);
        le32(&mut bytes, self.rate);
        le32(&mut bytes, self.rate * 4);
        le16(&mut bytes, 4);
        le16(&mut bytes, 16);
        bytes.extend_from_slice(b"data");
        le32(&mut bytes, self.bytes);
        self.out.seek(SeekFrom::Start(0))?;
        self.out.write_all(&bytes)
    }

    pub fn append(&mut self, samples: &[i16]) -> Result<(), String> {
        self.out
            .seek(SeekFrom::End(0))
            .map_err(|_| "WAV write failed".to_owned())?;
        let mut bytes = Vec::with_capacity(samples.len() * 2);
        for sample in samples {
            le16(&mut bytes, *sample as u16);
        }
        self.out
            .write_all(&bytes)
            .map_err(|_| "WAV write failed".to_owned())?;
        self.bytes += (samples.len() * 2) as u32;
        Ok(())
    }

    /// Rewrites the header with the final sizes; also runs on drop.
    pub fn finish(&mut self) -> Result<(), String> {
        self.header()
            .and_then(|()| self.out.flush())
            .map_err(|_| "WAV write failed".to_owned())
    }
}

impl Drop for WavWriter {
    fn drop(&mut self) {
        let _ = self.header();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use f3rt_input::fixture;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> TempDir {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_nanos());
            let path = std::env::temp_dir().join(format!(
                "f3rt-capture-{nanos}-{}",
                COUNTER.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&path).expect("temp dir");
            TempDir(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn frame_name_is_zero_padded_to_four_digits() {
        assert_eq!(frame_name(0), "frame_0000");
        assert_eq!(frame_name(42), "frame_0042");
        assert_eq!(frame_name(12_345), "frame_12345");
    }

    #[test]
    fn byte_and_pixel_writes_are_little_endian() {
        let dir = TempDir::new();
        let path = dir.path().join("pixels.argb");
        write_argb(&path, &[0x1122_3344, 0xffff_ffff]).expect("write argb");
        assert_eq!(
            std::fs::read(&path).unwrap(),
            [0x44, 0x33, 0x22, 0x11, 0xff, 0xff, 0xff, 0xff]
        );

        let mut buffer = [0u8; 4];
        std::fs::write(dir.path().join("bytes.bin"), [1, 2, 3, 4]).unwrap();
        read_exact(&dir.path().join("bytes.bin"), &mut buffer).expect("read exact");
        assert_eq!(buffer, [1, 2, 3, 4]);
        assert!(
            read_exact(&path, &mut buffer).is_err(),
            "wrong capture size"
        );
    }

    #[test]
    fn bmp_header_matches_the_cpp_writer() {
        let dir = TempDir::new();
        let path = dir.path().join("frame.bmp");
        let pixels = vec![0xff00_ff00u32; 320 * 2];
        write_bmp(&path, &pixels).expect("write bmp");
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(&bytes[..2], b"BM");
        assert_eq!(
            u32::from_le_bytes(bytes[2..6].try_into().unwrap()),
            54 + 320 * 2 * 4
        );
        assert_eq!(u32::from_le_bytes(bytes[14..18].try_into().unwrap()), 40);
        assert_eq!(u32::from_le_bytes(bytes[18..22].try_into().unwrap()), 320);
        assert_eq!(
            u32::from_le_bytes(bytes[22..26].try_into().unwrap()),
            0u32.wrapping_sub(2)
        );
        assert_eq!(bytes.len(), 54 + 320 * 2 * 4);
    }

    #[test]
    fn ppm_is_binary_rgb() {
        let dir = TempDir::new();
        let path = dir.path().join("frame.ppm");
        write_ppm(&path, &[0xff11_2233u32; 320]).expect("write ppm");
        let bytes = std::fs::read(&path).unwrap();
        assert!(bytes.starts_with(b"P6\n320 1\n255\n"));
        assert_eq!(&bytes[13..16], &[0x11, 0x22, 0x33]);
        assert_eq!(bytes.len(), 13 + 320 * 3);
    }

    #[test]
    fn png_is_well_formed_with_stored_deflate() {
        let dir = TempDir::new();
        let path = dir.path().join("frame.png");
        write_png_argb(&path, &[0xaabb_ccddu32; 320 * 2]).expect("write png");
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(
            &bytes[..8],
            &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]
        );
        // IHDR: 320x2, 8-bit, truecolour+alpha, no interlace.
        assert_eq!(u32::from_be_bytes(bytes[16..20].try_into().unwrap()), 320);
        assert_eq!(u32::from_be_bytes(bytes[20..24].try_into().unwrap()), 2);
        assert_eq!(&bytes[24..29], &[8, 6, 0, 0, 0]);
        // Every chunk CRC validates.
        let mut offset = 8;
        let mut kinds = Vec::new();
        while offset + 12 <= bytes.len() {
            let length = u32::from_be_bytes(bytes[offset..offset + 4].try_into().unwrap()) as usize;
            let kind = &bytes[offset + 4..offset + 8];
            kinds.push(kind.to_vec());
            let crc = u32::from_be_bytes(
                bytes[offset + 8 + length..offset + 12 + length]
                    .try_into()
                    .unwrap(),
            );
            assert_eq!(crc, crc32(&bytes[offset + 4..offset + 8 + length]));
            offset += 12 + length;
        }
        assert_eq!(
            kinds,
            vec![b"IHDR".to_vec(), b"IDAT".to_vec(), b"IEND".to_vec()]
        );
        // The zlib stream stores the filtered rows verbatim.
        let idat_start = 8 + 12 + 13;
        // Exclude the IEND chunk and the IDAT chunk CRC.
        let idat = &bytes[idat_start + 8..bytes.len() - 12 - 4];
        assert_eq!(&idat[..2], &[0x78, 0x01]);
        assert_eq!(
            adler32(&{
                let mut raw = Vec::new();
                for _ in 0..2 {
                    raw.extend(std::iter::repeat_n(0u8, 1));
                    for _ in 0..320 {
                        raw.extend_from_slice(&[0xbb, 0xcc, 0xdd, 0xaa]);
                    }
                }
                raw
            }),
            u32::from_be_bytes(idat[idat.len() - 4..].try_into().unwrap())
        );
    }

    #[test]
    fn wav_header_tracks_appended_bytes() {
        let dir = TempDir::new();
        let path = dir.path().join("audio.wav");
        {
            let mut writer = WavWriter::new(&path, 44_100).expect("wav open");
            writer.append(&[1i16, -1, 300, -300]).expect("append");
            writer.finish().expect("finish");
        }
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(&bytes[..4], b"RIFF");
        assert_eq!(u32::from_le_bytes(bytes[4..8].try_into().unwrap()), 36 + 8);
        assert_eq!(&bytes[8..16], b"WAVEfmt ");
        assert_eq!(
            u32::from_le_bytes(bytes[24..28].try_into().unwrap()),
            44_100
        );
        assert_eq!(&bytes[36..40], b"data");
        assert_eq!(u32::from_le_bytes(bytes[40..44].try_into().unwrap()), 8);
        assert_eq!(bytes.len(), 52);
        assert_eq!(&bytes[44..48], &[1, 0, 0xff, 0xff]);
    }

    #[test]
    fn dump_machine_writes_every_capture_artifact() {
        let dir = TempDir::new();
        let mut machine = fixture::machine();
        machine.ram[0x123] = 0x9a;
        dump_machine(&mut machine, dir.path()).expect("dump machine");
        let frame = dir.path().join("frame_0000");
        for name in [
            "palette.bin",
            "graphics.bin",
            "control.bin",
            "mainram.bin",
            "shared.bin",
            "rendered.argb",
            "rendered.bmp",
            "cpu.json",
        ] {
            assert!(frame.join(name).is_file(), "missing capture {name}");
        }
        assert_eq!(
            std::fs::read(frame.join("mainram.bin")).unwrap()[0x123],
            0x9a
        );
        let cpu = std::fs::read_to_string(frame.join("cpu.json")).unwrap();
        assert!(cpu.starts_with(r#"{"frame":0,"steps":"#));
        assert!(cpu.contains(r#""pc":"#) && cpu.ends_with("]}\n"));
    }
}
