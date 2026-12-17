use std::io::{Read, Write};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use f3rt_machine::Machine;
use f3rt_machine::crc32::crc32;

/// `magic[0,8) ROM CRCs[8,36) state size[36,40) state CRC[40,44) scale[44,48) border[48,52)`.
pub const HEADER_SIZE: usize = 52;
const MAGIC: [u8; 8] = *b"F3SLOT04";

fn put(header: &mut [u8; HEADER_SIZE], offset: usize, value: u32) {
    for index in 0..4 {
        header[offset + index] = (value >> (24 - index * 8)) as u8;
    }
}

fn get(header: &[u8], offset: usize) -> u32 {
    let mut value = 0;
    for index in 0..4 {
        value = (value << 8) | u32::from(header[offset + index]);
    }
    value
}

fn header(machine: &Machine, scale: u32, border: u32) -> Result<[u8; HEADER_SIZE], String> {
    let mut header = [0u8; HEADER_SIZE];
    header[..MAGIC.len()].copy_from_slice(&MAGIC);
    for (index, crc) in machine.rom_region_crcs().iter().enumerate() {
        put(&mut header, 8 + index * 4, *crc);
    }
    if machine.state_size() > u32::MAX as usize {
        return Err("Save state exceeds file format limit".to_owned());
    }
    put(&mut header, 36, machine.state_size() as u32);
    put(&mut header, 44, scale);
    put(&mut header, 48, border);
    Ok(header)
}

fn temporary_path(path: &Path) -> std::path::PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    let mut temporary = path.as_os_str().to_owned();
    temporary.push(format!(".tmp.{nanos}"));
    std::path::PathBuf::from(temporary)
}

/// Saves a slot: 52-byte header plus the machine state, replaced atomically.
pub fn save_slot(
    machine: &mut Machine,
    path: &Path,
    scale: u32,
    border: u32,
) -> Result<(), String> {
    let mut bytes = vec![0u8; machine.state_size()];
    machine.save_state(&mut bytes)?;
    write_slot(machine, path, scale, border, &bytes).map(|_| ())
}

pub fn write_slot(
    machine: &Machine,
    path: &Path,
    scale: u32,
    border: u32,
    bytes: &[u8],
) -> Result<u32, String> {
    if bytes.len() != machine.state_size() {
        return Err("Save-state size does not match this session".to_owned());
    }
    let mut header = header(machine, scale, border)?;
    let checksum = crc32(bytes);
    put(&mut header, 40, checksum);
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        let _ = std::fs::create_dir_all(parent);
    }
    let temporary = temporary_path(path);
    let write = (|| -> std::io::Result<()> {
        let mut out = std::fs::File::create(&temporary)?;
        out.write_all(&header)?;
        out.write_all(bytes)?;
        out.sync_all()
    })();
    if write.is_err() {
        let _ = std::fs::remove_file(&temporary);
        return Err(format!("Cannot write save-state slot: {}", path.display()));
    }
    if let Err(error) = std::fs::rename(&temporary, path) {
        let _ = std::fs::remove_file(&temporary);
        return Err(error.to_string());
    }
    Ok(checksum)
}

/// Loads a slot with the same ROM set, scale and border, leaving the machine untouched on error.
pub fn load_slot(
    machine: &mut Machine,
    path: &Path,
    scale: u32,
    border: u32,
) -> Result<(), String> {
    load_slot_into(machine, path, scale, border, None)
}

pub(crate) fn load_slot_into(
    machine: &mut Machine,
    path: &Path,
    scale: u32,
    border: u32,
    target: Option<&mut f3rt_video::game::SceneSnapshot>,
) -> Result<(), String> {
    let incompatible = || {
        format!(
            "Save-state slot is missing or has an incompatible size: {}",
            path.display()
        )
    };
    let mut file = std::fs::File::open(path).map_err(|_| incompatible())?;
    let size = file.metadata().map_err(|_| incompatible())?.len();
    if size != (HEADER_SIZE + machine.state_size()) as u64 {
        return Err(incompatible());
    }
    let expected = header(machine, scale, border)?;
    let mut received = [0u8; HEADER_SIZE];
    file.read_exact(&mut received).map_err(|_| incompatible())?;
    if expected[..40] != received[..40] || expected[44..] != received[44..] {
        return Err("Save-state ROM/scale/border does not match this session".to_owned());
    }
    let mut bytes = vec![0u8; machine.state_size()];
    let checksum = get(&received, 40);
    if file.read_exact(&mut bytes).is_err() || crc32(&bytes) != checksum {
        return Err("Save-state checksum mismatch".to_owned());
    }
    machine.load_state_into(&bytes, target)
}

