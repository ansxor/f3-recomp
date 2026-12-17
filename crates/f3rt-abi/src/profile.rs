//! Host-only block profiling, entry watching, indirect-target logging, and the slim cold-hit
//! collector. Observation state stays outside machine snapshots.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

use f3rt_machine::crc32::crc32;

mod ffi;

const BASES: [u32; 2] = [0, 0xc00000];
const NAMES: [&str; 2] = ["main", "sound"];
const PROFILE_HEADER: &[u8] = b"F3-BLOCK-PROFILE 1";
const FLUSH_INTERVAL: Duration = Duration::from_secs(30);
const INSTRUMENT: bool = cfg!(feature = "profile_instrument");
const SUPPORTED: bool = cfg!(any(
    feature = "profile_instrument",
    feature = "profile_slim"
));

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn path_text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

fn absolute(path: &Path) -> Result<PathBuf, String> {
    if path.is_absolute() {
        Ok(path.to_path_buf())
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .map_err(|error| error.to_string())
    }
}

fn open_lock_file(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

fn parse_number(text: &str, radix: u32) -> Result<u64, String> {
    let invalid = || format!("Invalid block profile number: {text}");
    if text.is_empty() {
        return Err(invalid());
    }
    match radix {
        16 => {
            if text.len() != 8 || !text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                return Err(invalid());
            }
            u64::from_str_radix(text, 16).map_err(|_| invalid())
        }
        10 => {
            if !text.bytes().all(|byte| byte.is_ascii_digit()) {
                return Err(invalid());
            }
            text.parse::<u64>().map_err(|_| invalid())
        }
        _ => Err(invalid()),
    }
}

fn read_line<R: BufRead>(reader: &mut R, line: &mut Vec<u8>) -> io::Result<bool> {
    line.clear();
    if reader.read_until(b'\n', line)? == 0 {
        return Ok(false);
    }
    if line.last() == Some(&b'\n') {
        line.pop();
    }
    Ok(true)
}

fn sync_file(path: &Path) -> Result<(), String> {
    let file = File::open(path)
        .map_err(|_| format!("Cannot open profile for sync: {}", path_text(path)))?;
    file.sync_all()
        .map_err(|_| format!("Cannot sync profile: {}", path_text(path)))
}

struct SessionData {
    _lock: Option<File>,
    crcs: [u32; 2],
    counts: [Vec<u64>; 2],
    identities: BTreeMap<(u32, u32), (u32, u32)>,
    hits: BTreeMap<(u32, u32, u32), u64>,
    misses: BTreeMap<(u32, u32, u32), u64>,
    next_flush: Instant,
    indirect: Option<Weak<IndirectInner>>,
}

impl SessionData {
    fn inactive() -> Self {
        Self {
            _lock: None,
            crcs: [0; 2],
            counts: [Vec::new(), Vec::new()],
            identities: BTreeMap::new(),
            hits: BTreeMap::new(),
            misses: BTreeMap::new(),
            next_flush: Instant::now(),
            indirect: None,
        }
    }

    fn load(&mut self, output: &Path) -> Result<(), String> {
        let file = File::open(output)
            .map_err(|_| format!("Unsupported block profile version: {}", path_text(output)))?;
        let mut reader = BufReader::new(file);
        let mut line = Vec::new();
        let headed = read_line(&mut reader, &mut line).unwrap_or(false);
        if !headed || line.as_slice() != PROFILE_HEADER {
            return Err(format!(
                "Unsupported block profile version: {}",
                path_text(output)
            ));
        }
        loop {
            match read_line(&mut reader, &mut line) {
                Ok(false) => break,
                Ok(true) => {}
                Err(_) => return Err("Block profile read failed".to_owned()),
            }
            let text = String::from_utf8_lossy(&line);
            let tokens: Vec<&str> = text.split_ascii_whitespace().collect();
            if tokens.is_empty() {
                continue;
            }
            if tokens.len() != 5 {
                return Err("Malformed block profile record".to_owned());
            }
            let kind = tokens[0];
            let region = match tokens[1] {
                "main" => 0u32,
                "sound" => 1u32,
                _ => return Err("Unknown block profile CPU".to_owned()),
            };
            let crc = parse_number(tokens[2], 16)? as u32;
            let address = parse_number(tokens[3], 16)? as u32;
            if kind == "rom" {
                let size = parse_number(tokens[4], 16)? as u32;
                if size == 0
                    || ((address | size) & 1) != 0
                    || address as u64 + size as u64 > u32::MAX as u64 + 1
                    || self.identities.contains_key(&(region, crc))
                {
                    return Err("Invalid or duplicate block profile ROM".to_owned());
                }
                self.identities.insert((region, crc), (address, size));
            } else {
                if kind != "hit" && kind != "miss" {
                    return Err("Unknown block profile record".to_owned());
                }
                let count = parse_number(tokens[4], 10)?;
                if count == 0 {
                    return Err("Zero block profile count".to_owned());
                }
                let destination = if kind == "hit" {
                    &mut self.hits
                } else {
                    &mut self.misses
                };
                let value = destination.entry((region, crc, address)).or_insert(0);
                *value = value.saturating_add(count);
            }
        }
        for key in self.hits.keys().chain(self.misses.keys()) {
            let (region, crc, address) = *key;
            let Some(&(base, size)) = self.identities.get(&(region, crc)) else {
                return Err("Profile address has no ROM identity".to_owned());
            };
            if address & 1 != 0 || address < base || address as u64 >= base as u64 + size as u64 {
                return Err("Profile address outside aligned ROM".to_owned());
            }
        }
        Ok(())
    }

