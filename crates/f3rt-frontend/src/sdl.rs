//! SDL video/events stay on the main thread. Only the thread-safe audio stream crosses into emulation.

use std::collections::HashMap;
use std::ffi::{CStr, CString};
use std::marker::PhantomData;
use std::path::Path;
use std::ptr::{self, NonNull};
use std::rc::Rc;

use sdl3_sys::everything::*;

#[cfg(feature = "gpu")]
use f3rt_video::gpu::{GpuVideo, GpuVideoConfig};

use crate::settings::InputEvent;

pub(crate) fn sdl_error() -> String {
    // SAFETY: SDL_GetError returns a NUL-terminated thread-local string (empty if none).
    unsafe { CStr::from_ptr(SDL_GetError()) }
        .to_string_lossy()
        .into_owned()
}

pub(crate) fn check(ok: bool) -> Result<(), String> {
    if ok { Ok(()) } else { Err(sdl_error()) }
}

fn non_null<T>(ptr: *mut T) -> Result<NonNull<T>, String> {
    NonNull::new(ptr).ok_or_else(sdl_error)
}

fn cstring(text: &str) -> Result<CString, String> {
    CString::new(text).map_err(|_| "String contains NUL".to_owned())
}

pub(crate) struct SdlSession(Rc<Subsystems>);

struct Subsystems(SDL_InitFlags);

impl Drop for Subsystems {
    fn drop(&mut self) {
        // SAFETY: the last owner is on the initializing thread and balances InitSubSystem.
        unsafe { SDL_QuitSubSystem(self.0) };
    }
}

impl SdlSession {
    pub(crate) fn new(gamepads: bool, audio: bool) -> Result<Self, String> {
        let mut flags = SDL_INIT_VIDEO;
        if gamepads {
            flags |= SDL_INIT_GAMEPAD;
        }
        if audio {
            flags |= SDL_INIT_AUDIO;
        }
        // SAFETY: SDL video initialization must run on the main thread.
        if !unsafe { SDL_IsMainThread() } {
            return Err("SDL video must be initialized on the main thread".to_owned());
        }
        // SAFETY: this is the main thread; the matching subsystem reference is released in Drop.
        check(unsafe { SDL_InitSubSystem(flags) })?;
        Ok(Self(Rc::new(Subsystems(flags))))
    }

    #[cfg(feature = "gpu")]
    pub(crate) fn window(
        &self,
        title: &str,
        size: WindowSize,
        resizable: bool,
        high_density: bool,
    ) -> Result<Window, String> {
        let title = cstring(title)?;
        let mut flags = SDL_WindowFlags(0);
        if resizable {
            flags |= SDL_WINDOW_RESIZABLE;
        }
        if high_density {
            flags |= SDL_WINDOW_HIGH_PIXEL_DENSITY;
        }
        // SAFETY: video is initialized on this thread, and title is NUL-terminated.
        let handle = non_null(unsafe {
            SDL_CreateWindow(title.as_ptr(), size.width as i32, size.height as i32, flags)
        })?;
        Ok(Window(Rc::new(WindowOwner {
            handle,
            _sdl: Rc::clone(&self.0),
        })))
    }

    pub(crate) fn renderer(
        &self,
        title: &str,
        size: WindowSize,
        logical: WindowSize,
    ) -> Result<Renderer, String> {
        let title = cstring(title)?;
        let mut window = ptr::null_mut();
        let mut renderer = ptr::null_mut();
        // SAFETY: video is initialized, title is NUL-terminated, and both outputs are writable.
        check(unsafe {
            SDL_CreateWindowAndRenderer(
                title.as_ptr(),
                size.width as i32,
                size.height as i32,
                SDL_WINDOW_RESIZABLE,
                &mut window,
                &mut renderer,
            )
        })?;
        let window = Window(Rc::new(WindowOwner {
            handle: non_null(window)?,
            _sdl: Rc::clone(&self.0),
        }));
        let renderer = Renderer(Rc::new(RendererOwner {
            handle: non_null(renderer)?,
            window,
            logical,
        }));
        // SAFETY: renderer was just created on this thread.
        check(unsafe {
            SDL_SetRenderLogicalPresentation(
                renderer.as_ptr(),
                logical.width as i32,
                logical.height as i32,
                SDL_LOGICAL_PRESENTATION_LETTERBOX,
            )
        })?;
        Ok(renderer)
    }

