use crate::egui_cpu::CpuPainter;
#[cfg(feature = "gpu")]
use crate::egui_gpu::GpuPainter;
use crate::egui_input::Platform;
#[cfg(feature = "gpu")]
use crate::sdl::Window;
use crate::sdl::{Event, Renderer};
use egui::epaint::{Mesh, Primitive};
#[cfg(feature = "gpu")]
use f3rt_video::gpu::{GpuDevice, OverlayTarget};
use sdl3_sys::everything::SDL_Rect;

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

enum Painter {
    Cpu(CpuPainter),
    #[cfg(feature = "gpu")]
    Gpu(GpuPainter),
}

#[derive(Default)]
pub(crate) struct PaintFrame {
    pub jobs: Vec<egui::ClippedPrimitive>,
    pub textures: egui::TexturesDelta,
    pub pixels_per_point: f32,
    pub size: [u32; 2],
}

impl PaintFrame {
    fn update(&mut self, context: &egui::Context, output: egui::FullOutput, size: [u32; 2]) {
        // A skipped swapchain acquisition drops geometry, not incremental font uploads.
        self.textures.append(output.textures_delta);
        self.pixels_per_point = output.pixels_per_point;
        self.jobs = context.tessellate(output.shapes, self.pixels_per_point);
        self.size = size;
    }

    pub(crate) fn meshes(&self) -> impl Iterator<Item = (SDL_Rect, &Mesh)> {
        self.jobs.iter().filter_map(|job| {
            let Primitive::Mesh(mesh) = &job.primitive else {
                return None;
            };
            if mesh.indices.is_empty() {
                return None;
            }
            self.clip(job.clip_rect).map(|clip| (clip, mesh))
        })
    }

    fn clip(&self, rect: egui::Rect) -> Option<SDL_Rect> {
        let [width, height] = self.size;
        let pixel = |point: f32, bound: u32| {
            (point * self.pixels_per_point)
                .round()
                .clamp(0.0, bound as f32) as i32
        };
        let x = pixel(rect.min.x, width);
        let y = pixel(rect.min.y, height);
        let w = pixel(rect.max.x, width) - x;
        let h = pixel(rect.max.y, height) - y;
        (w > 0 && h > 0).then_some(SDL_Rect { x, y, w, h })
    }

    fn submitted(&mut self) {
        self.textures.clear();
        self.jobs.clear();
    }
}

pub(crate) struct EguiBackend {
    painter: Painter,
    platform: Platform,
    context: egui::Context,
    frame: PaintFrame,
}

impl EguiBackend {
    pub(crate) fn new(target: Target) -> Result<Self, String> {
        let (painter, window) = match target {
            Target::Cpu(renderer) => {
                let window = renderer.window().clone();
                (Painter::Cpu(CpuPainter::new(renderer)), window)
            }
            #[cfg(feature = "gpu")]
            Target::Gpu { window, device } => {
                (Painter::Gpu(GpuPainter::new(&window, device)?), window)
            }
        };
        let context = egui::Context::default();
        context.options_mut(|options| options.zoom_with_keyboard = false);
        context.style_mut(|style| {
            for font in style.text_styles.values_mut() {
                font.size += 2.0;
            }
            style.spacing.window_margin = egui::Margin::same(16);
            style.spacing.item_spacing = egui::vec2(10.0, 7.0);
            style.spacing.button_padding = egui::vec2(9.0, 4.0);
            style.spacing.slider_width = 150.0;
            style.visuals.weak_text_color = Some(egui::Color32::from_gray(168));
            style.visuals.widgets.noninteractive.fg_stroke.color = egui::Color32::from_gray(222);
        });
        Ok(Self {
            painter,
            platform: Platform::new(window),
            context,
            frame: PaintFrame::default(),
        })
    }

    pub(crate) fn process_event(&mut self, event: &Event) {
        self.platform.process_event(event);
    }

    pub(crate) fn close(&mut self) {
        self.platform.close();
        self.frame.jobs.clear();
    }

    pub(crate) fn draw(&mut self, ui: impl FnMut(&egui::Context)) -> Result<(), String> {
        let size = self.platform.pixel_size()?;
        if size.contains(&0) {
            self.frame.jobs.clear();
            return Ok(());
        }
        let mut output = self.context.run(self.platform.take_input(size), ui);
        self.platform
            .apply(std::mem::take(&mut output.platform_output));
        self.frame.update(&self.context, output, size);
        Ok(())
    }

    pub(crate) fn render_cpu(&mut self) -> Result<(), String> {
        #[cfg(feature = "gpu")]
        let Painter::Cpu(painter) = &mut self.painter else {
            return Err("Expected an SDL renderer for the menu".into());
        };
        #[cfg(not(feature = "gpu"))]
        let Painter::Cpu(painter) = &mut self.painter;
        painter.paint(&self.frame)?;
        self.frame.submitted();
        Ok(())
    }

    #[cfg(feature = "gpu")]
    pub(crate) fn render_gpu(&mut self, target: OverlayTarget<'_>) -> Result<(), String> {
        let Painter::Gpu(painter) = &mut self.painter else {
            return Err("Expected an SDL GPU device for the menu".into());
        };
        painter.paint(target, &self.frame)?;
        self.frame.submitted();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scissor_scales_shared_edges_and_clamps_to_the_drawable() {
        let frame = PaintFrame {
            pixels_per_point: 1.5,
            size: [300, 180],
            ..Default::default()
        };
        let clip = |x0, x1| {
            frame.clip(egui::Rect::from_min_max(
                egui::pos2(x0, -2.0),
                egui::pos2(x1, 125.0),
            ))
        };
        let left = clip(-5.0, 75.0).unwrap();
        let right = clip(75.0, 250.0).unwrap();
        assert_eq!((left.x, left.y, left.w, left.h), (0, 0, 113, 180));
        assert_eq!((right.x, right.w), (113, 187));
        assert!(clip(200.0, 300.0).is_none());
    }

    #[test]
    fn skipped_present_keeps_the_font_atlas_for_the_next_mesh() {
        let context = egui::Context::default();
        let mut frame = PaintFrame::default();
        for text in ["Video", "Audio"] {
            let output = context.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.label(text);
                });
            });
            frame.update(&context, output, [800, 600]);
        }
        let atlas = egui::TextureId::default();
        assert!(frame.jobs.iter().any(|job| matches!(&job.primitive,
            egui::epaint::Primitive::Mesh(mesh) if mesh.texture_id == atlas)));
        assert!(
            frame
                .textures
                .set
                .iter()
                .any(|(id, delta)| *id == atlas && delta.pos.is_none())
        );
        frame.submitted();
        assert!(frame.textures.is_empty());
    }
}