    fn write_profile(&self, output: &Path) -> Result<(), String> {
        let temporary = with_suffix(output, ".tmp");
        let file = File::create(&temporary).map_err(|error| {
            format!(
                "Block profile open failed: {}: {error}",
                path_text(&temporary)
            )
        })?;
        let mut writer = BufWriter::new(file);
        let written = (|| -> io::Result<()> {
            writer.write_all(b"F3-BLOCK-PROFILE 1\n")?;
            for (&(region, crc), &(base, size)) in &self.identities {
                writeln!(
                    writer,
                    "rom {} {crc:08x} {base:08x} {size:08x}",
                    NAMES[region as usize]
                )?;
            }
            for (&(region, crc, address), &count) in &self.hits {
                writeln!(
                    writer,
                    "hit {} {crc:08x} {address:08x} {count}",
                    NAMES[region as usize]
                )?;
            }
            for region in 0..2 {
                for (index, &count) in self.counts[region].iter().enumerate() {
                    if count == 0 {
                        continue;
                    }
                    let address = BASES[region].wrapping_add((index as u32).wrapping_mul(2));
                    writeln!(
                        writer,
                        "hit {} {:08x} {address:08x} {count}",
                        NAMES[region], self.crcs[region]
                    )?;
                }
            }
            for (&(region, crc, address), &count) in &self.misses {
                writeln!(
                    writer,
                    "miss {} {crc:08x} {address:08x} {count}",
                    NAMES[region as usize]
                )?;
            }
            writer.flush()
        })();
        if let Err(error) = written {
            return Err(format!(
                "Block profile write failed: {}: {error}",
                path_text(&temporary)
            ));
        }
        drop(writer);
        sync_file(&temporary)?;
        fs::rename(&temporary, output).map_err(|error| error.to_string())?;
        Ok(())
    }
}

struct SessionInner {
    output: PathBuf,
    data: Mutex<SessionData>,
}

impl SessionInner {
    fn flush(&self) -> Result<(), String> {
        if self.output.as_os_str().is_empty() {
            return Ok(());
        }
        let indirect = {
            let data = lock(&self.data);
            data.write_profile(&self.output)?;
            data.indirect.clone()
        };
        if let Some(watch) = indirect.and_then(|watch| watch.upgrade())
            && let Err(error) = watch.flush()
        {
            eprintln!("INDIRECT LOG FLUSH FAILED: {error}");
        }
        Ok(())
    }

    fn record_miss(&self, region: u32, crc: u32, address: u32) -> Result<(), String> {
        let accepted = {
            let mut data = lock(&self.data);
            let bounds = data.identities.get(&(region, crc)).copied();
            match bounds {
                Some((base, size))
                    if address & 1 == 0
                        && address >= base
                        && (address as u64) < base as u64 + size as u64 =>
                {
                    let count = data.misses.entry((region, crc, address)).or_insert(0);
                    *count = count.saturating_add(1);
                    true
                }
                _ => false,
            }
        };
        if accepted {
            self.flush()?;
        }
        Ok(())
    }

