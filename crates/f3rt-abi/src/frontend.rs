//! C++ runtime boundary for the Rust frontend driver.
//!
//! The C++ shell owns a concrete `f3rt::rust_frontend::FrontendHost` (generated game data, ROM
//! loading, the profile session and the independent FDP oracle) and hands it to [`run_frontend`] /
//! [`run_motion`]. Everything else — CLI, settings, fast boot, emulation, window, UI, presentation
//! — lives in `f3rt-frontend`. Netplay stays intentionally disabled.

use std::path::Path;
use std::pin::Pin;
use std::sync::atomic::{AtomicPtr, Ordering};
use std::sync::{Arc, Mutex};

use f3rt_frontend::app::{FrontendHost as AppHost, FrontendOracle, LoadedRomSet};
use f3rt_frontend::fast_boot::GameBoot;
use f3rt_machine::Machine;
use f3rt_machine::machine::{InputConfig, MachineConfig};
use f3rt_sprites::groups::{
    SpriteGroupReset as RSpriteGroupReset, SpriteGroupWrite as RSpriteGroupWrite,
};
use f3rt_video::config::{
    NATIVE_WIDTH, PixelFormat as RVPixelFormat, SpriteList as RVSpriteList,
    VideoConfig as RVideoConfig,
};
use f3rt_video::game::SceneSnapshot as RSceneSnapshot;

use crate::video::RenderEnhancements;

#[cxx::bridge(namespace = "f3rt::rust_frontend")]
mod ffi {
    /// `f3rt::VideoConfig`.
    struct VideoConfig {
        rotation: u32,
        sprite_lag: u32,
        visible_y: u32,
        visible_height: u32,
        extend: bool,
        extended_alt_maps: bool,
        full_resolution_alt_maps: bool,
    }

    /// `f3rt::RomSet` plus the generated host's preference directory.
    struct FrontendRomSet {
        name: String,
        video: VideoConfig,
        pref_dir: String,
        dial: bool,
        six_button: bool,
        sound_bankswitch: bool,
        sound_driver_layout: u8,
        main: Vec<u8>,
        sprites: Vec<u8>,
        sprites_hi: Vec<u8>,
        tiles: Vec<u8>,
        tiles_hi: Vec<u8>,
        sound: Vec<u8>,
        samples: Vec<u8>,
        factory_eeprom: Vec<u8>,
    }

    /// `f3rt::SpriteGroupWrite`.
    struct SpriteGroupWrite {
        pc: u32,
        base: u8,
        lane: u8,
        group_class: u8,
        shift: u8,
        x_offset: u16,
        y_offset: u16,
    }

    /// `f3rt::SpriteGroupReset`.
    struct SpriteGroupReset {
        pc: u32,
        base: u8,
        pad: u8,
        offset: u16,
    }

    unsafe extern "C++" {
        include!("f3rt/bridge_frontend_host.hpp");

        type FrontendHost;

        // The C++ struct carries plain config fields with these names, so the methods are
        // declared under distinct C++ names.
        #[cxx_name = "default_set_value"]
        fn default_set(&self) -> String;
        #[cxx_name = "default_rom_dir_value"]
        fn default_rom_dir(&self) -> String;
        #[cxx_name = "build_identity_value"]
        fn build_identity(&self) -> String;
        fn list_enhancements(&self) -> String;
        fn load_roms(&self, rom_dir: &str, set: &str) -> Result<FrontendRomSet>;
        fn register_generated(&self, cpu_addr: usize) -> Result<bool>;
        fn make_render_enhancements(
            &self,
            overrides: &[String],
            gpu_backend: bool,
        ) -> Result<usize>;
        fn sprite_groups_full_detail(
            &self,
            overrides: &[String],
            gpu_backend: bool,
        ) -> Result<bool>;
        fn sprite_group_writes(&self) -> Vec<SpriteGroupWrite>;
        fn sprite_group_resets(&self) -> Vec<SpriteGroupReset>;
        fn has_game_boot(&self) -> bool;
        fn game_boot_frame_limit(&self) -> u32;
        fn game_boot_complete(&self, cpu_addr: usize, ram: &[u8]) -> bool;
        fn profile_configure(
            self: Pin<&mut FrontendHost>,
            main_rom: &[u8],
            sound_rom: &[u8],
            profile_out: &str,
            watch_log: &str,
            watch_entries: &[u32],
            indirect_log: &str,
        ) -> Result<()>;
        fn profile_tick(self: Pin<&mut FrontendHost>);
        fn profile_frame(self: Pin<&mut FrontendHost>, frame: u64);
        fn profile_flush(self: Pin<&mut FrontendHost>);
        fn oracle_init(
            self: Pin<&mut FrontendHost>,
            sprites: &[u8],
            sprites_hi: &[u8],
            tiles: &[u8],
            tiles_hi: &[u8],
            video: &VideoConfig,
        ) -> bool;
        fn oracle_reset(self: Pin<&mut FrontendHost>);
        fn oracle_step(
            self: Pin<&mut FrontendHost>,
            palette: &[u8],
            graphics: &[u8],
            control: &[u8],
            out_pixels: &mut [u32],
        );
    }

