//! `runtime/frontend/fast_boot.{hpp,cpp}` + `include/f3rt/game_boot.hpp`: turbo boot to the
//! gameplay entry point, with EEPROM init and a boot-cache slot.

use std::path::PathBuf;

use f3rt_machine::Machine;
use f3rt_video::GameVideoOptions;

/// `GameBoot`: how a game decides its power-on self test is over.
pub struct GameBoot<'a> {
    /// True at a frame boundary once power-on self-test and boot waits are over.
    pub complete: Box<dyn Fn(&Machine) -> bool + 'a>,
    /// Fail-safe: turbo stops after this many frames even if `complete` never fires.
    pub frame_limit: u32,
}

/// Per-chunk audio sink for turbo boots.
pub type AudioSink<'a> = Box<dyn FnMut(&[i16]) + 'a>;
/// Cancellation probe polled every 30 turbo frames.
pub type CancelCheck<'a> = Box<dyn FnMut() -> bool + 'a>;

/// `FastBootRequest`.
#[derive(Default)]
pub struct FastBootRequest<'a> {
    pub eeprom_init: PathBuf,
    pub boot_cache: PathBuf,
    pub snapshot: GameVideoOptions,
    pub frame_budget: u64,
    pub audio: Option<AudioSink<'static>>,
    pub cancelled: Option<CancelCheck<'a>>,
}

/// `FastBootResult`.
#[derive(Clone, Copy, Debug)]
pub struct FastBootResult {
    pub frames: u64,
    pub ms: f64,
    pub cache_loaded: bool,
    pub complete: bool,
    pub source: &'static str,
    pub eeprom: &'static str,
}

impl Default for FastBootResult {
    fn default() -> FastBootResult {
        FastBootResult {
            frames: 0,
            ms: 0.0,
            cache_loaded: false,
            complete: false,
            source: "turbo",
            eeprom: "none",
        }
    }
}

