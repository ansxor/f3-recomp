//! Safe Rust ownership of the Dear ImGui SDL3 platform + renderer backends.
//!
//! All C++/FFI work lives in [`ffi`](self) and in `csrc/imgui_sdl3_adapter.cpp`; every other
//! module in this crate (notably `ui.rs`) uses only this safe surface.
//!
//! The backend drives a **legacy font atlas**: `dear-imgui-rs` (0.23) refuses to start a frame
//! while `ImGuiBackendFlags_RendererHasTextures` is set unless a managed renderer consumer was
//! installed, whereas the upstream SDL3 backends upload texture requests from
//! `RenderDrawData`. The adapter clears that flag during initialization, and [`prepare_legacy_font_atlas`]
//! claims the atlas' legacy mode and builds it, which keeps both layers consistent.

#![cfg(has_imgui_sdl3_backend)]
// Host-owned SDL handles are passed in C-ABI style; validating them is the caller's job.
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::ffi::{CStr, c_void};
use std::ptr;

use dear_imgui_rs::{Condition, Context, Ui};
use sdl3_sys::everything::*;

unsafe extern "C" {
    fn f3rt_imgui_sdl3_init_for_renderer(
        window: *mut SDL_Window,
        renderer: *mut SDL_Renderer,
    ) -> bool;
    #[cfg(feature = "gpu")]
    fn f3rt_imgui_sdl3_init_for_gpu(
        window: *mut SDL_Window,
        device: *mut SDL_GPUDevice,
        color_format: u32,
        msaa: u8,
    ) -> bool;
    fn f3rt_imgui_sdl3_shutdown(is_gpu: bool);
    fn f3rt_imgui_sdl3_process_event(event: *const SDL_Event) -> bool;
    fn f3rt_imgui_sdl3_new_frame(is_gpu: bool);
    fn f3rt_imgui_sdl3_render_renderer(draw_data: *mut c_void, renderer: *mut SDL_Renderer);
    #[cfg(feature = "gpu")]
    fn f3rt_imgui_sdl3_prepare_gpu(draw_data: *mut c_void, command: *mut SDL_GPUCommandBuffer);
    #[cfg(feature = "gpu")]
    fn f3rt_imgui_sdl3_render_gpu(
        draw_data: *mut c_void,
        command: *mut SDL_GPUCommandBuffer,
        pass: *mut SDL_GPURenderPass,
    );
}

/// A keyboard event the UI can act on.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct KeyDown {
    pub scancode: SDL_Scancode,
    pub repeat: bool,
}

/// One renderer backend, initialized against the process-wide [`Context`].
///
/// Dropping the value shuts the native backends down; [`ImGuiSdl3Backend::shutdown`] makes this
/// explicit and is required before the owning [`Context`] is dropped.
pub struct ImGuiSdl3Backend {
    window: *mut SDL_Window,
    renderer: *mut SDL_Renderer,
    #[cfg(feature = "gpu")]
    device: *mut SDL_GPUDevice,
    is_gpu: bool,
    live: bool,
}

impl ImGuiSdl3Backend {
    /// Initializes the SDL3 platform backend plus the SDL_Renderer3 renderer backend.
    pub fn new_for_renderer(
        window: *mut SDL_Window,
        renderer: *mut SDL_Renderer,
    ) -> Option<ImGuiSdl3Backend> {
        if window.is_null() || renderer.is_null() {
            return None;
        }
        // SAFETY: both handles are owned by the caller and valid for the backend lifetime.
        let ok = unsafe { f3rt_imgui_sdl3_init_for_renderer(window, renderer) };
        ok.then_some(ImGuiSdl3Backend {
            window,
            renderer,
            #[cfg(feature = "gpu")]
            device: ptr::null_mut(),
            is_gpu: false,
            live: true,
        })
    }

    /// Initializes the SDL3 platform backend plus the SDLGPU3 renderer backend.
    ///
    /// The swapchain color format is queried from SDL, matching `ui.cpp`.
    #[cfg(feature = "gpu")]
    pub fn new_for_gpu(
        window: *mut SDL_Window,
        device: *mut SDL_GPUDevice,
        msaa: u8,
    ) -> Option<ImGuiSdl3Backend> {
        if window.is_null() || device.is_null() {
            return None;
        }
        // SAFETY: valid handles; the query only reads the window's swapchain format.
        let color_format = unsafe { SDL_GetGPUSwapchainTextureFormat(device, window) };
        let ok =
            unsafe { f3rt_imgui_sdl3_init_for_gpu(window, device, color_format.0 as u32, msaa) };
        ok.then_some(ImGuiSdl3Backend {
            window,
            renderer: ptr::null_mut(),
            device,
            is_gpu: true,
            live: true,
        })
    }