    #[cfg(feature = "gpu")]
    pub(crate) fn offscreen_gpu(
        &self,
        config: GpuVideoConfig,
        assets: &f3rt_video::GraphicsAssets,
    ) -> Result<GpuVideo, String> {
        // SAFETY: a zero window requests offscreen rendering; the device retains this session.
        unsafe {
            GpuVideo::new(
                0,
                config,
                assets.playfield_tiles(),
                assets.sprite_tiles(),
                Some(self.0.clone()),
            )
        }
    }

    pub(crate) fn poll(&self) -> Option<Event> {
        let mut event = SDL_Event { r#type: 0 };
        // SAFETY: event is writable and SDL event polling runs on the video thread.
        unsafe { SDL_PollEvent(&mut event) }.then_some(Event(event))
    }

    pub(crate) fn driver(&self) -> String {
        // SAFETY: SDL's non-null driver string is static and NUL-terminated.
        unsafe {
            let name = SDL_GetCurrentVideoDriver();
            if name.is_null() {
                String::new()
            } else {
                CStr::from_ptr(name).to_string_lossy().into_owned()
            }
        }
    }

    pub(crate) fn open_gamepad(&self, id: u32) -> Result<Gamepad, String> {
        // SAFETY: gamepads are opened on the event thread. Stale device IDs return null.
        let handle = non_null(unsafe { SDL_OpenGamepad(SDL_JoystickID(id)) })?;
        Ok(Gamepad {
            handle,
            _sdl: Rc::clone(&self.0),
        })
    }

    pub(crate) fn playback(&self, rate: u32, gain: f32) -> Result<AudioStream<'_>, String> {
        let spec = SDL_AudioSpec {
            format: SDL_AUDIO_S16,
            channels: 2,
            freq: rate as i32,
        };
        // SAFETY: both hint strings are static and the stream copies the spec. No native callback.
        let handle = non_null(unsafe {
            SDL_SetHint(SDL_HINT_AUDIO_DEVICE_SAMPLE_FRAMES, c"512".as_ptr());
            SDL_OpenAudioDeviceStream(
                SDL_AUDIO_DEVICE_DEFAULT_PLAYBACK,
                &spec,
                None,
                ptr::null_mut(),
            )
        })?;
        let stream = AudioStream {
            handle,
            _sdl: PhantomData,
        };
        stream.set_gain(gain)?;
        // SAFETY: this stream opened and owns the associated device.
        check(unsafe { SDL_ResumeAudioStreamDevice(stream.handle.as_ptr()) })?;
        Ok(stream)
    }
}

#[derive(Clone, Copy)]
pub(crate) struct WindowSize {
    pub(crate) width: u32,
    pub(crate) height: u32,
}

impl WindowSize {
    pub(crate) fn new(width: u32, height: u32) -> Self {
        Self { width, height }
    }
}

pub(crate) struct DisplayMode {
    pub(crate) refresh_rate: f32,
}

#[derive(Clone)]
pub(crate) struct Window(Rc<WindowOwner>);

struct WindowOwner {
    handle: NonNull<SDL_Window>,
    _sdl: Rc<Subsystems>,
}

impl Drop for WindowOwner {
    fn drop(&mut self) {
        // SAFETY: the last owner releases the SDL window before its subsystem reference.
        unsafe { SDL_DestroyWindow(self.handle.as_ptr()) };
    }
}

impl Window {
    pub(crate) fn as_ptr(&self) -> *mut SDL_Window {
        self.0.handle.as_ptr()
    }