pub fn state_slot(
    machine: &mut Machine,
    path: &Path,
    scale: u32,
    border: u32,
    save: bool,
) -> Result<(), String> {
    if save {
        save_slot(machine, path, scale, border)
    } else {
        load_slot(machine, path, scale, border)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use f3rt_input::fixture;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempFile(PathBuf);

    impl TempFile {
        fn new() -> TempFile {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_nanos());
            TempFile(std::env::temp_dir().join(format!(
                "f3rt-slot-{nanos}-{}.state",
                COUNTER.fetch_add(1, Ordering::Relaxed)
            )))
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempFile {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    #[test]
    fn round_trip_restores_identity_and_state() {
        let file = TempFile::new();
        let mut machine = fixture::machine();
        machine.ram[0x100] = 0x5a;
        let crc = machine.state_crc();
        save_slot(&mut machine, file.path(), 2, 40).expect("save slot");

        let bytes = std::fs::read(file.path()).expect("read slot");
        assert_eq!(&bytes[..8], b"F3SLOT04");
        assert_eq!(bytes.len(), HEADER_SIZE + machine.state_size());
        for (index, crc_region) in machine.rom_region_crcs().iter().enumerate() {
            assert_eq!(
                get(&bytes, 8 + index * 4),
                *crc_region,
                "region {index} CRC is stored big-endian"
            );
        }
        assert_eq!(get(&bytes, 36), machine.state_size() as u32);
        assert_eq!(get(&bytes, 40), crc32(&bytes[HEADER_SIZE..]));
        assert_eq!(get(&bytes, 44), 2);
        assert_eq!(get(&bytes, 48), 40);

        machine.ram[0x100] = 0;
        load_slot(&mut machine, file.path(), 2, 40).expect("load slot");
        assert_eq!(machine.ram[0x100], 0x5a);
        assert_eq!(machine.state_crc(), crc);
    }

    #[test]
    fn scale_and_border_must_match() {
        let file = TempFile::new();
        let mut machine = fixture::machine();
        save_slot(&mut machine, file.path(), 2, 40).expect("save slot");
        let error = load_slot(&mut machine, file.path(), 2, 0).unwrap_err();
        assert_eq!(
            error,
            "Save-state ROM/scale/border does not match this session"
        );
        let error = load_slot(&mut machine, file.path(), 4, 40).unwrap_err();
        assert_eq!(
            error,
            "Save-state ROM/scale/border does not match this session"
        );
    }

    #[test]
    fn wrong_rom_set_is_rejected() {
        let file = TempFile::new();
        let mut machine = fixture::machine();
        save_slot(&mut machine, file.path(), 1, 0).expect("save slot");
        // A different ROM set has a different region CRC in the same header layout.
        let mut bytes = std::fs::read(file.path()).expect("read slot");
        bytes[8] ^= 0xff;
        std::fs::write(file.path(), &bytes).expect("rewrite slot");
        let error = load_slot(&mut machine, file.path(), 1, 0).unwrap_err();
        assert_eq!(
            error,
            "Save-state ROM/scale/border does not match this session"
        );
    }

    #[test]
    fn corrupt_payload_is_rejected_without_touching_the_machine() {
        let file = TempFile::new();
        let mut machine = fixture::machine();
        machine.ram[0x42] = 0x11;
        let crc = machine.state_crc();
        save_slot(&mut machine, file.path(), 1, 0).expect("save slot");
        let mut bytes = std::fs::read(file.path()).expect("read slot");
        let last = bytes.len() - 1;
        bytes[last] ^= 0xff;
        std::fs::write(file.path(), &bytes).expect("rewrite slot");
        let error = load_slot(&mut machine, file.path(), 1, 0).unwrap_err();
        assert_eq!(error, "Save-state checksum mismatch");
        assert_eq!(machine.ram[0x42], 0x11);
        assert_eq!(machine.state_crc(), crc);
    }

    #[test]
    fn invalid_snapshot_with_valid_checksum_preserves_queued_audio() {
        let file = TempFile::new();
        let mut machine = fixture::machine();
        save_slot(&mut machine, file.path(), 1, 0).unwrap();
        let mut bytes = std::fs::read(file.path()).unwrap();
        bytes[HEADER_SIZE + f3rt_machine::state_io::CANONICAL_F3CPU_CC_OP] = u8::MAX;
        let checksum = crc32(&bytes[HEADER_SIZE..]);
        bytes[40..44].copy_from_slice(&checksum.to_be_bytes());
        std::fs::write(file.path(), bytes).unwrap();

        machine.next_event();
        let queued = machine.audio.available_frames();
        assert!(queued > 0);
        assert!(load_slot(&mut machine, file.path(), 1, 0).is_err());
        assert_eq!(machine.audio.available_frames(), queued);
    }

    #[test]
    fn truncated_or_missing_slot_is_rejected() {
        let file = TempFile::new();
        let mut machine = fixture::machine();
        let error = load_slot(&mut machine, file.path(), 1, 0).unwrap_err();
        assert!(error.starts_with("Save-state slot is missing or has an incompatible size"));
        std::fs::write(file.path(), [0u8; HEADER_SIZE]).expect("write short slot");
        let error = load_slot(&mut machine, file.path(), 1, 0).unwrap_err();
        assert!(error.starts_with("Save-state slot is missing or has an incompatible size"));
    }

    #[test]
    fn state_slot_save_flag_selects_direction() {
        let file = TempFile::new();
        let mut machine = fixture::machine();
        machine.ram[0x200] = 0x77;
        state_slot(&mut machine, file.path(), 1, 0, true).expect("save via state_slot");
        machine.ram[0x200] = 0;
        state_slot(&mut machine, file.path(), 1, 0, false).expect("load via state_slot");
        assert_eq!(machine.ram[0x200], 0x77);
    }

    #[test]
    fn header_size_matches_the_cpp_layout() {
        assert_eq!(HEADER_SIZE, 52);
        let mut header = [0u8; HEADER_SIZE];
        put(&mut header, 8, 0xdead_beef);
        assert_eq!(get(&header, 8), 0xdead_beef);
    }
}