    fn main_count(&self, address: u32) -> u64 {
        let data = lock(&self.data);
        data.counts[0]
            .get((address >> 1) as usize)
            .copied()
            .unwrap_or(0)
    }

    fn tick(&self) -> Result<(), String> {
        if self.output.as_os_str().is_empty() {
            return Ok(());
        }
        let due = lock(&self.data).next_flush;
        if Instant::now() >= due {
            self.flush()?;
            lock(&self.data).next_flush = Instant::now() + FLUSH_INTERVAL;
        }
        Ok(())
    }

    fn clear_indirect(&self) {
        lock(&self.data).indirect = None;
    }
}

pub struct BlockProfileSession {
    inner: Arc<SessionInner>,
}

impl BlockProfileSession {
    pub fn new(main_rom: &[u8], sound_rom: &[u8], path: &Path) -> Result<Self, String> {
        let output = if path.as_os_str().is_empty() {
            path.to_path_buf()
        } else {
            absolute(path)?
        };
        if output.as_os_str().is_empty() {
            return Ok(Self {
                inner: Arc::new(SessionInner {
                    output,
                    data: Mutex::new(SessionData::inactive()),
                }),
            });
        }
        if !SUPPORTED {
            return Err(
                "--profile-out requires -DF3_PROFILE_INSTRUMENT=ON (or a slim build for cold-hit recording)"
                    .to_owned(),
            );
        }
        let reservation = ffi::reserve_session()
            .ok_or_else(|| "Only one block profile session may be active per process".to_owned())?;
        if let Some(parent) = output.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        let lock_path = with_suffix(&output, ".lock");
        let lock_file = open_lock_file(&lock_path)
            .map_err(|_| format!("Cannot lock profile: {}", path_text(&lock_path)))?;
        if lock_file.try_lock().is_err() {
            return Err(format!(
                "Profile is in use; choose a separate --profile-out and merge: {}",
                path_text(&output)
            ));
        }

        let programs: [&[u8]; 2] = [main_rom, sound_rom];
        let mut crcs = [0u32; 2];
        let mut sizes = [0u32; 2];
        let mut counts: [Vec<u64>; 2] = [Vec::new(), Vec::new()];
        for region in 0..2 {
            let bytes = programs[region];
            if bytes.is_empty() || bytes.len() > u32::MAX as usize || bytes.len() & 1 != 0 {
                return Err("Invalid profile ROM size".to_owned());
            }
            crcs[region] = crc32(bytes);
            sizes[region] = bytes.len() as u32;
            if INSTRUMENT {
                counts[region] = vec![0u64; bytes.len() / 2];
            }
        }

        let mut data = SessionData {
            _lock: Some(lock_file),
            crcs,
            counts,
            identities: BTreeMap::new(),
            hits: BTreeMap::new(),
            misses: BTreeMap::new(),
            next_flush: Instant::now(),
            indirect: None,
        };
        if output.exists() {
            data.load(&output)?;
        }
        for region in 0..2 {
            let identity = (region as u32, crcs[region]);
            let bounds = (BASES[region], sizes[region]);
            match data.identities.entry(identity) {
                std::collections::btree_map::Entry::Vacant(entry) => {
                    entry.insert(bounds);
                }
                std::collections::btree_map::Entry::Occupied(entry) => {
                    if *entry.get() != bounds {
                        return Err("Profile ROM bounds disagree with loaded ROM".to_owned());
                    }
                }
            }
        }
        if INSTRUMENT {
            let mut migrated = Vec::new();
            for (&(region, crc, address), &count) in &data.hits {
                if crc == crcs[region as usize] {
                    let index = ((address - BASES[region as usize]) / 2) as usize;
                    data.counts[region as usize][index] = count;
                    migrated.push((region, crc, address));
                }
            }
            for key in migrated {
                data.hits.remove(&key);
            }
        }

        let inner = Arc::new(SessionInner {
            output,
            data: Mutex::new(data),
        });
        inner.flush()?;
        if INSTRUMENT {
            let (main, sound) = {
                let data = lock(&inner.data);
                (
                    data.counts[0].as_ptr() as *mut u64,
                    data.counts[1].as_ptr() as *mut u64,
                )
            };
            ffi::publish_counts(main, sound);
        }
        reservation.activate(&inner);
        lock(&inner.data).next_flush = Instant::now() + FLUSH_INTERVAL;
        Ok(Self { inner })
    }