    pub(crate) fn pixel_size(&self) -> Result<WindowSize, String> {
        let (mut width, mut height) = (0, 0);
        // SAFETY: the window is live and both output pointers are writable.
        check(unsafe { SDL_GetWindowSizeInPixels(self.as_ptr(), &mut width, &mut height) })?;
        Ok(WindowSize::new(width.max(0) as u32, height.max(0) as u32))
    }

    pub(crate) fn toggle_fullscreen(&self) -> Result<(), String> {
        // SAFETY: window flag access and mutation run on the owning thread.
        check(unsafe {
            let fullscreen = SDL_GetWindowFlags(self.as_ptr()).0 & SDL_WINDOW_FULLSCREEN.0 != 0;
            SDL_SetWindowFullscreen(self.as_ptr(), !fullscreen)
        })
    }

    pub(crate) fn display_mode(&self) -> Option<DisplayMode> {
        // SAFETY: SDL owns the mode; copy the field before any more video/event calls.
        unsafe {
            SDL_GetCurrentDisplayMode(SDL_GetDisplayForWindow(self.as_ptr()))
                .as_ref()
                .map(|mode| DisplayMode {
                    refresh_rate: mode.refresh_rate,
                })
        }
    }

    #[cfg(feature = "gpu")]
    pub(crate) fn gpu(
        &self,
        config: GpuVideoConfig,
        assets: &f3rt_video::GraphicsAssets,
    ) -> Result<GpuVideo, String> {
        // SAFETY: the device retains this main-thread window and its initialized session.
        unsafe {
            GpuVideo::new(
                self.as_ptr() as usize,
                config,
                assets.playfield_tiles(),
                assets.sprite_tiles(),
                Some(self.0.clone()),
            )
        }
    }
}

#[derive(Clone)]
pub(crate) struct Renderer(Rc<RendererOwner>);

struct RendererOwner {
    handle: NonNull<SDL_Renderer>,
    window: Window,
    logical: WindowSize,
}

impl Drop for RendererOwner {
    fn drop(&mut self) {
        // SAFETY: the renderer is live and retains its window.
        unsafe { SDL_DestroyRenderer(self.handle.as_ptr()) };
    }
}

impl Renderer {
    pub(crate) fn as_ptr(&self) -> *mut SDL_Renderer {
        self.0.handle.as_ptr()
    }

    pub(crate) fn window(&self) -> &Window {
        &self.0.window
    }

    pub(crate) fn create_texture(&self, size: WindowSize, linear: bool) -> Result<Texture, String> {
        // SAFETY: the renderer is live. SDL validates dimensions and returns an owned texture.
        let handle = non_null(unsafe {
            SDL_CreateTexture(
                self.as_ptr(),
                SDL_PIXELFORMAT_ARGB8888,
                SDL_TEXTUREACCESS_STREAMING,
                size.width as i32,
                size.height as i32,
            )
        })?;
        let texture = Texture {
            handle,
            renderer: self.clone(),
            size,
        };
        texture.set_filter(linear)?;
        Ok(texture)
    }

    pub(crate) fn present(&self) -> Result<(), String> {
        // SAFETY: renderer is live and on its owning thread.
        check(unsafe { SDL_RenderPresent(self.as_ptr()) })
    }

    pub(crate) fn read_surface(&self) -> Result<Surface, String> {
        // SAFETY: renderer is live and null selects its current output rectangle.
        non_null(unsafe { SDL_RenderReadPixels(self.as_ptr(), ptr::null()) }).map(Surface)
    }
}

pub(crate) struct Texture {
    handle: NonNull<SDL_Texture>,
    renderer: Renderer,
    size: WindowSize,
}

