//! Owns the native ImGui SDL backend and its context. Backend shutdown precedes context and SDL destruction.

use std::ffi::c_void;
use std::ptr;

use dear_imgui_rs::{Condition, Context, Ui};
#[cfg(feature = "gpu")]
use f3rt_video::gpu::{GpuDevice, OverlayTarget};
use sdl3_sys::everything::*;

#[cfg(feature = "gpu")]
use crate::sdl::Window;
use crate::sdl::{self, Event, Renderer};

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

pub(crate) enum Target {
    Cpu(Renderer),
    #[cfg(feature = "gpu")]
    Gpu {
        window: Window,
        device: GpuDevice,
    },
}

impl Target {
    pub(crate) fn is_gpu(&self) -> bool {
        match self {
            Self::Cpu(_) => false,
            #[cfg(feature = "gpu")]
            Self::Gpu { .. } => true,
        }
    }
}

pub(crate) struct ImGuiSdl3Backend {
    context: Context,
    target: Target,
    frame_pending: bool,
}

impl ImGuiSdl3Backend {
    pub(crate) fn new(target: Target) -> Result<Self, String> {
        let mut context = Context::try_create().map_err(|error| error.to_string())?;
        let _ = context.set_ini_filename(None::<&str>);
        // SAFETY: these handles are owned by `target` for the backend lifetime. Context::create
        // makes the new context current, and the native adapter rolls back partial initialization.
        let live = unsafe {
            match &target {
                Target::Cpu(renderer) => {
                    f3rt_imgui_sdl3_init_for_renderer(renderer.window().as_ptr(), renderer.as_ptr())
                }
                #[cfg(feature = "gpu")]
                Target::Gpu { window, device } => {
                    let format = SDL_GetGPUSwapchainTextureFormat(device.as_ptr(), window.as_ptr());
                    f3rt_imgui_sdl3_init_for_gpu(
                        window.as_ptr(),
                        device.as_ptr(),
                        format.0 as u32,
                        1,
                    )
                }
            }
        };
        if !live {
            return Err(format!(
                "Dear ImGui renderer initialization failed: {}",
                sdl::sdl_error()
            ));
        }
        let backend = Self {
            context,
            target,
            frame_pending: false,
        };
        // dear-imgui-rs 0.23 requires a managed renderer for RendererHasTextures. The adapter
        // clears that flag and we claim the legacy atlas before starting a frame.
        backend
            .context
            .font_atlas()
            .try_claim_legacy_renderer()
            .map_err(|_| "Dear ImGui font atlas already claimed".to_owned())?
            .build();
        Ok(backend)
    }

    pub(crate) fn begin_frame(&mut self) -> &mut Ui {
        self.discard_frame();
        self.frame_pending = true;
        // SAFETY: the backend and current context belong to this window's main-thread session.
        unsafe { f3rt_imgui_sdl3_new_frame(self.target.is_gpu()) };
        self.context.frame()
    }

    pub(crate) fn discard_frame(&mut self) {
        if std::mem::take(&mut self.frame_pending) {
            self.context.end_frame();
        }
    }

    pub(crate) fn process_event(&self, event: &Event) {
        // SAFETY: SDL initialized this event and the adapter borrows it only for the call.
        unsafe { f3rt_imgui_sdl3_process_event(event.raw()) };
    }

    pub(crate) fn render_cpu(&mut self) {
        #[cfg(feature = "gpu")]
        let Target::Cpu(renderer) = &self.target else {
            return;
        };
        #[cfg(not(feature = "gpu"))]
        let Target::Cpu(renderer) = &self.target;
        self.frame_pending = false;
        let frame = self.context.render_legacy();
        let draw_data = frame.draw_data() as *const _ as *mut c_void;
        let renderer = renderer.as_ptr();
        // SAFETY: the renderer is live. The draw borrows data from `frame` only for this call;
        // state changes are restored so the next game draw uses its logical presentation.
        unsafe {
            let (mut width, mut height) = (0, 0);
            let mut mode = SDL_LOGICAL_PRESENTATION_DISABLED;
            SDL_GetRenderLogicalPresentation(renderer, &mut width, &mut height, &mut mode);
            let mut viewport = SDL_Rect::default();
            SDL_GetRenderViewport(renderer, &mut viewport);
            let (mut scale_x, mut scale_y) = (1.0, 1.0);
            SDL_GetRenderScale(renderer, &mut scale_x, &mut scale_y);
            let clipping = SDL_RenderClipEnabled(renderer);
            let mut clip = SDL_Rect::default();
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
    }

    #[cfg(feature = "gpu")]
    pub(crate) fn render_gpu(&mut self, target: OverlayTarget<'_>) -> Result<(), String> {
        let Target::Gpu { device, .. } = &self.target else {
            return Ok(());
        };
        if !target.belongs_to(device) {
            return Err("Dear ImGui overlay belongs to a different GPU device".to_owned());
        }
        self.frame_pending = false;
        let frame = self.context.render_legacy();
        let draw_data = frame.draw_data() as *const _ as *mut c_void;
        let info = SDL_GPUColorTargetInfo {
            texture: target.texture(),
            load_op: SDL_GPU_LOADOP_LOAD,
            store_op: SDL_GPU_STOREOP_STORE,
            ..Default::default()
        };
        // SAFETY: the scoped target is live on this GPU's command buffer, between passes.
        // Draw data is borrowed from `frame`; the render pass is ended before returning.
        unsafe {
            f3rt_imgui_sdl3_prepare_gpu(draw_data, target.command());
            let pass = SDL_BeginGPURenderPass(target.command(), &info, 1, ptr::null());
            if pass.is_null() {
                return Err(sdl::sdl_error());
            }
            f3rt_imgui_sdl3_render_gpu(draw_data, target.command(), pass);
            SDL_EndGPURenderPass(pass);
        }
        Ok(())
    }
}

impl Drop for ImGuiSdl3Backend {
    fn drop(&mut self) {
        self.discard_frame();
        // SAFETY: called exactly once while the current context and native handles are still live.
        unsafe { f3rt_imgui_sdl3_shutdown(self.target.is_gpu()) };
    }
}

pub(crate) fn set_next_window_pos(ui: &Ui, pos: [f32; 2], pivot: [f32; 2], condition: Condition) {
    ui.with_bound_context(|| {
        // SAFETY: the UI's context is bound for the duration of the closure. The Rust window
        // builder does not currently expose the pivot needed for bottom-left positioning.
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