    extern "Rust" {
        fn run_frontend(args: &[String], host: Pin<&mut FrontendHost>) -> i32;
        fn run_motion(args: &[String], host: Pin<&mut FrontendHost>) -> i32;
    }
}

/// The one host per process, for the free `GameBoot::complete` callback.
static GAME_BOOT_HOST: AtomicPtr<ffi::FrontendHost> = AtomicPtr::new(std::ptr::null_mut());

struct HostPtr(*mut ffi::FrontendHost);

// SAFETY: the raw pointer is only dereferenced while the surrounding `Mutex` is held, and the C++
// host outlives every thread the frontend starts (it is a stack object in `main`).
unsafe impl Send for HostPtr {}
unsafe impl Sync for HostPtr {}

/// Synchronized view of the C++ host shared by the emulation, presenter and motion threads.
pub struct SyncHost {
    host: Arc<Mutex<HostPtr>>,
    roms: Mutex<Option<Arc<OracleRoms>>>,
    default_set: String,
    default_rom_dir: String,
    build_identity: String,
}

impl SyncHost {
    fn new(host: Pin<&mut ffi::FrontendHost>) -> Arc<SyncHost> {
        let mut pinned = host;
        // SAFETY: the C++ host is never moved out of its stack slot for the process lifetime.
        let ptr = unsafe { pinned.as_mut().get_unchecked_mut() as *mut ffi::FrontendHost };
        // SAFETY: no other thread exists yet; the host is fully constructed.
        let reference = unsafe { &*ptr };
        let default_set = reference.default_set();
        let default_rom_dir = reference.default_rom_dir();
        let build_identity = reference.build_identity();
        GAME_BOOT_HOST.store(ptr, Ordering::Release);
        Arc::new(SyncHost {
            host: Arc::new(Mutex::new(HostPtr(ptr))),
            roms: Mutex::new(None),
            default_set,
            default_rom_dir,
            build_identity,
        })
    }

    fn with_ref<T>(&self, f: impl FnOnce(&ffi::FrontendHost) -> T) -> T {
        let guard = self.host.lock().expect("frontend host lock");
        // SAFETY: the mutex serializes every access to the host.
        f(unsafe { &*guard.0 })
    }

    fn with_mut<T>(&self, f: impl FnOnce(Pin<&mut ffi::FrontendHost>) -> T) -> T {
        let mut guard = self.host.lock().expect("frontend host lock");
        // SAFETY: the C++ host is pinned in its stack slot and the mutex serializes access.
        let pinned = unsafe { Pin::new_unchecked(&mut *guard.0) };
        f(pinned)
    }
}

/// Raw video ROM regions kept for the FDP oracle; `Machine::new` drops them after decoding.
struct OracleRoms {
    sprites: Vec<u8>,
    sprites_hi: Vec<u8>,
    tiles: Vec<u8>,
    tiles_hi: Vec<u8>,
}