    pub fn path(&self) -> &Path {
        &self.inner.output
    }

    pub fn tick(&mut self) -> Result<(), String> {
        self.inner.tick()
    }

    pub fn flush(&mut self) -> Result<(), String> {
        self.inner.flush()
    }

    pub fn record_miss(&mut self, region: u32, crc: u32, address: u32) -> Result<(), String> {
        self.inner.record_miss(region, crc, address)
    }

    pub fn main_count(&self, address: u32) -> u64 {
        self.inner.main_count(address)
    }
}

impl Drop for BlockProfileSession {
    fn drop(&mut self) {
        if self.inner.output.as_os_str().is_empty() {
            return;
        }
        ffi::deactivate_session(&self.inner);
        if let Err(error) = self.inner.flush() {
            eprintln!("PROFILE FLUSH FAILED: {error}");
        }
        let held_lock = lock(&self.inner.data)._lock.take();
        drop(held_lock);
    }
}

pub struct EntryWatch {
    session: Arc<SessionInner>,
    addresses: Vec<u32>,
    last: Vec<u64>,
    file: File,
}

impl EntryWatch {
    pub fn new(
        path: &Path,
        session: &BlockProfileSession,
        addresses: Vec<u32>,
    ) -> Result<Self, String> {
        if !INSTRUMENT {
            return Err("--watch-entries needs a -DF3_PROFILE_INSTRUMENT=ON build".to_owned());
        }
        if session.path().as_os_str().is_empty() {
            return Err(
                "--watch-entries needs --profile-out FILE (the counters live there)".to_owned(),
            );
        }
        if addresses.iter().any(|address| address & 1 != 0) {
            return Err("--watch-entries addresses must be even instruction addresses".to_owned());
        }
        let mut file = File::create(path)
            .map_err(|_| format!("Cannot create entry watch log {}", path_text(path)))?;
        let mut last = Vec::with_capacity(addresses.len());
        let _ = file.write_all(
            b"# f3rt entry watch v1: ENTRY lines list frames (1-based) in which a watched instruction executed\n",
        );
        for &address in &addresses {
            last.push(session.main_count(address));
            let _ = writeln!(file, "# watch pc=0x{address:06x}");
        }
        let _ = file.flush();
        Ok(Self {
            session: Arc::clone(&session.inner),
            addresses,
            last,
            file,
        })
    }

    pub fn frame(&mut self, frame: u64) {
        let mut wrote = false;
        for (index, &address) in self.addresses.iter().enumerate() {
            let total = self.session.main_count(address);
            let previous = self.last[index];
            if total == previous {
                continue;
            }
            let _ = writeln!(
                self.file,
                "ENTRY pc=0x{address:06x} frame={frame} hits={} total={total}",
                total.wrapping_sub(previous)
            );
            self.last[index] = total;
            wrote = true;
        }
        if wrote {
            let _ = self.file.flush();
        }
    }
}

struct IndirectInner {
    path: PathBuf,
    counts: Mutex<BTreeMap<(u32, u32), u64>>,
}

impl IndirectInner {
    fn record(&self, site: u32, target: u32) {
        let mut counts = lock(&self.counts);
        let count = counts.entry((site, target)).or_insert(0);
        *count = count.saturating_add(1);
    }

    fn flush(&self) -> Result<(), String> {
        if self.path.as_os_str().is_empty() {
            return Ok(());
        }
        let temporary = with_suffix(&self.path, ".tmp");
        let file = File::create(&temporary).map_err(|error| {
            format!(
                "Cannot open indirect log: {}: {error}",
                path_text(&temporary)
            )
        })?;
        let mut writer = BufWriter::new(file);
        let counts = lock(&self.counts);
        let written = (|| -> io::Result<()> {
            writer.write_all(b"# f3rt indirect targets v1\n")?;
            for (&(site, target), &count) in counts.iter() {
                writeln!(
                    writer,
                    "INDIRECT site=0x{site:06x} target=0x{target:06x} count={count}"
                )?;
            }
            writer.flush()
        })();
        if let Err(error) = written {
            return Err(format!(
                "Indirect log write failed: {}: {error}",
                path_text(&temporary)
            ));
        }
        drop(writer);
        drop(counts);
        sync_file(&temporary)?;
        fs::rename(&temporary, &self.path).map_err(|error| error.to_string())?;
        Ok(())
    }
}

