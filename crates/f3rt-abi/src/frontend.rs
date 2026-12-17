//! Native Rust frontend host, executable entry point, and motion host.

use std::ffi::{CStr, c_char};
use std::path::Path;
use std::sync::Mutex;

use f3rt_frontend::app::{FrontendHost as AppHost, FrontendOracle, LoadedRomSet};
use f3rt_frontend::fast_boot::GameBoot;
use f3rt_frontend::oracle::OracleVerifier;
use f3rt_machine::Machine;
use f3rt_machine::cpu_abi::F3Cpu;
use f3rt_sprites::enhancements::{EnhancementStage, VideoBackend as SpriteBackend};
use f3rt_video::config::VideoConfig;
use f3rt_video::game::enhancements::RenderEnhancements;
use f3rt_video::game::flicker_hold::{FlickerFollow, FlickerHoldConfig};

pub type RegisterGenerated = unsafe extern "C" fn(*mut F3Cpu) -> i32;

pub struct GameBootSpec {
    pub complete: fn(&Machine) -> bool,
    pub frame_limit: u32,
}

#[cfg(f3_has_boot)]
mod game_boot {
    include!(env!("F3RT_BOOT_RS"));
}

#[cfg(not(f3_has_boot))]
mod game_boot {
    pub fn boot() -> Option<super::GameBootSpec> {
        None
    }
}

pub struct FrontendHost {
    default_set: String,
    default_rom_dir: String,
    build_identity: String,
    register: Option<RegisterGenerated>,
    profile: Mutex<Option<crate::profile::ProfileSession>>,
}

impl FrontendHost {
    pub fn new(
        default_set: String,
        default_rom_dir: String,
        build_identity: String,
        register: Option<RegisterGenerated>,
    ) -> Self {
        Self {
            default_set,
            default_rom_dir,
            build_identity,
            register,
            profile: Mutex::new(None),
        }
    }

    #[cfg(any(feature = "tools", feature = "gpu"))]
    pub(crate) fn registered_machine(&self, rom_dir: &Path, set: &str) -> Result<Machine, String> {
        if rom_dir.as_os_str().is_empty() {
            return Err("ROM directory must be specified".into());
        }
        let mut machine = Machine::new(self.load_roms(rom_dir, set)?.config)?;
        self.register_generated(&mut machine)?;
        Ok(machine)
    }

    fn with_profile(&self, f: impl FnOnce(&mut crate::profile::ProfileSession)) {
        let mut guard = self.profile.lock().expect("profile session lock");
        if let Some(session) = guard.as_mut() {
            f(session);
        }
    }
}

fn game_enhancements(
    overrides: &[String],
) -> Result<f3rt_sprites::enhancements::EnhancementSet, String> {
    let mut set = f3rt_sprites::config::game_enhancements();
    for setting in overrides {
        set.override_setting(setting)?;
    }
    Ok(set)
}

pub(crate) fn render_enhancements(
    set: &f3rt_sprites::EnhancementSet,
    gpu_backend: bool,
    video: &VideoConfig,
) -> RenderEnhancements {
    let backend = if gpu_backend {
        SpriteBackend::Gpu
    } else {
        SpriteBackend::Cpu
    };
    let plan = set.render_plan(backend, video.visible_y as i32, video.visible_height as i32);
    let mut stages = RenderEnhancements::new(plan.game_frame_counter);
    for stage in plan.stages {
        match stage {
            EnhancementStage::FullDetail {
                visible_y,
                visible_height,
            } => {
                stages.push_full_detail(visible_y, visible_height);
            }
            EnhancementStage::FlickerHold(hold) => {
                stages.push_flicker_hold(FlickerHoldConfig {
                    name: hold.name,
                    group_class: hold.group_class,
                    anchor_class: hold.anchor_class,
                    period: hold.period,
                    follow: match hold.follow {
                        f3rt_sprites::config::Follow::SelfFollow => FlickerFollow::SelfFollow,
                        f3rt_sprites::config::Follow::Anchor => FlickerFollow::Anchor,
                    },
                });
            }
        }
    }
    stages
}

impl AppHost for FrontendHost {
    fn default_set(&self) -> &str {
        &self.default_set
    }

    fn default_rom_dir(&self) -> &str {
        &self.default_rom_dir
    }

    fn build_identity(&self) -> &str {
        &self.build_identity
    }

    fn load_roms(&self, rom_dir: &Path, set: &str) -> Result<LoadedRomSet, String> {
        if self.register.is_some() && set != self.default_set {
            return Err(format!(
                "This generated executable requires {}",
                self.default_set
            ));
        }
        let (config, pref_dir) = f3rt_rom::load(rom_dir, set)?.into_machine_config();
        Ok(LoadedRomSet { config, pref_dir })
    }

    fn register_generated(&self, m: &mut Machine) -> Result<(), String> {
        let Some(register) = self.register else {
            return Err("This binary was built without F3_GENERATED_DIR".to_owned());
        };
        let cpu = f3rt_machine::cpu_abi::cpu_ptr(&mut *m);
        // SAFETY: the launcher supplies a C function accepting the live machine CPU.
        if unsafe { register(cpu) } == 0 {
            let detail = m.take_last_error();
            return Err(detail.unwrap_or_else(|| "Generated block registration failed".to_owned()));
        }
        Ok(())
    }

    fn install_game_video(
        &self,
        m: &mut Machine,
        enhancement_overrides: &[String],
        gpu_backend: bool,
    ) -> Result<(), String> {
        let video = m.roms.video;
        let set = game_enhancements(enhancement_overrides)?;
        let stages = render_enhancements(&set, gpu_backend, &video);
        m.install_game_video(video, Some(Box::new(stages)));
        Ok(())
    }