fn video_config(value: &ffi::VideoConfig) -> RVideoConfig {
    RVideoConfig {
        rotation: value.rotation,
        sprite_lag: value.sprite_lag,
        visible_y: value.visible_y,
        visible_height: value.visible_height,
        extend: value.extend,
        extended_alt_maps: value.extended_alt_maps,
        full_resolution_alt_maps: value.full_resolution_alt_maps,
    }
}

fn out_video_config(value: &RVideoConfig) -> ffi::VideoConfig {
    ffi::VideoConfig {
        rotation: value.rotation,
        sprite_lag: value.sprite_lag,
        visible_y: value.visible_y,
        visible_height: value.visible_height,
        extend: value.extend,
        extended_alt_maps: value.extended_alt_maps,
        full_resolution_alt_maps: value.full_resolution_alt_maps,
    }
}

fn boot_complete(machine: &Machine) -> bool {
    let host = GAME_BOOT_HOST.load(Ordering::Acquire);
    if host.is_null() {
        return false;
    }
    // SAFETY: the pointer is installed once per process for this host's lifetime; the method only
    // reads the game boot predicate.
    unsafe { (*host).game_boot_complete(machine.cpu.as_ptr() as usize, &machine.ram.0[..]) }
}

impl AppHost for SyncHost {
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
        let roms = self
            .with_ref(|host| host.load_roms(&rom_dir.to_string_lossy(), set))
            .map_err(|error| error.to_string())?;
        let assets = Arc::new(OracleRoms {
            sprites: roms.sprites.clone(),
            sprites_hi: roms.sprites_hi.clone(),
            tiles: roms.tiles.clone(),
            tiles_hi: roms.tiles_hi.clone(),
        });
        *self.roms.lock().expect("frontend rom cache lock") = Some(assets);
        Ok(LoadedRomSet {
            config: MachineConfig {
                name: roms.name,
                video: video_config(&roms.video),
                input: InputConfig {
                    dial: roms.dial,
                    six_button: roms.six_button,
                },
                sound_bankswitch: roms.sound_bankswitch,
                sound_driver_layout: roms.sound_driver_layout,
                main: roms.main,
                sprites: roms.sprites,
                sprites_hi: roms.sprites_hi,
                tiles: roms.tiles,
                tiles_hi: roms.tiles_hi,
                sound: roms.sound,
                samples: roms.samples,
                factory_eeprom: roms.factory_eeprom,
            },
            pref_dir: roms.pref_dir,
        })
    }

    fn register_generated(&self, m: &mut Machine) -> Result<(), String> {
        let cpu = f3rt_machine::cpu_abi::cpu_ptr(&mut *m) as usize;
        self.with_ref(|host| host.register_generated(cpu))
            .map_err(|error| error.to_string())?;
        Ok(())
    }

    fn install_game_video(
        &self,
        m: &mut Machine,
        enhancement_overrides: &[String],
        gpu_backend: bool,
    ) -> Result<(), String> {
        let handle = self
            .with_ref(|host| host.make_render_enhancements(enhancement_overrides, gpu_backend))
            .map_err(|error| error.to_string())?;
        let enhancements: Option<Box<dyn f3rt_video::game::SpriteEnhancements>> = if handle == 0 {
            None
        } else {
            // SAFETY: the handle came from `make_render_enhancements` and is consumed once.
            let boxed = unsafe { Box::from_raw(handle as *mut RenderEnhancements) };
            Some(Box::new(boxed.into_inner()))
        };
        let video = m.roms.video;
        m.install_game_video(video, enhancements);
        Ok(())
    }

    fn install_sprite_tracker(
        &self,
        m: &mut Machine,
        enhancement_overrides: &[String],
        gpu_backend: bool,
    ) {
        let writes = self.with_ref(ffi::FrontendHost::sprite_group_writes);
        if writes.is_empty() {
            return;
        }
        let resets = self.with_ref(ffi::FrontendHost::sprite_group_resets);
        let full_detail = self
            .with_ref(|host| host.sprite_groups_full_detail(enhancement_overrides, gpu_backend))
            .unwrap_or(false);
        let writes: Vec<RSpriteGroupWrite> = writes
            .iter()
            .map(|write| RSpriteGroupWrite {
                pc: write.pc,
                base: write.base,
                lane: write.lane,
                group_class: write.group_class,
                shift: write.shift,
                x_offset: write.x_offset,
                y_offset: write.y_offset,
            })
            .collect();
        let resets: Vec<RSpriteGroupReset> = resets
            .iter()
            .map(|reset| RSpriteGroupReset {
                pc: reset.pc,
                base: reset.base,
                offset: reset.offset,
            })
            .collect();
        m.install_sprite_tracker(&writes, &resets, full_detail);
    }

    fn game_boot(&self) -> Option<GameBoot> {
        if !self.with_ref(ffi::FrontendHost::has_game_boot) {
            return None;
        }
        let frame_limit = self.with_ref(ffi::FrontendHost::game_boot_frame_limit);
        Some(GameBoot {
            complete: boot_complete,
            frame_limit,
        })
    }

    fn create_oracle(&self, m: &Machine) -> Option<Box<dyn FrontendOracle + Send>> {
        let roms = self.roms.lock().expect("frontend rom cache lock").clone()?;
        let video = out_video_config(&m.roms.video);
        let initialized = self.with_mut(|host| {
            host.oracle_init(
                &roms.sprites,
                &roms.sprites_hi,
                &roms.tiles,
                &roms.tiles_hi,
                &video,
            )
        });
        if !initialized {
            return None;
        }
        let pixels = NATIVE_WIDTH as usize * m.roms.video.visible_height as usize;
        Some(Box::new(Oracle {
            host: self.host.clone(),
            oracle_pixels: vec![0; pixels],
            composite: vec![0; pixels],
            height: m.roms.video.visible_height,
            frames: 0,
            mismatches: 0,
        }))
    }

    fn list_enhancements(&self) -> String {
        self.with_ref(ffi::FrontendHost::list_enhancements)
    }

    fn profile_configure(
        &self,
        m: &Machine,
        profile_out: &Path,
        watch_log: &Path,
        watch_entries: &[u32],
        indirect_log: &Path,
    ) -> Result<(), String> {
        let profile_out = profile_out.to_string_lossy();
        let watch_log = watch_log.to_string_lossy();
        let indirect_log = indirect_log.to_string_lossy();
        self.with_mut(|host| {
            host.profile_configure(
                &m.roms.main,
                &m.roms.sound,
                &profile_out,
                &watch_log,
                watch_entries,
                &indirect_log,
            )
        })
        .map_err(|error| error.to_string())
    }

    fn profile_tick(&self) {
        self.with_mut(ffi::FrontendHost::profile_tick);
    }

    fn profile_frame(&self, frame: u64) {
        self.with_mut(|host| host.profile_frame(frame));
    }

    fn profile_flush(&self) {
        self.with_mut(ffi::FrontendHost::profile_flush);
    }
}

