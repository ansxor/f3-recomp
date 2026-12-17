use std::collections::HashMap;
use std::ffi::CStr;
use std::ptr::{self, NonNull};

use egui::epaint::ImageDelta;
use egui::{Color32, ImageData, TextureFilter, TextureId};
use sdl3_sys::everything::*;

use crate::egui_sdl3::PaintFrame;
use crate::sdl::{Renderer, check, sdl_error};

pub(crate) struct CpuPainter {
    textures: HashMap<TextureId, Texture>,
    vertices: Vec<SDL_Vertex>,
    straight_pixels: Vec<[u8; 4]>,
    software: bool,
    renderer: Renderer,
}

impl CpuPainter {
    pub(crate) fn new(renderer: Renderer) -> Self {
        // SAFETY: the renderer is live, and SDL owns the returned name.
        let software = unsafe {
            let name = SDL_GetRendererName(renderer.as_ptr());
            !name.is_null() && CStr::from_ptr(name) == c"software"
        };
        Self {
            textures: HashMap::new(),
            vertices: Vec::new(),
            straight_pixels: Vec::new(),
            software,
            renderer,
        }
    }

    pub(crate) fn paint(&mut self, frame: &PaintFrame) -> Result<(), String> {
        for (id, delta) in &frame.textures.set {
            self.set_texture(*id, delta)?;
        }
        if !frame.jobs.is_empty() && !frame.size.contains(&0) {
            self.paint_in_pixels(frame)?;
        }
        for id in &frame.textures.free {
            self.textures.remove(id);
        }
        Ok(())
    }

    fn set_texture(&mut self, id: TextureId, delta: &ImageDelta) -> Result<(), String> {
        let ImageData::Color(image) = &delta.image;
        let size = image.size;
        if delta.pos.is_none()
            && self
                .textures
                .get(&id)
                .is_none_or(|texture| texture.size != size)
        {
            let texture = Texture::new(self.renderer.as_ptr(), size, self.software)?;
            self.textures.insert(id, texture);
        }
        let texture = self
            .textures
            .get(&id)
            .ok_or_else(|| format!("Unknown egui texture {id:?}"))?;
        let filter = match delta.options.magnification {
            TextureFilter::Nearest => SDL_SCALEMODE_NEAREST,
            TextureFilter::Linear => SDL_SCALEMODE_LINEAR,
        };
        let pixels = if self.software {
            self.straight_pixels.clear();
            self.straight_pixels
                .extend(image.pixels.iter().map(Color32::to_srgba_unmultiplied));
            self.straight_pixels.as_ptr().cast()
        } else {
            image.pixels.as_ptr().cast()
        };
        let [x, y] = delta.pos.unwrap_or([0, 0]);
        let [w, h] = size;
        if w.checked_mul(h) != Some(image.pixels.len())
            || x > texture.size[0]
            || y > texture.size[1]
            || w > texture.size[0] - x
            || h > texture.size[1] - y
        {
            return Err("Invalid egui texture update bounds".to_owned());
        }
        let rect = SDL_Rect {
            x: x as i32,
            y: y as i32,
            w: w as i32,
            h: h as i32,
        };
        let pitch = i32::try_from(w * 4).map_err(|_| "egui texture pitch exceeds SDL limits")?;
        let handle = texture.handle.as_ptr();
        // SAFETY: the texture is live, and the packed RGBA data covers the update rectangle.
        unsafe {
            check(SDL_SetTextureScaleMode(handle, filter))?;
            check(SDL_UpdateTexture(handle, &rect, pixels, pitch))
        }
    }

    fn paint_in_pixels(&mut self, frame: &PaintFrame) -> Result<(), String> {
        let renderer = self.renderer.as_ptr();
        let view = RenderView::capture(renderer)?;
        let painted = view.use_pixels().and_then(|()| self.draw_meshes(frame));
        painted.and(view.restore())
    }

    fn draw_meshes(&mut self, frame: &PaintFrame) -> Result<(), String> {
        let renderer = self.renderer.as_ptr();
        let scale = frame.pixels_per_point;
        for (clip, mesh) in frame.meshes() {
            let texture = self
                .textures
                .get(&mesh.texture_id)
                .ok_or_else(|| format!("Unknown egui texture {:?}", mesh.texture_id))?;
            let vertex_count =
                i32::try_from(mesh.vertices.len()).map_err(|_| "Too many egui vertices")?;
            let index_count =
                i32::try_from(mesh.indices.len()).map_err(|_| "Too many egui indices")?;
            self.vertices.clear();
            self.vertices.extend(mesh.vertices.iter().map(|vertex| {
                let rgba = if self.software {
                    vertex.color.to_srgba_unmultiplied()
                } else {
                    vertex.color.to_array()
                };
                let [r, g, b, a] = rgba.map(|byte| f32::from(byte) / 255.0);
                SDL_Vertex {
                    position: SDL_FPoint {
                        x: vertex.pos.x * scale,
                        y: vertex.pos.y * scale,
                    },
                    color: SDL_FColor { r, g, b, a },
                    tex_coord: SDL_FPoint {
                        x: vertex.uv.x,
                        y: vertex.uv.y,
                    },
                }
            }));
            // SAFETY: the texture belongs to this renderer; SDL copies the vertices and reads
            // the indices as 32-bit unsigned values.
            unsafe {
                check(SDL_SetRenderClipRect(renderer, &clip))?;
                check(SDL_RenderGeometry(
                    renderer,
                    texture.handle.as_ptr(),
                    self.vertices.as_ptr(),
                    vertex_count,
                    mesh.indices.as_ptr().cast(),
                    index_count,
                ))?;
            }
        }
        Ok(())
    }
}