impl Texture {
    pub(crate) fn set_filter(&self, linear: bool) -> Result<(), String> {
        let mode = if linear {
            SDL_SCALEMODE_LINEAR
        } else {
            SDL_SCALEMODE_NEAREST
        };
        // SAFETY: texture is live and mode is a supported SDL scale mode.
        check(unsafe { SDL_SetTextureScaleMode(self.handle.as_ptr(), mode) })
    }

    pub(crate) fn update(&self, pixels: &[u32]) -> Result<(), String> {
        let width = self.size.width as usize;
        if pixels.len() != width * self.size.height as usize {
            return Err("Pixel count does not match the SDL texture".to_owned());
        }
        // SAFETY: tightly packed ARGB pixels cover the full texture and SDL copies them in the call.
        check(unsafe {
            SDL_UpdateTexture(
                self.handle.as_ptr(),
                ptr::null(),
                pixels.as_ptr().cast(),
                (width * 4) as i32,
            )
        })
    }

    pub(crate) fn draw(&self, rotation: u32) -> Result<(), String> {
        let renderer = self.renderer.as_ptr();
        let texture = self.handle.as_ptr();
        // SAFETY: both handles are live and the texture belongs to this renderer.
        check(unsafe { SDL_RenderClear(renderer) })?;
        if rotation == 0 {
            // SAFETY: null rectangles select the full texture/output.
            check(unsafe { SDL_RenderTexture(renderer, texture, ptr::null(), ptr::null()) })
        } else {
            let logical = self.renderer.0.logical;
            let rotated = SDL_FRect {
                x: (logical.width as f32 - self.size.width as f32) / 2.0,
                y: (logical.height as f32 - self.size.height as f32) / 2.0,
                w: self.size.width as f32,
                h: self.size.height as f32,
            };
            // SAFETY: SDL borrows the destination rectangle only for this call.
            check(unsafe {
                SDL_RenderTextureRotated(
                    renderer,
                    texture,
                    ptr::null(),
                    &rotated,
                    f64::from(rotation),
                    ptr::null(),
                    SDL_FLIP_NONE,
                )
            })
        }
    }
}

impl Drop for Texture {
    fn drop(&mut self) {
        // SAFETY: the renderer is retained until after its texture is destroyed.
        unsafe { SDL_DestroyTexture(self.handle.as_ptr()) };
    }
}

pub(crate) struct Surface(NonNull<SDL_Surface>);

impl Surface {
    pub(crate) fn save_bmp(&self, path: &Path) -> Result<(), String> {
        let path = cstring(&path.to_string_lossy())?;
        // SAFETY: the surface is live and SDL reads the NUL-terminated path during the call.
        check(unsafe { SDL_SaveBMP(self.0.as_ptr(), path.as_ptr()) })
    }

    pub(crate) fn save_png(&self, path: &Path) -> Result<(), String> {
        let path = cstring(&path.to_string_lossy())?;
        // SAFETY: the surface is live and SDL reads the NUL-terminated path during the call.
        check(unsafe { SDL_SavePNG(self.0.as_ptr(), path.as_ptr()) })
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        // SAFETY: the readback surface is independently owned and destroyed once.
        unsafe { SDL_DestroySurface(self.0.as_ptr()) };
    }
}

pub(crate) struct AudioStream<'sdl> {
    handle: NonNull<SDL_AudioStream>,
    _sdl: PhantomData<&'sdl ()>,
}

// SAFETY: SDL's audio-stream API (including destruction) is thread-safe, and the session
// outlives every reference. No callbacks are installed.
unsafe impl Send for AudioStream<'_> {}
// SAFETY: SDL serializes queue/gain/device operations on the stream internally.
unsafe impl Sync for AudioStream<'_> {}