pub struct IndirectWatch {
    inner: Arc<IndirectInner>,
    session: Weak<SessionInner>,
}

impl IndirectWatch {
    pub fn new(path: &Path, session: &BlockProfileSession) -> Result<Self, String> {
        let path = if path.as_os_str().is_empty() {
            path.to_path_buf()
        } else {
            absolute(path)?
        };
        if !INSTRUMENT {
            return Err("--indirect-log needs a -DF3_PROFILE_INSTRUMENT=ON build".to_owned());
        }
        if session.path().as_os_str().is_empty() {
            return Err(
                "--indirect-log needs --profile-out FILE (the counters live there)".to_owned(),
            );
        }
        if path.as_os_str().is_empty() {
            return Err("--indirect-log needs a non-empty FILE".to_owned());
        }
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        let inner = Arc::new(IndirectInner {
            path,
            counts: Mutex::new(BTreeMap::new()),
        });
        ffi::activate_indirect(&inner);
        lock(&session.inner.data).indirect = Some(Arc::downgrade(&inner));
        if let Err(error) = inner.flush() {
            ffi::deactivate_indirect();
            session.inner.clear_indirect();
            return Err(error);
        }
        Ok(Self {
            inner,
            session: Arc::downgrade(&session.inner),
        })
    }

    pub fn flush(&self) -> Result<(), String> {
        self.inner.flush()
    }
}

impl Drop for IndirectWatch {
    fn drop(&mut self) {
        if let Some(session) = self.session.upgrade() {
            session.clear_indirect();
        }
        ffi::deactivate_indirect();
        if let Err(error) = self.inner.flush() {
            eprintln!("INDIRECT LOG FLUSH FAILED: {error}");
        }
    }
}

#[derive(Default)]
pub struct ProfileSession {
    profile: Option<BlockProfileSession>,
    entry_watch: Option<EntryWatch>,
    indirect_watch: Option<IndirectWatch>,
}

impl ProfileSession {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn configure(
        &mut self,
        main_rom: &[u8],
        sound_rom: &[u8],
        profile_out: &Path,
        watch_log: &Path,
        watch_entries: &[u32],
        indirect_log: &Path,
    ) -> Result<(), String> {
        let profile = BlockProfileSession::new(main_rom, sound_rom, profile_out)?;
        self.profile = Some(profile);
        self.entry_watch = None;
        self.indirect_watch = None;
        if !watch_log.as_os_str().is_empty() {
            let session = self.profile.as_ref().expect("profile session set");
            let watch = EntryWatch::new(watch_log, session, watch_entries.to_vec())?;
            self.entry_watch = Some(watch);
        }
        if !indirect_log.as_os_str().is_empty() {
            let session = self.profile.as_ref().expect("profile session set");
            let watch = IndirectWatch::new(indirect_log, session)?;
            self.indirect_watch = Some(watch);
        }
        Ok(())
    }

    pub fn tick(&mut self) -> Result<(), String> {
        if let Some(profile) = self.profile.as_mut() {
            profile.tick()?;
        }
        Ok(())
    }

    pub fn frame(&mut self, frame: u64) {
        if let Some(watch) = self.entry_watch.as_mut() {
            watch.frame(frame);
        }
    }

    pub fn flush(&mut self) -> Result<(), String> {
        if let Some(profile) = self.profile.as_mut() {
            profile.flush()?;
        }
        Ok(())
    }
}

impl Drop for ProfileSession {
    fn drop(&mut self) {
        self.indirect_watch.take();
        self.entry_watch.take();
        self.profile.take();
    }
}