struct Texture {
    handle: NonNull<SDL_Texture>,
    size: [usize; 2],
}

impl Texture {
    fn new(renderer: *mut SDL_Renderer, size: [usize; 2], software: bool) -> Result<Self, String> {
        let [w, h] = size;
        let w = i32::try_from(w).map_err(|_| "egui texture width exceeds SDL limits")?;
        let h = i32::try_from(h).map_err(|_| "egui texture height exceeds SDL limits")?;
        // SAFETY: the renderer is live and SDL validates the dimensions.
        let handle = NonNull::new(unsafe {
            SDL_CreateTexture(
                renderer,
                SDL_PIXELFORMAT_RGBA32,
                SDL_TEXTUREACCESS_STATIC,
                w,
                h,
            )
        })
        .ok_or_else(sdl_error)?;
        let texture = Self { handle, size };
        // SDL's software triangle rasterizer does not implement premultiplied blending.
        let blend = if software {
            SDL_BLENDMODE_BLEND
        } else {
            SDL_BLENDMODE_BLEND_PREMULTIPLIED
        };
        // SAFETY: this is the live texture just created above.
        check(unsafe { SDL_SetTextureBlendMode(handle.as_ptr(), blend) })?;
        Ok(texture)
    }
}

impl Drop for Texture {
    fn drop(&mut self) {
        // SAFETY: the painter retains the renderer until all its textures have been dropped.
        unsafe { SDL_DestroyTexture(self.handle.as_ptr()) };
    }
}

struct RenderView {
    renderer: *mut SDL_Renderer,
    logical: (i32, i32, SDL_RendererLogicalPresentation),
    scale: (f32, f32),
    viewport: Option<SDL_Rect>,
    clip: Option<SDL_Rect>,
}

impl RenderView {
    fn capture(renderer: *mut SDL_Renderer) -> Result<Self, String> {
        let (mut w, mut h, mut mode) = (0, 0, SDL_LOGICAL_PRESENTATION_DISABLED);
        let (mut sx, mut sy) = (1.0, 1.0);
        let mut viewport = SDL_Rect::default();
        let mut clip = SDL_Rect::default();
        // SAFETY: the renderer is live and every output points to writable storage.
        unsafe {
            check(SDL_GetRenderLogicalPresentation(
                renderer, &mut w, &mut h, &mut mode,
            ))?;
            check(SDL_GetRenderScale(renderer, &mut sx, &mut sy))?;
            check(SDL_GetRenderViewport(renderer, &mut viewport))?;
            check(SDL_GetRenderClipRect(renderer, &mut clip))?;
            Ok(Self {
                renderer,
                logical: (w, h, mode),
                scale: (sx, sy),
                viewport: SDL_RenderViewportSet(renderer).then_some(viewport),
                clip: SDL_RenderClipEnabled(renderer).then_some(clip),
            })
        }
    }

    fn use_pixels(&self) -> Result<(), String> {
        let renderer = self.renderer;
        // SAFETY: the renderer remains live for the entire paint call.
        unsafe {
            check(SDL_SetRenderLogicalPresentation(
                renderer,
                0,
                0,
                SDL_LOGICAL_PRESENTATION_DISABLED,
            ))?;
            check(SDL_SetRenderScale(renderer, 1.0, 1.0))?;
            check(SDL_SetRenderViewport(renderer, ptr::null()))
        }
    }

    fn restore(self) -> Result<(), String> {
        let renderer = self.renderer;
        let (w, h, mode) = self.logical;
        let (sx, sy) = self.scale;
        let viewport = self.viewport.as_ref().map_or(ptr::null(), ptr::from_ref);
        let clip = self.clip.as_ref().map_or(ptr::null(), ptr::from_ref);
        // SAFETY: the renderer is still live, and SDL copies rectangles immediately.
        unsafe {
            check(
                SDL_SetRenderLogicalPresentation(renderer, w, h, mode)
                    & SDL_SetRenderScale(renderer, sx, sy)
                    & SDL_SetRenderViewport(renderer, viewport)
                    & SDL_SetRenderClipRect(renderer, clip),
            )
        }
    }
}