#[cfg(feature = "gpu")]
impl f3rt_frontend::motion::MotionHost for SyncHost {
    fn create_strict_machine(
        &self,
        rom_dir: &Path,
        set: &str,
        game_video: bool,
    ) -> Result<Machine, String> {
        let loaded = AppHost::load_roms(self, rom_dir, set)?;
        let mut machine = Machine::new(loaded.config)?;
        AppHost::register_generated(self, &mut machine)?;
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

/// Independent FDP oracle driven through the C++ `Video` and compared in Rust.
struct Oracle {
    host: Arc<Mutex<HostPtr>>,
    oracle_pixels: Vec<u32>,
    composite: Vec<u32>,
    height: u32,
    frames: u64,
    mismatches: u64,
}

impl Oracle {
    fn with_mut<T>(
        &mut self,
        f: impl FnOnce(Pin<&mut ffi::FrontendHost>, &mut Vec<u32>) -> T,
    ) -> T {
        let mut guard = self.host.lock().expect("frontend host lock");
        // SAFETY: the C++ host is pinned in its stack slot and the mutex serializes access.
        let pinned = unsafe { Pin::new_unchecked(&mut *guard.0) };
        f(pinned, &mut self.oracle_pixels)
    }
}

impl FrontendOracle for Oracle {
    fn step(&mut self, m: &mut Machine) {
        let palette = &m.palette[..];
        let graphics = &m.graphics[..];
        let control = &m.control[..];
        self.with_mut(|host, pixels| host.oracle_step(palette, graphics, control, pixels));
    }

    fn oracle_pixels(&self) -> &[u32] {
        &self.oracle_pixels
    }

    fn compare_layers(
        &mut self,
        m: &mut Machine,
        frame: u64,
        layer_mask: u32,
    ) -> Result<(), String> {
        let _ = (m, frame, layer_mask);
        Ok(())
    }

    fn compare_composite(
        &mut self,
        snapshot: &RSceneSnapshot,
        m: &Machine,
        frame: u64,
    ) -> Result<(), String> {
        let tile_rows = f3rt_video::game::indexed_compositor::TileRowTable::new(
            m.graphics_assets.playfield_tiles(),
        );
        let mut scratch = f3rt_video::game::indexed_compositor::IndexedScratch::new();
        snapshot.compose(
            f3rt_video::game::indexed_compositor::IndexedOutput {
                pixels: &mut self.composite,
                layout: f3rt_video::game::indexed_compositor::IndexedLayout {
                    stride: NATIVE_WIDTH as usize,
                    format: RVPixelFormat::Argb8888,
                },
            },
            0,
            f3rt_video::game::indexed_compositor::IndexedTiles {
                playfield_rows: &tile_rows,
                playfield_pixels: m.graphics_assets.playfield_tiles(),
                sprite_pixels: m.graphics_assets.sprite_tiles(),
            },
            &mut scratch,
            RVSpriteList::Canonical,
            f3rt_video::game::indexed_compositor::RowExecution::default(),
        )?;
        let mut count = 0u64;
        let mut first = 0usize;
        for (index, (game, oracle)) in self
            .composite
            .iter()
            .zip(self.oracle_pixels.iter())
            .enumerate()
        {
            if game == oracle {
                continue;
            }
            if count == 0 {
                first = index;
            }
            count += 1;
        }
        self.frames += 1;
        self.mismatches += count;
        if count == 0 {
            return Ok(());
        }
        let width = NATIVE_WIDTH as usize;
        Err(format!(
            "Game composite frame {frame}: {count} RGB pixel mismatches; first ({},{}) game=0x{:x} oracle=0x{:x}",
            first % width,
            first / width,
            self.composite[first],
            self.oracle_pixels[first]
        ))
    }

    fn report(&self) -> String {
        if self.frames == 0 {
            return String::new();
        }
        let pixels = NATIVE_WIDTH as u64 * u64::from(self.height);
        format!(
            "VIDEO layer=composite domain={}x{}-RGB sampled_frames={} compared_pixels={} pixel_mismatches={}\n",
            NATIVE_WIDTH,
            self.height,
            self.frames,
            self.frames * pixels,
            self.mismatches
        )
    }

    fn reset(&mut self) {
        let mut guard = self.host.lock().expect("frontend host lock");
        // SAFETY: the C++ host is pinned in its stack slot and the mutex serializes access.
        let pinned = unsafe { Pin::new_unchecked(&mut *guard.0) };
        pinned.oracle_reset();
        self.frames = 0;
        self.mismatches = 0;
    }
}

fn run_frontend(args: &[String], host: Pin<&mut ffi::FrontendHost>) -> i32 {
    let sync = SyncHost::new(host);
    match f3rt_frontend::app::run_frontend(sync.as_ref(), args) {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("f3rt: {error}");
            1
        }
    }
}

#[cfg(feature = "gpu")]
fn run_motion(args: &[String], host: Pin<&mut ffi::FrontendHost>) -> i32 {
    let sync = SyncHost::new(host);
    f3rt_frontend::motion::cmd_motion(args, sync.as_ref())
}

#[cfg(not(feature = "gpu"))]
fn run_motion(_args: &[String], _host: Pin<&mut ffi::FrontendHost>) -> i32 {
    eprintln!("motion needs a build with F3RT_SDL=ON and F3RT_GPU=ON");
    2
}