impl AudioStream<'_> {
    pub(crate) fn period_frames(&self, rate: u32) -> Result<u64, String> {
        let mut spec = SDL_AudioSpec::default();
        let mut frames = 0;
        // SAFETY: the stream owns its device and both output arguments are writable.
        check(unsafe {
            SDL_GetAudioDeviceFormat(
                SDL_GetAudioStreamDevice(self.handle.as_ptr()),
                &mut spec,
                &mut frames,
            )
        })?;
        Ok(frames.max(0) as u64 * u64::from(rate) / spec.freq.max(1) as u64)
    }

    pub(crate) fn queued_frames(&self) -> Result<usize, String> {
        // SAFETY: the stream remains live while borrowed.
        let bytes = unsafe { SDL_GetAudioStreamQueued(self.handle.as_ptr()) };
        usize::try_from(bytes)
            .map(|bytes| bytes / 4)
            .map_err(|_| sdl_error())
    }

    pub(crate) fn clear(&self) -> Result<(), String> {
        // SAFETY: the stream remains live while borrowed.
        check(unsafe { SDL_ClearAudioStream(self.handle.as_ptr()) })
    }

    pub(crate) fn put(&self, samples: &[i16]) -> Result<(), String> {
        let bytes = i32::try_from(std::mem::size_of_val(samples))
            .map_err(|_| "SDL audio chunk too large".to_owned())?;
        // SAFETY: SDL copies exactly `bytes` bytes from the borrowed PCM slice.
        check(unsafe {
            SDL_PutAudioStreamData(self.handle.as_ptr(), samples.as_ptr().cast(), bytes)
        })
    }

    pub(crate) fn lead_silence(&self, frames: usize) -> Result<(), String> {
        const SILENCE: [i16; 1024] = [0; 1024];
        let mut remaining = frames;
        while remaining != 0 {
            let chunk = remaining.min(SILENCE.len() / 2);
            self.put(&SILENCE[..chunk * 2])?;
            remaining -= chunk;
        }
        Ok(())
    }

    pub(crate) fn set_ratio(&self, ratio: f32) -> Result<(), String> {
        // SAFETY: the stream remains live while borrowed.
        check(unsafe { SDL_SetAudioStreamFrequencyRatio(self.handle.as_ptr(), ratio) })
    }

    pub(crate) fn set_gain(&self, gain: f32) -> Result<(), String> {
        // SAFETY: the stream remains live while borrowed.
        check(unsafe { SDL_SetAudioStreamGain(self.handle.as_ptr(), gain) })
    }
}

impl Drop for AudioStream<'_> {
    fn drop(&mut self) {
        // SAFETY: this is the last owner; SDL closes the device opened with the stream.
        unsafe { SDL_DestroyAudioStream(self.handle.as_ptr()) };
    }
}

#[derive(Default)]
pub(crate) struct Gamepads(HashMap<u32, Gamepad>);

impl Gamepads {
    pub(crate) fn input(&mut self, sdl: &SdlSession, event: &Event) -> Option<InputEvent> {
        let input = event.input()?;
        match input {
            InputEvent::GamepadAdded { which } => {
                if let std::collections::hash_map::Entry::Vacant(entry) = self.0.entry(which) {
                    match sdl.open_gamepad(which) {
                        Ok(pad) => {
                            entry.insert(pad);
                        }
                        Err(error) => {
                            eprintln!("f3rt: cannot open gamepad {which}: {error}");
                            return None;
                        }
                    }
                }
            }
            InputEvent::GamepadRemoved { which } => {
                self.0.remove(&which);
            }
            _ => {}
        }
        Some(input)
    }
}

pub(crate) struct Gamepad {
    handle: NonNull<SDL_Gamepad>,
    _sdl: Rc<Subsystems>,
}

impl Drop for Gamepad {
    fn drop(&mut self) {
        // SAFETY: this balances the successful open, including for a disconnected device.
        unsafe { SDL_CloseGamepad(self.handle.as_ptr()) };
    }
}

pub(crate) struct Event(SDL_Event);

#[derive(Clone, Copy)]
pub(crate) struct KeyDown {
    pub(crate) scancode: i32,
    pub(crate) repeat: bool,
    pub(crate) alt: bool,
}

impl Event {
    pub(crate) fn raw(&self) -> &SDL_Event {
        &self.0
    }