pub(super) fn cold_record_message(region: u32, crc: u32, address: u32) -> String {
    let name = match region {
        0 => "main",
        1 => "sound",
        _ => "unknown",
    };
    format!(
        "F3 PROFILE SLIM ABORT: removed {name} block address=0x{address:08x} ROM_CRC=0x{crc:08x}; re-profile with a full -DF3_PROFILE_INSTRUMENT=ON build and --profile-out FILE"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    static TEST_LOCK: Mutex<()> = Mutex::new(());

    fn serialize() -> MutexGuard<'static, ()> {
        TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn scratch(name: &str) -> PathBuf {
        let id = SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let directory =
            std::env::temp_dir().join(format!("f3rt-profile-{}-{id}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&directory);
        fs::create_dir_all(&directory).unwrap();
        directory
    }

    #[test]
    fn number_parsing_matches_profile_format() {
        assert_eq!(parse_number("0000002a", 16).unwrap(), 0x2a);
        assert_eq!(parse_number("18446744073709551615", 10).unwrap(), u64::MAX);
        assert_eq!(
            parse_number("0000001", 16).unwrap_err(),
            "Invalid block profile number: 0000001"
        );
        assert_eq!(
            parse_number("+1", 10).unwrap_err(),
            "Invalid block profile number: +1"
        );
        assert_eq!(
            parse_number("18446744073709551616", 10).unwrap_err(),
            "Invalid block profile number: 18446744073709551616"
        );
    }

    #[cfg(not(any(feature = "profile_instrument", feature = "profile_slim")))]
    #[test]
    fn unsupported_build_rejects_profile_output() {
        let _guard = serialize();
        let directory = scratch("unsupported");
        let path = directory.join("run.profile");
        let error = BlockProfileSession::new(&[0x4e, 0x71], &[0x4e, 0x71], &path)
            .err()
            .unwrap();
        assert!(error.starts_with("--profile-out requires -DF3_PROFILE_INSTRUMENT=ON"));
        let _ = fs::remove_dir_all(directory);
    }

    #[test]
    fn profile_session_is_send_sync_and_accepts_empty_configuration() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<ProfileSession>();
        let _guard = serialize();
        let mut session = ProfileSession::new();
        session
            .configure(
                &[0x4e, 0x71],
                &[0x4e, 0x71],
                Path::new(""),
                Path::new(""),
                &[],
                Path::new(""),
            )
            .unwrap();
        session.tick().unwrap();
        session.frame(1);
        session.flush().unwrap();
    }

    #[cfg(any(feature = "profile_instrument", feature = "profile_slim"))]
    #[test]
    fn single_session_slot_is_enforced_and_released() {
        let _guard = serialize();
        let directory = scratch("single");
        let first_path = directory.join("first.profile");
        let second_path = directory.join("second.profile");
        let rom = [0x4e, 0x71];
        let error = BlockProfileSession::new(&[0x4e], &[0x4e], &first_path)
            .err()
            .unwrap();
        assert_eq!(error, "Invalid profile ROM size");
        let _first = BlockProfileSession::new(&rom, &rom, &first_path).unwrap();
        let busy = BlockProfileSession::new(&rom, &rom, &second_path)
            .err()
            .unwrap();
        assert_eq!(
            busy,
            "Only one block profile session may be active per process"
        );
        drop(_first);
        let second = BlockProfileSession::new(&rom, &rom, &second_path).unwrap();
        drop(second);
        let _ = fs::remove_dir_all(directory);
    }

    #[test]
    fn load_rejects_invalid_records() {
        let _guard = serialize();
        let cases: &[(&str, &str)] = &[
            (
                "F3-BLOCK-PROFILE 2\n",
                "Unsupported block profile version: ",
            ),
            (
                "F3-BLOCK-PROFILE 1\nrom main 00000001 00000001 00000002\n",
                "Invalid or duplicate block profile ROM",
            ),
            (
                "F3-BLOCK-PROFILE 1\nhit main 00000001 00000002 1\n",
                "Profile address has no ROM identity",
            ),
            (
                "F3-BLOCK-PROFILE 1\nrom main 00000001 00000000 00000008\nhit main 00000001 00000008 1\n",
                "Profile address outside aligned ROM",
            ),
            (
                "F3-BLOCK-PROFILE 1\nrom main 00000001 00000000 00000008\nhit main 00000001 00000002 0\n",
                "Zero block profile count",
            ),
            (
                "F3-BLOCK-PROFILE 1\nrom main 00000001 00000000 00000008\nhit main 00000001 00000002\n",
                "Malformed block profile record",
            ),
        ];
        for (text, expected) in cases {
            let directory = scratch("invalid");
            let path = directory.join("bad.profile");
            fs::write(&path, text).unwrap();
            let mut data = SessionData::inactive();
            let err = data.load(&path).err().unwrap();
            assert!(
                err.starts_with(expected),
                "expected {expected:?}, got {err:?} for {text:?}"
            );
            let _ = fs::remove_dir_all(directory);
        }
    }

    #[cfg(all(feature = "profile_slim", not(feature = "profile_instrument")))]
    #[test]
    fn slim_session_records_cold_hits_without_counts() {
        let _guard = serialize();
        let directory = scratch("slim");
        let profile = directory.join("run.profile");
        let rom = vec![0u8; 0x2000];
        let crc = crc32(&rom);
        let mut session = BlockProfileSession::new(&rom, &rom, &profile).unwrap();
        assert!(unsafe { ffi::f3_profile_main_counts.is_null() });
        let mut buffer = [0 as std::ffi::c_char; 384];
        let written = unsafe {
            ffi::f3_profile_cold_record(0, crc, 0x1234, buffer.as_mut_ptr(), buffer.len())
        };
        assert_eq!(written, buffer.iter().position(|&c| c == 0).unwrap());
        session.flush().unwrap();
        let text = fs::read_to_string(&profile).unwrap();
        assert!(text.contains(&format!("miss main {crc:08x} 00001234 1\n")));
        let _ = fs::remove_dir_all(directory);
    }

    #[cfg(feature = "profile_instrument")]
    #[test]
    fn instrumented_session_persists_and_merges_counts() {
        let _guard = serialize();
        let directory = scratch("roundtrip");
        let path = directory.join("profiles/run.profile");
        let rom = [0x4e, 0x71];
        let crc = crc32(&rom);
        {
            let mut session = BlockProfileSession::new(&rom, &rom, &path).unwrap();
            let main = unsafe { ffi::f3_profile_main_counts };
            let sound = unsafe { ffi::f3_profile_sound_counts };
            unsafe {
                assert!(!main.is_null());
                assert!(!sound.is_null());
                *main = 7;
                *sound = 3;
            }
            assert_eq!(session.main_count(0), 7);
            session.flush().unwrap();
        }
        {
            let mut session = BlockProfileSession::new(&rom, &rom, &path).unwrap();
            let main = unsafe { ffi::f3_profile_main_counts };
            let sound = unsafe { ffi::f3_profile_sound_counts };
            unsafe {
                assert_eq!(*main, 7);
                assert_eq!(*sound, 3);
                *main += 2;
                *sound += 1;
            }
            session.flush().unwrap();
        }
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("F3-BLOCK-PROFILE 1\n"));
        assert!(text.contains(&format!("rom main {crc:08x} 00000000 00000002\n")));
        assert!(text.contains(&format!("rom sound {crc:08x} 00c00000 00000002\n")));
        assert!(text.contains(&format!("hit main {crc:08x} 00000000 9\n")));
        assert!(text.contains(&format!("hit sound {crc:08x} 00c00000 4\n")));
        let _ = fs::remove_dir_all(directory);
    }

    #[cfg(feature = "profile_instrument")]
    #[test]
    fn relative_destination_survives_cwd_changes() {
        struct RestoreCwd(PathBuf);
        impl Drop for RestoreCwd {
            fn drop(&mut self) {
                let _ = std::env::set_current_dir(&self.0);
            }
        }

        let _guard = serialize();
        let original = std::env::current_dir().unwrap();
        let directory = scratch("cwd");
        let moved = directory.join("moved");
        fs::create_dir_all(&moved).unwrap();
        let rom = [0x4e, 0x71];
        let crc = crc32(&rom);
        {
            let _restore = RestoreCwd(original.clone());
            std::env::set_current_dir(&directory).unwrap();
            {
                let mut session =
                    BlockProfileSession::new(&rom, &rom, Path::new("profiles/run.profile"))
                        .unwrap();
                unsafe {
                    *ffi::f3_profile_main_counts = 7;
                    *ffi::f3_profile_sound_counts = 3;
                }
                std::env::set_current_dir(&moved).unwrap();
                session.flush().unwrap();
            }
            assert!(!moved.join("profiles/run.profile").exists());
            {
                let mut session =
                    BlockProfileSession::new(&rom, &rom, Path::new("../profiles/run.profile"))
                        .unwrap();
                unsafe {
                    assert_eq!(*ffi::f3_profile_main_counts, 7);
                    assert_eq!(*ffi::f3_profile_sound_counts, 3);
                    *ffi::f3_profile_main_counts += 2;
                    *ffi::f3_profile_sound_counts += 1;
                }
                std::env::set_current_dir(&directory).unwrap();
                session.flush().unwrap();
            }
        }
        let text = fs::read_to_string(directory.join("profiles/run.profile")).unwrap();
        assert!(text.contains(&format!("hit main {crc:08x} 00000000 9\n")));
        assert!(text.contains(&format!("hit sound {crc:08x} 00c00000 4\n")));
        let _ = fs::remove_dir_all(directory);
    }

    #[cfg(feature = "profile_instrument")]
    #[test]
    fn entry_watch_writes_per_frame_changes() {
        let _guard = serialize();
        let directory = scratch("entry");
        let profile = directory.join("run.profile");
        let log = directory.join("entry.log");
        let rom = [0u8; 8];
        let session = BlockProfileSession::new(&rom, &rom, &profile).unwrap();
        let odd = match EntryWatch::new(&directory.join("odd.log"), &session, vec![1]) {
            Ok(_) => panic!("odd watch address accepted"),
            Err(error) => error,
        };
        assert_eq!(
            odd,
            "--watch-entries addresses must be even instruction addresses"
        );
        let mut watch = EntryWatch::new(&log, &session, vec![0, 4]).unwrap();
        let counts = unsafe { ffi::f3_profile_main_counts };
        unsafe {
            *counts = 2;
        }
        watch.frame(1);
        unsafe {
            *counts.add(2) = 5;
        }
        watch.frame(2);
        watch.frame(3);
        let text = fs::read_to_string(&log).unwrap();
        assert_eq!(
            text,
            "# f3rt entry watch v1: ENTRY lines list frames (1-based) in which a watched instruction executed\n# watch pc=0x000000\n# watch pc=0x000004\nENTRY pc=0x000000 frame=1 hits=2 total=2\nENTRY pc=0x000004 frame=2 hits=5 total=5\n"
        );
        let _ = fs::remove_dir_all(directory);
    }

    #[cfg(feature = "profile_instrument")]
    #[test]
    fn indirect_watch_records_and_flushes_sorted() {
        let _guard = serialize();
        let directory = scratch("indirect");
        let profile = directory.join("run.profile");
        let log = directory.join("indirect.log");
        let rom = [0x4e, 0x71];
        let mut session = BlockProfileSession::new(&rom, &rom, &profile).unwrap();
        let watch = IndirectWatch::new(&log, &session).unwrap();
        ffi::f3_profile_indirect(0x08e20c, 0x08e244);
        ffi::f3_profile_indirect(0x08e20c, 0x08e244);
        ffi::f3_profile_indirect(0x08e208, 0x08e244);
        session.flush().unwrap();
        let text = fs::read_to_string(&log).unwrap();
        assert_eq!(
            text,
            "# f3rt indirect targets v1\nINDIRECT site=0x08e208 target=0x08e244 count=1\nINDIRECT site=0x08e20c target=0x08e244 count=2\n"
        );
        drop(watch);
        let _ = fs::remove_dir_all(directory);
    }

    #[cfg(feature = "profile_instrument")]
    #[test]
    fn cold_record_formats_logs_and_records_miss() {
        let _guard = serialize();
        let directory = scratch("cold");
        let profile = directory.join("run.profile");
        let rom = vec![0u8; 0x2000];
        let crc = crc32(&rom);
        let session = BlockProfileSession::new(&rom, &rom, &profile).unwrap();
        let mut buffer = [0 as std::ffi::c_char; 384];
        let written = unsafe {
            ffi::f3_profile_cold_record(0, crc, 0x1234, buffer.as_mut_ptr(), buffer.len())
        };
        let message = format!(
            "F3 PROFILE SLIM ABORT: removed main block address=0x00001234 ROM_CRC=0x{crc:08x}; re-profile with a full -DF3_PROFILE_INSTRUMENT=ON build and --profile-out FILE"
        );
        let observed = unsafe { std::ffi::CStr::from_ptr(buffer.as_ptr()) }
            .to_str()
            .unwrap();
        assert_eq!(written, message.len());
        assert_eq!(observed, message);
        let log = fs::read_to_string(directory.join("run.profile.cold-hits")).unwrap();
        assert_eq!(log, format!("{message}\n"));
        let saved = fs::read_to_string(&profile).unwrap();
        assert!(saved.contains(&format!("miss main {crc:08x} 00001234 1\n")));
        drop(session);
        let _ = fs::remove_dir_all(directory);
    }
}