    /// Claims the legacy renderer mode for the owned font atlas and builds it.
    ///
    /// Must run after backend initialization (so the renderer flag is known) and before the first
    /// [`ImGuiSdl3Backend::begin_frame`].
    pub fn prepare_legacy_font_atlas(ctx: &mut Context) {
        let legacy = ctx
            .font_atlas()
            .try_claim_legacy_renderer()
            .expect("Dear ImGui font atlas already claimed by a managed renderer");
        legacy.build();
    }

    /// Runs the renderer/platform `NewFrame` hooks, then starts a `dear-imgui-rs` frame.
    ///
    /// The returned [`Ui`] borrows the context; drop it (end the scope) before rendering.
    pub fn begin_frame<'ctx>(&mut self, ctx: &'ctx mut Context) -> &'ctx mut Ui {
        // SAFETY: live backend initialized for this context; the platform backend sets
        // io.DisplaySize/DeltaTime, which `Context::frame` requires.
        unsafe { f3rt_imgui_sdl3_new_frame(self.is_gpu) };
        ctx.frame()
    }

    /// Forwards one SDL event to the platform backend.
    pub fn process_event(&self, event: &SDL_Event) -> bool {
        if !self.live {
            return false;
        }
        // SAFETY: the event pointer is valid for the duration of the call.
        unsafe { f3rt_imgui_sdl3_process_event(event) }
    }

    /// Renders the current frame through the SDL_Renderer3 backend.
    ///
    /// Temporarily disables SDL logical presentation, viewport, scale, and clipping so the UI uses
    /// window coordinates, then restores the previous renderer state. This mirrors
    /// `FrontendUi::render_cpu` in `runtime/frontend/ui.cpp`.
    pub fn render_cpu(&mut self, ctx: &mut Context) {
        if !self.live || self.renderer.is_null() {
            return;
        }
        let frame = ctx.render_legacy();
        let draw_data = frame.draw_data() as *const _ as *mut c_void;
        // SAFETY: SDL renderer state is queried/restored around the draw; `draw_data` remains
        // valid for the lifetime of `frame`, which outlives this block.
        unsafe {
            let renderer = self.renderer;
            let mut width = 0;
            let mut height = 0;
            let mut mode = SDL_LOGICAL_PRESENTATION_DISABLED;
            SDL_GetRenderLogicalPresentation(renderer, &mut width, &mut height, &mut mode);

            let mut viewport = SDL_Rect {
                x: 0,
                y: 0,
                w: 0,
                h: 0,
            };
            SDL_GetRenderViewport(renderer, &mut viewport);

            let mut scale_x = 1.0f32;
            let mut scale_y = 1.0f32;
            SDL_GetRenderScale(renderer, &mut scale_x, &mut scale_y);

            let clipping = SDL_RenderClipEnabled(renderer);
            let mut clip = SDL_Rect {
                x: 0,
                y: 0,
                w: 0,
                h: 0,
            };
            SDL_GetRenderClipRect(renderer, &mut clip);

            SDL_SetRenderLogicalPresentation(renderer, 0, 0, SDL_LOGICAL_PRESENTATION_DISABLED);
            SDL_SetRenderViewport(renderer, ptr::null());
            SDL_SetRenderScale(renderer, 1.0, 1.0);
            SDL_SetRenderClipRect(renderer, ptr::null());

            f3rt_imgui_sdl3_render_renderer(draw_data, renderer);

            SDL_SetRenderLogicalPresentation(renderer, width, height, mode);
            SDL_SetRenderViewport(renderer, &viewport);
            SDL_SetRenderScale(renderer, scale_x, scale_y);
            SDL_SetRenderClipRect(renderer, if clipping { &clip } else { ptr::null() });
        }
        drop(frame);
    }

    /// Draws the current frame on top of `target` inside its own load-preserving render pass.
    ///
    /// Mirrors `FrontendUi::render_gpu` in `runtime/frontend/ui.cpp`.
    #[cfg(feature = "gpu")]
    pub fn render_gpu(
        &mut self,
        ctx: &mut Context,
        command: *mut SDL_GPUCommandBuffer,
        target: *mut SDL_GPUTexture,
        _width: u32,
        _height: u32,
    ) {
        if !self.live || self.device.is_null() || command.is_null() || target.is_null() {
            return;
        }
        let frame = ctx.render_legacy();
        let draw_data = frame.draw_data() as *const _ as *mut c_void;
        // SAFETY: command buffer/target are owned by the caller's GPU frame; the render pass is
        // ended before returning and `draw_data` outlives it via `frame`.
        unsafe {
            f3rt_imgui_sdl3_prepare_gpu(draw_data, command);
            let info = SDL_GPUColorTargetInfo {
                texture: target,
                load_op: SDL_GPU_LOADOP_LOAD,
                store_op: SDL_GPU_STOREOP_STORE,
                ..Default::default()
            };
            let pass = SDL_BeginGPURenderPass(command, &info, 1, ptr::null());
            if pass.is_null() {
                drop(frame);
                panic!("Dear ImGui GPU overlay render pass failed");
            }
            f3rt_imgui_sdl3_render_gpu(draw_data, command, pass);
            SDL_EndGPURenderPass(pass);
        }
        drop(frame);
    }

    /// No-op GPU overlay entry point for `sdl`-only builds.
    #[cfg(not(feature = "gpu"))]
    pub fn render_gpu(
        &mut self,
        _ctx: &mut Context,
        _command: *mut c_void,
        _target: *mut c_void,
        _width: u32,
        _height: u32,
    ) {
    }

    /// Shuts the native backends down. Idempotent.
    pub fn shutdown(&mut self) {
        if !self.live {
            return;
        }
        // SAFETY: called once while the owning Context is still alive.
        unsafe { f3rt_imgui_sdl3_shutdown(self.is_gpu) };
        self.live = false;
    }

    pub fn is_gpu(&self) -> bool {
        self.is_gpu
    }

    pub fn window(&self) -> *mut SDL_Window {
        self.window
    }
}

