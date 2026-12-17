use std::ffi::{c_char, c_int, c_uint};
use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::ptr;
use std::sync::{Arc, Mutex, Weak};

use super::{IndirectInner, SUPPORTED, SessionInner, cold_record_message, lock};

enum ActiveSession {
    Constructing,
    Active(Weak<SessionInner>),
}

static ACTIVE_SESSION: Mutex<Option<ActiveSession>> = Mutex::new(None);
static ACTIVE_INDIRECT: Mutex<Option<Weak<IndirectInner>>> = Mutex::new(None);

#[unsafe(no_mangle)]
pub static mut f3_profile_main_counts: *mut u64 = ptr::null_mut();
#[unsafe(no_mangle)]
pub static mut f3_profile_sound_counts: *mut u64 = ptr::null_mut();
#[unsafe(no_mangle)]
pub static mut f3_profile_indirect_enabled: c_int = 0;

pub(super) struct SessionReservation {
    reserved: bool,
}

pub(super) fn reserve_session() -> Option<SessionReservation> {
    let mut active = lock(&ACTIVE_SESSION);
    if active.is_some() {
        return None;
    }
    *active = Some(ActiveSession::Constructing);
    Some(SessionReservation { reserved: true })
}

impl SessionReservation {
    pub(super) fn activate(mut self, session: &Arc<SessionInner>) {
        *lock(&ACTIVE_SESSION) = Some(ActiveSession::Active(Arc::downgrade(session)));
        self.reserved = false;
    }
}

impl Drop for SessionReservation {
    fn drop(&mut self) {
        if !self.reserved {
            return;
        }
        let mut active = lock(&ACTIVE_SESSION);
        if matches!(active.as_ref(), Some(ActiveSession::Constructing)) {
            *active = None;
        }
    }
}

pub(super) fn active_session() -> Option<Arc<SessionInner>> {
    let active = lock(&ACTIVE_SESSION);
    match active.as_ref() {
        Some(ActiveSession::Active(session)) => session.upgrade(),
        _ => None,
    }
}

pub(super) fn deactivate_session(session: &Arc<SessionInner>) {
    let mut active = lock(&ACTIVE_SESSION);
    let matches = matches!(
        active.as_ref(),
        Some(ActiveSession::Active(current))
            if current.as_ptr() == Arc::as_ptr(session)
    );
    if matches {
        *active = None;
        unsafe {
            f3_profile_main_counts = ptr::null_mut();
            f3_profile_sound_counts = ptr::null_mut();
        }
    }
}

pub(super) fn publish_counts(main: *mut u64, sound: *mut u64) {
    unsafe {
        f3_profile_main_counts = main;
        f3_profile_sound_counts = sound;
    }
}

pub(super) fn activate_indirect(inner: &Arc<IndirectInner>) {
    *lock(&ACTIVE_INDIRECT) = Some(Arc::downgrade(inner));
    unsafe {
        f3_profile_indirect_enabled = 1;
    }
}

pub(super) fn deactivate_indirect() {
    *lock(&ACTIVE_INDIRECT) = None;
    unsafe {
        f3_profile_indirect_enabled = 0;
    }
}

fn active_indirect() -> Option<Arc<IndirectInner>> {
    lock(&ACTIVE_INDIRECT).as_ref().and_then(Weak::upgrade)
}

#[unsafe(no_mangle)]
pub extern "C" fn f3_profile_indirect(site: u32, target: u32) {
    if let Some(inner) = active_indirect() {
        inner.record(site, target);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn f3_profile_cold_record(
    region: c_uint,
    rom_crc: u32,
    address: u32,
    out_message: *mut c_char,
    capacity: usize,
) -> usize {
    let message = cold_record_message(region, rom_crc, address);
    let bytes = message.as_bytes();
    let length = bytes.len().min(383);
    if !out_message.is_null() && capacity > 0 {
        let copy_length = length.min(capacity - 1);
        unsafe {
            ptr::copy_nonoverlapping(bytes.as_ptr().cast::<c_char>(), out_message, copy_length);
            *out_message.add(copy_length) = 0;
        }
    }

    let active = active_session();
    let log_path = match active.as_ref() {
        Some(session) => {
            let mut name = session.output.as_os_str().to_os_string();
            name.push(".cold-hits");
            PathBuf::from(name)
        }
        None => PathBuf::from("f3-cold-hits.log"),
    };
    let log_text = log_path.to_string_lossy().into_owned();
    eprintln!("{message}");

    let mut failed = true;
    if let Ok(mut log) = OpenOptions::new().append(true).create(true).open(&log_path) {
        let mut line = String::with_capacity(message.len() + 1);
        line.push_str(&message);
        line.push('\n');
        failed = log.write_all(line.as_bytes()).is_err() || log.flush().is_err();
        if !failed && SUPPORTED {
            failed = log.sync_all().is_err();
        }
        drop(log);
    }
    if failed {
        eprintln!("COLD-HIT RECORD FAILED: {log_text}");
    } else {
        eprintln!("Cold hit recorded: {log_text}");
    }

    if let Some(session) = active
        && let Err(error) = session.record_miss(region, rom_crc, address)
    {
        eprintln!("COLD-HIT PROFILE FAILED: {error}");
    }
    length
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn f3_profile_cold_abort(region: c_uint, rom_crc: u32, address: u32) -> ! {
    let mut buffer = [0 as c_char; 384];
    unsafe {
        f3_profile_cold_record(region, rom_crc, address, buffer.as_mut_ptr(), buffer.len());
    }
    std::process::abort()
}