    fn install_sprite_tracker(
        &self,
        m: &mut Machine,
        enhancement_overrides: &[String],
        _gpu_backend: bool,
    ) {
        let table = f3rt_sprites::config::game_sprite_group_table();
        if table.writes.is_empty() {
            return;
        }
        let full_detail = game_enhancements(enhancement_overrides)
            .map(|set| set.full_detail_enabled())
            .unwrap_or(false);
        m.install_sprite_tracker(table.writes, table.resets, full_detail);
    }

    fn game_boot(&self) -> Option<GameBoot<'_>> {
        let spec = game_boot::boot()?;
        Some(GameBoot {
            complete: Box::new(spec.complete),
            frame_limit: spec.frame_limit,
        })
    }

    fn create_oracle(&self, m: &Machine) -> Option<Box<dyn FrontendOracle + Send + '_>> {
        Some(Box::new(OracleVerifier::new(
            &m.graphics_assets,
            &m.roms.video,
        )))
    }

    fn list_enhancements(&self) -> String {
        f3rt_sprites::config::game_enhancements().list()
    }

    fn profile_configure(
        &self,
        m: &Machine,
        profile_out: &Path,
        watch_log: &Path,
        watch_entries: &[u32],
        indirect_log: &Path,
    ) -> Result<(), String> {
        let mut session = crate::profile::ProfileSession::default();
        session.configure(
            &m.roms.main,
            &m.roms.sound,
            profile_out,
            watch_log,
            watch_entries,
            indirect_log,
        )?;
        *self.profile.lock().expect("profile session lock") = Some(session);
        Ok(())
    }

    fn profile_tick(&self) {
        self.with_profile(|session| {
            if let Err(error) = session.tick() {
                eprintln!("PROFILE FLUSH FAILED: {error}");
            }
        });
    }

    fn profile_frame(&self, frame: u64) {
        self.with_profile(|session| session.frame(frame));
    }

    fn profile_flush(&self) {
        self.with_profile(|session| {
            if let Err(error) = session.flush() {
                eprintln!("PROFILE FLUSH FAILED: {error}");
            }
        });
    }
}

#[cfg(feature = "gpu")]
impl f3rt_frontend::motion::MotionHost for FrontendHost {
    fn create_strict_machine(
        &self,
        rom_dir: &Path,
        set: &str,
        game_video: bool,
    ) -> Result<Machine, String> {
        let mut machine = self.registered_machine(rom_dir, set)?;
        if game_video {
            AppHost::install_game_video(self, &mut machine, &[], true)?;
        }
        Ok(machine)
    }

    fn install_sprite_groups(&self, machine: &mut Machine) {
        AppHost::install_sprite_tracker(self, machine, &[], true);
    }

    fn apply_gameplay_word(&self, machine: &mut Machine, word: u16) {
        f3rt_frontend::seeded_inputs::apply_gameplay_word(machine, word);
    }

    fn default_set(&self) -> &str {
        AppHost::default_set(self)
    }

    fn default_rom_dir(&self) -> &str {
        AppHost::default_rom_dir(self)
    }
}

unsafe fn c_string(pointer: *const c_char) -> String {
    if pointer.is_null() {
        return String::new();
    }
    // SAFETY: non-null pointers come from NUL-terminated C strings owned by the launcher.
    unsafe { CStr::from_ptr(pointer) }
        .to_string_lossy()
        .into_owned()
}

unsafe fn arguments(argc: i32, argv: *const *const c_char) -> Vec<String> {
    (0..argc)
        .map(|index| {
            // SAFETY: the launcher supplied argc valid, NUL-terminated strings.
            unsafe { c_string(*argv.add(index as usize)) }
        })
        .collect()
}

#[cfg(feature = "tools")]
/// # Safety
/// `argv` must hold `argc` valid C strings. A supplied callback must implement
/// `f3_generated_register` for the lifetime of the tool.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn f3rt_tool_main(
    argc: i32,
    argv: *const *const c_char,
    register: Option<RegisterGenerated>,
) -> i32 {
    // SAFETY: the launcher forwards main's argument vector without modification.
    let args = unsafe { arguments(argc, argv) };
    let default_dir = option_env!("F3RT_DEFAULT_ROM_DIR").unwrap_or_default();
    let rom_dir = if cfg!(feature = "rom-tests") && args.get(1).is_some_and(|arg| arg == "rom-test")
    {
        std::env::var("F3_ROM_DIR").unwrap_or_else(|_| default_dir.into())
    } else {
        default_dir.into()
    };
    let host = FrontendHost::new(
        option_env!("F3RT_DEFAULT_SET").unwrap_or_default().into(),
        rom_dir,
        String::new(),
        register,
    );
    crate::tool::run(&args, &host)
}

/// # Safety
/// `argv` must point to `argc` valid C strings; `set`, `rom_dir` and `identity` must be valid
/// C strings or null; `register` must be a valid C function implementing `f3_generated_register`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn f3rt_main(
    argc: i32,
    argv: *const *const c_char,
    set: *const c_char,
    rom_dir: *const c_char,
    identity: *const c_char,
    register: unsafe extern "C" fn(*mut F3Cpu) -> i32,
) -> i32 {
    // SAFETY: C main passes the arguments after the executable name and static build strings.
    let args = unsafe { arguments(argc, argv) };
    let host = unsafe {
        FrontendHost::new(
            c_string(set),
            c_string(rom_dir),
            c_string(identity),
            Some(register),
        )
    };
    match f3rt_frontend::app::run_frontend(&host, &args) {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("f3rt: {error}");
            1
        }
    }
}