    fn kind(&self) -> SDL_EventType {
        // SAFETY: every SDL event begins with its Uint32 event type.
        SDL_EventType(unsafe { self.0.r#type })
    }

    pub(crate) fn quit(&self) -> bool {
        self.kind() == SDL_EVENT_QUIT
    }

    pub(crate) fn redraw(&self) -> bool {
        matches!(
            self.kind(),
            SDL_EVENT_WINDOW_EXPOSED | SDL_EVENT_WINDOW_PIXEL_SIZE_CHANGED
        )
    }

    #[cfg(feature = "gpu")]
    pub(crate) fn display_changed(&self) -> bool {
        matches!(
            self.kind(),
            SDL_EVENT_WINDOW_DISPLAY_CHANGED | SDL_EVENT_DISPLAY_CURRENT_MODE_CHANGED
        )
    }

    pub(crate) fn key_down(&self) -> Option<KeyDown> {
        if let Some(InputEvent::Key {
            scancode,
            down: true,
            repeat,
            alt,
        }) = self.input()
        {
            Some(KeyDown {
                scancode,
                repeat,
                alt,
            })
        } else {
            None
        }
    }

    pub(crate) fn is_ui_input(&self) -> bool {
        matches!(
            self.kind(),
            SDL_EVENT_KEY_DOWN
                | SDL_EVENT_KEY_UP
                | SDL_EVENT_TEXT_INPUT
                | SDL_EVENT_MOUSE_BUTTON_DOWN
                | SDL_EVENT_MOUSE_BUTTON_UP
                | SDL_EVENT_MOUSE_MOTION
                | SDL_EVENT_MOUSE_WHEEL
                | SDL_EVENT_GAMEPAD_BUTTON_DOWN
                | SDL_EVENT_GAMEPAD_BUTTON_UP
                | SDL_EVENT_GAMEPAD_AXIS_MOTION
        )
    }

    pub(crate) fn input(&self) -> Option<InputEvent> {
        // SAFETY: SDL initialized the event; each payload is read only under its matching type tag.
        Some(unsafe {
            match self.kind() {
                SDL_EVENT_KEY_DOWN | SDL_EVENT_KEY_UP => {
                    let key = self.0.key;
                    InputEvent::Key {
                        scancode: key.scancode.0,
                        down: key.down,
                        repeat: key.repeat,
                        alt: key.r#mod.0 & SDL_KMOD_ALT.0 != 0,
                    }
                }
                SDL_EVENT_GAMEPAD_BUTTON_DOWN | SDL_EVENT_GAMEPAD_BUTTON_UP => {
                    let button = self.0.gbutton;
                    InputEvent::GamepadButton {
                        which: button.which.0,
                        button: i32::from(button.button),
                        down: button.down,
                    }
                }
                SDL_EVENT_GAMEPAD_AXIS_MOTION => {
                    let axis = self.0.gaxis;
                    InputEvent::GamepadAxis {
                        which: axis.which.0,
                        axis: i32::from(axis.axis),
                        value: axis.value,
                    }
                }
                SDL_EVENT_GAMEPAD_ADDED => InputEvent::GamepadAdded {
                    which: self.0.gdevice.which.0,
                },
                SDL_EVENT_GAMEPAD_REMOVED => InputEvent::GamepadRemoved {
                    which: self.0.gdevice.which.0,
                },
                SDL_EVENT_WINDOW_FOCUS_LOST => InputEvent::WindowFocusLost,
                _ => return None,
            }
        })
    }
}

pub(crate) fn scancode_name(code: i32) -> String {
    // SAFETY: SDL returns a static NUL-terminated string, or null for an unknown code.
    unsafe {
        let raw = SDL_GetScancodeName(SDL_Scancode(code));
        if raw.is_null() {
            String::new()
        } else {
            CStr::from_ptr(raw).to_string_lossy().into_owned()
        }
    }
}