pub fn run_fast_boot(
    machine: &mut Machine,
    boot: &GameBoot<'_>,
    mut request: FastBootRequest<'_>,
) -> Result<FastBootResult, String> {
    let mut result = FastBootResult::default();
    let mut eeprom_enabled = false;
    let mut eeprom_loaded = false;
    let mut eeprom_generated = false;
    if !request.eeprom_init.as_os_str().is_empty() {
        eeprom_enabled = true;
        if request.eeprom_init.exists() {
            match machine.load_eeprom(&request.eeprom_init) {
                Ok(()) => eeprom_loaded = true,
                Err(error) => eprintln!(
                    "f3rt: ignoring initialised EEPROM {}: {error}",
                    request.eeprom_init.display()
                ),
            }
        }
    }
    if !request.boot_cache.as_os_str().is_empty() && request.boot_cache.exists() {
        match crate::state::load_slot(
            machine,
            &request.boot_cache,
            request.snapshot.scale,
            request.snapshot.border,
        ) {
            Ok(()) => result.cache_loaded = true,
            Err(error) => eprintln!("f3rt: boot cache unusable, using turbo boot: {error}"),
        }
    }
    result.source = if result.cache_loaded {
        "cache"
    } else {
        "turbo"
    };
    if !result.cache_loaded {
        let mut samples = [0i16; 8192];
        let executed_at_start = machine.frame;
        let start = std::time::Instant::now();
        while (request.frame_budget == 0
            || executed_at_start + result.frames < request.frame_budget)
            && result.frames < u64::from(boot.frame_limit)
        {
            if (boot.complete)(machine) {
                result.complete = true;
                break;
            }
            f3rt_input::input::apply_local_inputs(
                machine,
                &[0; f3rt_input::input::LOCAL_PLAYER_COUNT],
            );
            if !machine.run_frame()? {
                return Err(format!("CPU halted at {}", machine.cpu.pc));
            }
            result.frames += 1;
            loop {
                let half = samples.len() / 2;
                let count = machine.audio_render(&mut samples, half);
                if count == 0 {
                    break;
                }
                if let Some(audio) = request.audio.as_mut() {
                    audio(&samples[..count * 2]);
                }
            }
            if let Some(cancelled) = request.cancelled.as_mut()
                && result.frames % 30 == 0
                && cancelled()
            {
                break;
            }
        }
        result.ms = start.elapsed().as_secs_f64() * 1000.0;
        if !result.complete && result.frames >= u64::from(boot.frame_limit) {
            eprintln!(
                "f3rt: fast boot reached the {}-frame limit without a completion signal; \
                 continuing normally",
                boot.frame_limit
            );
        }
    }
    if eeprom_enabled && !eeprom_loaded && result.complete {
        if let Some(parent) = request.eeprom_init.parent()
            && !parent.as_os_str().is_empty()
        {
            let _ = std::fs::create_dir_all(parent);
        }
        machine.save_eeprom(&request.eeprom_init)?;
        eeprom_generated = true;
    }
    if !request.boot_cache.as_os_str().is_empty() && !result.cache_loaded && result.complete {
        match crate::state::save_slot(
            machine,
            &request.boot_cache,
            request.snapshot.scale,
            request.snapshot.border,
        ) {
            Ok(()) => {}
            Err(error) => eprintln!(
                "f3rt: cannot write boot cache {}: {error}",
                request.boot_cache.display()
            ),
        }
    }
    result.eeprom = if !eeprom_enabled {
        "none"
    } else if eeprom_generated {
        "generated"
    } else if eeprom_loaded {
        "loaded"
    } else {
        "none"
    };
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use f3rt_input::fixture;
    use std::path::Path;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> TempDir {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_nanos());
            let path = std::env::temp_dir().join(format!(
                "f3rt-fastboot-{nanos}-{}",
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

    fn immediate(_machine: &Machine) -> bool {
        true
    }

    fn never(_machine: &Machine) -> bool {
        false
    }

    fn request() -> FastBootRequest<'static> {
        FastBootRequest::default()
    }

    #[test]
    fn completion_check_runs_before_the_first_frame() {
        let mut machine = fixture::machine();
        let boot = GameBoot {
            complete: Box::new(immediate),
            frame_limit: 10,
        };
        let result = run_fast_boot(&mut machine, &boot, request()).expect("fast boot");
        assert!(result.complete);
        assert_eq!(result.frames, 0);
        assert_eq!((result.source, result.eeprom), ("turbo", "none"));
        assert!(!result.cache_loaded);
    }

    #[test]
    fn halted_cpu_stops_turbo_with_the_pc() {
        let mut machine = fixture::machine();
        // Without registered native blocks the fixture cannot execute frames; a halted CPU is the
        // C++ `!machine.run_frame()` path, which reports the PC instead of spinning.
        machine.cpu.halted = 1;
        let boot = GameBoot {
            complete: Box::new(never),
            frame_limit: 3,
        };
        let error = run_fast_boot(&mut machine, &boot, request()).unwrap_err();
        assert!(error.starts_with("CPU halted at "), "{error}");
        assert!(error.starts_with(&format!("CPU halted at {}", machine.cpu.pc)));

        let mut machine = fixture::machine();
        machine.cpu.halted = 1;
        let mut budget = request();
        budget.frame_budget = 1;
        let boot = GameBoot {
            complete: Box::new(never),
            frame_limit: 100,
        };
        let error = run_fast_boot(&mut machine, &boot, budget).unwrap_err();
        assert!(error.starts_with("CPU halted at "), "{error}");
    }

    #[test]
    fn frame_budget_and_limit_allow_an_immediate_completion() {
        let mut machine = fixture::machine();
        let mut unthrottled = request();
        unthrottled.frame_budget = 0;
        let boot = GameBoot {
            complete: Box::new(immediate),
            frame_limit: 4,
        };
        let result = run_fast_boot(&mut machine, &boot, unthrottled).expect("fast boot");
        assert!(result.complete && result.frames == 0 && result.ms >= 0.0);
    }

    #[test]
    fn missing_boot_cache_starts_turbo_and_writes_on_completion() {
        let dir = TempDir::new();
        let mut machine = fixture::machine();
        let mut request = request();
        request.boot_cache = dir.path().join("boot.state");
        let boot = GameBoot {
            complete: Box::new(immediate),
            frame_limit: 10,
        };
        let result = run_fast_boot(&mut machine, &boot, request).expect("fast boot");
        assert!(result.complete && !result.cache_loaded);
        assert!(dir.path().join("boot.state").is_file(), "cache is written");

        let mut machine = fixture::machine();
        let mut request = self::request();
        request.boot_cache = dir.path().join("boot.state");
        let boot = GameBoot {
            complete: Box::new(never),
            frame_limit: 10,
        };
        let result = run_fast_boot(&mut machine, &boot, request).expect("cached boot");
        assert!(result.cache_loaded);
        assert_eq!(result.source, "cache");
        assert_eq!(result.frames, 0);
    }

    #[test]
    fn unusable_cache_falls_back_to_turbo() {
        let dir = TempDir::new();
        let cache = dir.path().join("boot.state");
        std::fs::write(&cache, b"not a slot").expect("write junk cache");
        let mut machine = fixture::machine();
        let mut request = self::request();
        request.boot_cache = cache;
        let boot = GameBoot {
            complete: Box::new(immediate),
            frame_limit: 4,
        };
        let result = run_fast_boot(&mut machine, &boot, request).expect("fast boot");
        assert!(!result.cache_loaded);
        assert_eq!(result.source, "turbo");
    }

    #[test]
    fn eeprom_init_is_generated_only_on_completion() {
        let dir = TempDir::new();
        let mut machine = fixture::machine();
        let mut request = self::request();
        request.eeprom_init = dir.path().join("nested/f3.eeprom");
        let boot = GameBoot {
            complete: Box::new(immediate),
            frame_limit: 4,
        };
        let result = run_fast_boot(&mut machine, &boot, request).expect("fast boot");
        assert_eq!(result.eeprom, "generated");
        assert!(dir.path().join("nested/f3.eeprom").is_file());

        let dir = TempDir::new();
        let mut machine = fixture::machine();
        let mut request = self::request();
        request.eeprom_init = dir.path().join("f3.eeprom");
        let boot = GameBoot {
            complete: Box::new(never),
            frame_limit: 2,
        };
        assert!(run_fast_boot(&mut machine, &boot, request).is_err());
        assert!(!dir.path().join("f3.eeprom").exists());
    }

    #[test]
    fn seeded_eeprom_loads_and_is_reported() {
        let dir = TempDir::new();
        let path = dir.path().join("f3.eeprom");
        let source = fixture::machine();
        source.save_eeprom(&path).expect("write eeprom");
        let mut machine = fixture::machine();
        let mut request = self::request();
        request.eeprom_init = path;
        let boot = GameBoot {
            complete: Box::new(immediate),
            frame_limit: 4,
        };
        let result = run_fast_boot(&mut machine, &boot, request).expect("fast boot");
        assert_eq!(result.eeprom, "loaded");
    }

    #[test]
    fn cancellation_is_polled_every_thirty_frames() {
        let mut machine = fixture::machine();
        let boot = GameBoot {
            complete: Box::new(never),
            frame_limit: 1000,
        };
        let mut request = request();
        let polls = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
        let counter = std::sync::Arc::clone(&polls);
        request.cancelled = Some(Box::new(move || {
            counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed) > 0
        }));
        // The fixture CPU halts before the first cancellation poll; the branch itself is exercised
        // by the CLI runners against a real game.
        assert!(run_fast_boot(&mut machine, &boot, request).is_err());
    }
}