impl Drop for ImGuiSdl3Backend {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Sets the next window position with an explicit pivot (e.g. bottom-left for corner overlays).
///
/// `dear-imgui-rs` 0.23 always uses a `(0, 0)` pivot in its window builder, so corner-positioned
/// overlays call the C API directly here, with the context bound by [`Ui::with_bound_context`].
pub fn set_next_window_pos(ui: &Ui, pos: [f32; 2], pivot: [f32; 2], condition: Condition) {
    ui.with_bound_context(|| {
        // SAFETY: the UI's context is bound for the duration of the closure.
        unsafe {
            dear_imgui_sys::igSetNextWindowPos(
                dear_imgui_sys::ImVec2_c {
                    x: pos[0],
                    y: pos[1],
                },
                condition as i32,
                dear_imgui_sys::ImVec2_c {
                    x: pivot[0],
                    y: pivot[1],
                },
            );
        }
    });
}

/// Returns the keyboard event when `event` is a key press (including repeats).
pub fn key_down(event: &SDL_Event) -> Option<KeyDown> {
    // SAFETY: the union is read through the member matching its tag.
    let key = unsafe {
        if SDL_EVENT_KEY_DOWN.0 != event.r#type {
            return None;
        }
        &event.key
    };
    Some(KeyDown {
        scancode: key.scancode,
        repeat: key.repeat,
    })
}

/// True for the SDL event kinds the open UI consumes from the application.
pub fn is_ui_input_event(event: &SDL_Event) -> bool {
    let event_type = unsafe { event.r#type };
    [
        SDL_EVENT_KEY_DOWN,
        SDL_EVENT_KEY_UP,
        SDL_EVENT_TEXT_INPUT,
        SDL_EVENT_MOUSE_BUTTON_DOWN,
        SDL_EVENT_MOUSE_BUTTON_UP,
        SDL_EVENT_MOUSE_MOTION,
        SDL_EVENT_MOUSE_WHEEL,
        SDL_EVENT_GAMEPAD_BUTTON_DOWN,
        SDL_EVENT_GAMEPAD_BUTTON_UP,
        SDL_EVENT_GAMEPAD_AXIS_MOTION,
    ]
    .iter()
    .any(|kind| kind.0 == event_type)
}

/// Extracts a gamepad binding candidate: `(button, axis, direction)`.
///
/// Buttons use `button >= 0, axis == -1`; axes use `button == -1, axis >= 0` with the direction
/// encoded in `direction`.
pub fn gamepad_capture_event(event: &SDL_Event) -> Option<(i32, i32, i32)> {
    // SAFETY: the union is read through the member matching its tag.
    unsafe {
        let event_type = event.r#type;
        if SDL_EVENT_GAMEPAD_BUTTON_DOWN.0 == event_type {
            return Some((event.gbutton.button as i32, -1, 1));
        }
        if SDL_EVENT_GAMEPAD_AXIS_MOTION.0 == event_type {
            let value = event.gaxis.value;
            if value.unsigned_abs() > 16000 {
                return Some((-1, event.gaxis.axis as i32, if value > 0 { 1 } else { -1 }));
            }
        }
    }
    None
}

/// Human-readable SDL scancode name, or an empty string for unknown codes.
pub fn scancode_name(code: SDL_Scancode) -> String {
    // SAFETY: SDL owns the returned static string.
    let raw = unsafe { SDL_GetScancodeName(code) };
    if raw.is_null() {
        return String::new();
    }
    // SAFETY: SDL guarantees a NUL-terminated string.
    unsafe { CStr::from_ptr(raw) }
        .to_string_lossy()
        .into_owned()
}
