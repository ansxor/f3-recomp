//! Native SDL GPU painter for egui meshes and textures.

use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::{offset_of, size_of, size_of_val};
use std::ptr::NonNull;

use egui::epaint::Vertex;
use egui::{ImageData, TextureFilter, TextureId, TextureOptions, TextureWrapMode};
use f3rt_video::gpu::{EGUI_FRAG, EGUI_VERT, GpuDevice, OverlayTarget, Shader};
use sdl3_sys::gpu::*;

use crate::egui_sdl3::PaintFrame;
use crate::sdl::{Window, sdl_error};

const VERTEX_PITCH: u32 = size_of::<Vertex>() as u32;
const _: () = assert!(size_of::<Vertex>() == 20);

fn failure(operation: &str) -> String {
    format!("{operation}: {}", sdl_error())
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Uniform {
    transform: [f32; 4],
}

struct TextureEntry {
    handle: *mut SDL_GPUTexture,
    width: u32,
    height: u32,
    sampler: *mut SDL_GPUSampler,
}

struct Buffer<T> {
    handle: *mut T,
    capacity: u32,
}

impl<T> Default for Buffer<T> {
    fn default() -> Self {
        Self {
            handle: std::ptr::null_mut(),
            capacity: 0,
        }
    }
}

impl<T> Buffer<T> {
    fn ensure(
        &mut self,
        device: &GpuDevice,
        needed: u32,
        create: impl FnOnce(u32) -> *mut T,
        release: unsafe extern "C" fn(*mut SDL_GPUDevice, *mut T),
    ) -> Result<(), String> {
        if self.capacity < needed {
            let capacity = needed.max(self.capacity.saturating_mul(2));
            let handle = NonNull::new(create(capacity))
                .ok_or_else(|| failure("Allocate egui GPU buffer"))?;
            if !self.handle.is_null() {
                // SAFETY: the previous allocation belongs to this device. SDL defers release while in flight.
                unsafe { release(device.as_ptr(), self.handle) };
            }
            self.handle = handle.as_ptr();
            self.capacity = capacity;
        }
        Ok(())
    }
}

struct MappedTransfer {
    device: *mut SDL_GPUDevice,
    transfer: *mut SDL_GPUTransferBuffer,
    data: NonNull<c_void>,
    size: usize,
}

impl MappedTransfer {
    fn new(
        device: *mut SDL_GPUDevice,
        transfer: *mut SDL_GPUTransferBuffer,
        size: u32,
    ) -> Result<Self, String> {
        // SAFETY: the device and transfer buffer are live, and cycling keeps in-flight uploads safe.
        let data = unsafe { SDL_MapGPUTransferBuffer(device, transfer, true) };
        let data = NonNull::new(data).ok_or_else(|| failure("Map egui upload transfer buffer"))?;
        Ok(Self {
            device,
            transfer,
            data,
            size: size as usize,
        })
    }

    fn write(&self, offset: usize, bytes: &[u8]) -> Result<(), String> {
        let end = offset
            .checked_add(bytes.len())
            .ok_or_else(|| "Egui upload staging offset overflow".to_owned())?;
        if end > self.size {
            return Err("Egui upload exceeds staging buffer".to_owned());
        }
        // SAFETY: the mapped range was bounds-checked above and writes do not overlap.
        unsafe {
            std::ptr::copy_nonoverlapping(
                bytes.as_ptr(),
                self.data.as_ptr().cast::<u8>().add(offset),
                bytes.len(),
            )
        };
        Ok(())
    }
}

impl Drop for MappedTransfer {
    fn drop(&mut self) {
        // SAFETY: this guard owns the mapping for the live transfer buffer.
        unsafe { SDL_UnmapGPUTransferBuffer(self.device, self.transfer) };
    }
}

struct CopyPass(*mut SDL_GPUCopyPass);

impl CopyPass {
    fn begin(command: *mut SDL_GPUCommandBuffer) -> Result<Self, String> {
        // SAFETY: no other pass is active on this overlay command buffer.
        let pass = NonNull::new(unsafe { SDL_BeginGPUCopyPass(command) })
            .ok_or_else(|| failure("Begin egui GPU copy pass"))?;
        Ok(Self(pass.as_ptr()))
    }
}

impl Drop for CopyPass {
    fn drop(&mut self) {
        // SAFETY: the pass was created by begin and is ended exactly once here.
        unsafe { SDL_EndGPUCopyPass(self.0) };
    }
}

struct RenderPass(*mut SDL_GPURenderPass);

impl RenderPass {
    fn begin(
        command: *mut SDL_GPUCommandBuffer,
        target: *mut SDL_GPUTexture,
    ) -> Result<Self, String> {
        let info = SDL_GPUColorTargetInfo {
            texture: target,
            load_op: SDL_GPU_LOADOP_LOAD,
            store_op: SDL_GPU_STOREOP_STORE,
            ..Default::default()
        };
        // SAFETY: the command buffer has no active pass and the overlay target is live.
        let pass =
            NonNull::new(unsafe { SDL_BeginGPURenderPass(command, &info, 1, std::ptr::null()) })
                .ok_or_else(|| failure("Begin egui GPU render pass"))?;
        Ok(Self(pass.as_ptr()))
    }
}

impl Drop for RenderPass {
    fn drop(&mut self) {
        // SAFETY: the pass was created by begin and is ended exactly once here.
        unsafe { SDL_EndGPURenderPass(self.0) };
    }
}

pub(crate) struct GpuPainter {
    device: GpuDevice,
    pipeline: *mut SDL_GPUGraphicsPipeline,
    vertices: Buffer<SDL_GPUBuffer>,
    indices: Buffer<SDL_GPUBuffer>,
    staging: Buffer<SDL_GPUTransferBuffer>,
    textures: HashMap<TextureId, TextureEntry>,
    samplers: HashMap<TextureOptions, *mut SDL_GPUSampler>,
}

impl GpuPainter {
    pub(crate) fn new(window: &Window, device: GpuDevice) -> Result<Self, String> {
        let device_raw = device.as_ptr();
        // SAFETY: the window is live and claimed by this device.
        let format = unsafe { SDL_GetGPUSwapchainTextureFormat(device_raw, window.as_ptr()) };
        if format == SDL_GPU_TEXTUREFORMAT_INVALID {
            return Err("Egui overlay requires a valid GPU swapchain format".to_owned());
        }
        Ok(Self {
            pipeline: Self::create_pipeline(device_raw, format)?,
            device,
            vertices: Buffer::default(),
            indices: Buffer::default(),
            staging: Buffer::default(),
            textures: HashMap::new(),
            samplers: HashMap::new(),
        })
    }

    fn create_pipeline(
        device: *mut SDL_GPUDevice,
        format: SDL_GPUTextureFormat,
    ) -> Result<*mut SDL_GPUGraphicsPipeline, String> {
        // SAFETY: the device is live.
        let formats = unsafe { SDL_GetGPUShaderFormats(device) };
        let metal = formats.0 & SDL_GPU_SHADERFORMAT_MSL.0 != 0;
        if !metal && formats.0 & SDL_GPU_SHADERFORMAT_SPIRV.0 == 0 {
            return Err("SDL GPU device supports neither MSL nor SPIR-V shaders".to_owned());
        }
        let vertex = create_shader(device, &EGUI_VERT, SDL_GPU_SHADERSTAGE_VERTEX, metal)?;
        let pipeline = create_shader(device, &EGUI_FRAG, SDL_GPU_SHADERSTAGE_FRAGMENT, metal)
            .and_then(|fragment| {
                let pipeline = build_pipeline(device, vertex, fragment, format);
                // SAFETY: pipeline creation has consumed the shader description.
                unsafe { SDL_ReleaseGPUShader(device, fragment) };
                pipeline.ok_or_else(|| failure("Create egui GPU graphics pipeline"))
            });
        // SAFETY: the vertex shader is no longer needed, even on fragment failure.
        unsafe { SDL_ReleaseGPUShader(device, vertex) };
        pipeline
    }

    fn sampler_for(&mut self, options: TextureOptions) -> Result<*mut SDL_GPUSampler, String> {
        if let Some(&sampler) = self.samplers.get(&options) {
            return Ok(sampler);
        }
        let wrap = |mode| match mode {
            TextureWrapMode::ClampToEdge => SDL_GPU_SAMPLERADDRESSMODE_CLAMP_TO_EDGE,
            TextureWrapMode::Repeat => SDL_GPU_SAMPLERADDRESSMODE_REPEAT,
            TextureWrapMode::MirroredRepeat => SDL_GPU_SAMPLERADDRESSMODE_MIRRORED_REPEAT,
        };
        let filter = |mode| match mode {
            TextureFilter::Nearest => SDL_GPU_FILTER_NEAREST,
            TextureFilter::Linear => SDL_GPU_FILTER_LINEAR,
        };
        let info = SDL_GPUSamplerCreateInfo {
            min_filter: filter(options.minification),
            mag_filter: filter(options.magnification),
            mipmap_mode: SDL_GPU_SAMPLERMIPMAPMODE_NEAREST,
            address_mode_u: wrap(options.wrap_mode),
            address_mode_v: wrap(options.wrap_mode),
            address_mode_w: wrap(options.wrap_mode),
            ..Default::default()
        };
        // SAFETY: the device is live and `info` is fully initialized.
        let sampler = unsafe { SDL_CreateGPUSampler(self.device.as_ptr(), &info) };
        if sampler.is_null() {
            return Err(failure("Create egui GPU sampler"));
        }
        self.samplers.insert(options, sampler);
        Ok(sampler)
    }

    fn create_texture(&self, width: u32, height: u32) -> Result<*mut SDL_GPUTexture, String> {
        let info = SDL_GPUTextureCreateInfo {
            r#type: SDL_GPU_TEXTURETYPE_2D,
            format: SDL_GPU_TEXTUREFORMAT_R8G8B8A8_UNORM,
            usage: SDL_GPU_TEXTUREUSAGE_SAMPLER,
            width,
            height,
            layer_count_or_depth: 1,
            num_levels: 1,
            sample_count: SDL_GPU_SAMPLECOUNT_1,
            ..Default::default()
        };
        // SAFETY: the device is live and `info` is fully initialized.
        NonNull::new(unsafe { SDL_CreateGPUTexture(self.device.as_ptr(), &info) })
            .map(|handle| handle.as_ptr())
            .ok_or_else(|| failure("Create egui GPU texture"))
    }

    pub(crate) fn paint(
        &mut self,
        target: OverlayTarget<'_>,
        frame: &PaintFrame,
    ) -> Result<(), String> {
        if !target.belongs_to(&self.device) {
            return Err("Menu target belongs to a different GPU device".into());
        }

        let upload = Upload::layout(frame)?;
        if upload.total != 0 {
            self.reserve(&upload)?;
            let staging =
                MappedTransfer::new(self.device.as_ptr(), self.staging.handle, upload.total)?;
            upload.write(&staging, frame)?;
            drop(staging);
            let copy = CopyPass::begin(target.command())?;
            self.upload_textures(&copy, frame)?;
            if upload.indices != 0 {
                self.upload_meshes(&copy, &upload);
                drop(copy);
                self.draw(target, frame)?;
            }
        }
        for id in &frame.textures.free {
            if let Some(entry) = self.textures.remove(id) {
                // SAFETY: SDL defers release until outstanding draws complete.
                unsafe { SDL_ReleaseGPUTexture(self.device.as_ptr(), entry.handle) };
            }
        }
        Ok(())
    }

    fn reserve(&mut self, upload: &Upload) -> Result<(), String> {
        let device = self.device.as_ptr();
        for (buffer, usage, bytes) in [
            (
                &mut self.vertices,
                SDL_GPU_BUFFERUSAGE_VERTEX,
                upload.vertices,
            ),
            (&mut self.indices, SDL_GPU_BUFFERUSAGE_INDEX, upload.indices),
        ] {
            buffer.ensure(
                &self.device,
                bytes,
                |size| {
                    let info = SDL_GPUBufferCreateInfo {
                        usage,
                        size,
                        ..Default::default()
                    };
                    // SAFETY: the device is live and SDL copies the descriptor.
                    unsafe { SDL_CreateGPUBuffer(device, &info) }
                },
                SDL_ReleaseGPUBuffer,
            )?;
        }
        self.staging.ensure(
            &self.device,
            upload.total,
            |size| {
                let info = SDL_GPUTransferBufferCreateInfo {
                    usage: SDL_GPU_TRANSFERBUFFERUSAGE_UPLOAD,
                    size,
                    ..Default::default()
                };
                // SAFETY: the device is live and SDL copies the descriptor.
                unsafe { SDL_CreateGPUTransferBuffer(device, &info) }
            },
            SDL_ReleaseGPUTransferBuffer,
        )
    }

    fn upload_textures(&mut self, pass: &CopyPass, frame: &PaintFrame) -> Result<(), String> {
        let mut offset = 0;
        for (id, delta) in &frame.textures.set {
            let ImageData::Color(image) = &delta.image;
            let [width, height] = image.size.map(|v| v as u32);
            let sampler = self.sampler_for(delta.options)?;
            if delta.pos.is_none() {
                let handle = self.create_texture(width, height)?;
                if let Some(old) = self.textures.insert(
                    *id,
                    TextureEntry {
                        handle,
                        width,
                        height,
                        sampler,
                    },
                ) {
                    // SAFETY: the replaced texture belongs to this device.
                    unsafe { SDL_ReleaseGPUTexture(self.device.as_ptr(), old.handle) };
                }
            }
            let entry = self
                .textures
                .get_mut(id)
                .ok_or_else(|| format!("Missing egui texture {id:?}"))?;
            entry.sampler = sampler;
            let [x, y] = delta.pos.unwrap_or_default();
            if x > (entry.width.saturating_sub(width)) as usize
                || y > (entry.height.saturating_sub(height)) as usize
                || width > entry.width
                || height > entry.height
            {
                return Err("Menu texture patch exceeds atlas".into());
            }
            let source = SDL_GPUTextureTransferInfo {
                transfer_buffer: self.staging.handle,
                offset,
                pixels_per_row: width,
                rows_per_layer: height,
            };
            let region = SDL_GPUTextureRegion {
                texture: entry.handle,
                x: x as u32,
                y: y as u32,
                w: width,
                h: height,
                d: 1,
                ..Default::default()
            };
            // SAFETY: the staged patch fits the live atlas. Never cycle away its untouched texels.
            unsafe { SDL_UploadToGPUTexture(pass.0, &source, &region, false) };
            offset += width * height * 4;
        }
        Ok(())
    }

    fn upload_meshes(&self, pass: &CopyPass, upload: &Upload) {
        for (buffer, offset, size) in [
            (self.vertices.handle, upload.textures, upload.vertices),
            (
                self.indices.handle,
                upload.textures + upload.vertices,
                upload.indices,
            ),
        ] {
            let src = SDL_GPUTransferBufferLocation {
                transfer_buffer: self.staging.handle,
                offset,
            };
            let dst = SDL_GPUBufferRegion {
                buffer,
                offset: 0,
                size,
            };
            // SAFETY: reserve allocated both ranges, and each upload replaces the whole stream.
            unsafe { SDL_UploadToGPUBuffer(pass.0, &src, &dst, true) };
        }
    }

    fn draw(&self, target: OverlayTarget<'_>, frame: &PaintFrame) -> Result<(), String> {
        let [width, height] = frame.size;
        let scale = 2.0 * frame.pixels_per_point;
        let uniform = Uniform {
            transform: [scale / width as f32, -scale / height as f32, -1.0, 1.0],
        };
        let pass = RenderPass::begin(target.command(), target.texture())?;
        let vertices = SDL_GPUBufferBinding {
            buffer: self.vertices.handle,
            offset: 0,
        };
        let indices = SDL_GPUBufferBinding {
            buffer: self.indices.handle,
            offset: 0,
        };
        // SAFETY: the target and the uploaded buffers belong to this device; the uniform is copied.
        unsafe {
            SDL_PushGPUVertexUniformData(
                target.command(),
                0,
                std::ptr::from_ref(&uniform).cast(),
                size_of::<Uniform>() as u32,
            );
            SDL_BindGPUGraphicsPipeline(pass.0, self.pipeline);
            SDL_BindGPUVertexBuffers(pass.0, 0, &vertices, 1);
            SDL_BindGPUIndexBuffer(pass.0, &indices, SDL_GPU_INDEXELEMENTSIZE_32BIT);
        }
        let (mut index, mut vertex) = (0, 0);
        for (clip, mesh) in frame.meshes() {
            let entry = self
                .textures
                .get(&mesh.texture_id)
                .ok_or_else(|| format!("Missing egui texture {:?}", mesh.texture_id))?;
            let binding = SDL_GPUTextureSamplerBinding {
                texture: entry.handle,
                sampler: entry.sampler,
            };
            let count = mesh.indices.len() as u32;
            // SAFETY: the same mesh order is used for packing the two streams and issuing draws.
            unsafe {
                SDL_SetGPUScissor(pass.0, &clip);
                SDL_BindGPUFragmentSamplers(pass.0, 0, &binding, 1);
                SDL_DrawGPUIndexedPrimitives(pass.0, count, 1, index, vertex, 0);
            }
            index += count;
            vertex += mesh.vertices.len() as i32;
        }
        Ok(())
    }
}

impl Drop for GpuPainter {
    fn drop(&mut self) {
        let device = self.device.as_ptr();
        // SAFETY: the painter retains the device and uniquely owns these SDL resources.
        unsafe {
            for entry in self.textures.values() {
                SDL_ReleaseGPUTexture(device, entry.handle);
            }
            for &sampler in self.samplers.values() {
                SDL_ReleaseGPUSampler(device, sampler);
            }
            for buffer in [&self.vertices, &self.indices] {
                if !buffer.handle.is_null() {
                    SDL_ReleaseGPUBuffer(device, buffer.handle);
                }
            }
            if !self.staging.handle.is_null() {
                SDL_ReleaseGPUTransferBuffer(device, self.staging.handle);
            }
            SDL_ReleaseGPUGraphicsPipeline(device, self.pipeline);
        }
    }
}

struct Upload {
    textures: u32,
    vertices: u32,
    indices: u32,
    total: u32,
}

impl Upload {
    fn layout(frame: &PaintFrame) -> Result<Self, String> {
        let mut textures = 0;
        for (_, delta) in &frame.textures.set {
            let ImageData::Color(image) = &delta.image;
            let [w, h] = image.size;
            if w == 0 || h == 0 || w.checked_mul(h) != Some(image.pixels.len()) {
                return Err("Invalid menu texture size".into());
            }
            textures += size_of_val(image.pixels.as_slice());
        }
        let (mut vertices, mut indices) = (0, 0);
        for (_, mesh) in frame.meshes() {
            vertices += size_of_val(mesh.vertices.as_slice());
            indices += size_of_val(mesh.indices.as_slice());
        }
        let total = u32::try_from(textures + vertices + indices)
            .map_err(|_| "Menu upload exceeds SDL limits")?;
        Ok(Self {
            textures: textures as u32,
            vertices: vertices as u32,
            indices: indices as u32,
            total,
        })
    }

    fn write(&self, staging: &MappedTransfer, frame: &PaintFrame) -> Result<(), String> {
        let mut offset = 0;
        for (_, delta) in &frame.textures.set {
            let ImageData::Color(image) = &delta.image;
            let pixels = bytemuck::cast_slice(&image.pixels);
            staging.write(offset, pixels)?;
            offset += pixels.len();
        }
        let mut index = offset + self.vertices as usize;
        for (_, mesh) in frame.meshes() {
            let vertices = bytemuck::cast_slice(&mesh.vertices);
            let indices = bytemuck::cast_slice(&mesh.indices);
            staging.write(offset, vertices)?;
            staging.write(index, indices)?;
            offset += vertices.len();
            index += indices.len();
        }
        Ok(())
    }
}

fn create_shader(
    device: *mut SDL_GPUDevice,
    shader: &Shader,
    stage: SDL_GPUShaderStage,
    metal: bool,
) -> Result<*mut SDL_GPUShader, String> {
    let code = if metal { shader.msl } else { shader.spirv };
    if code.is_empty() {
        return Err("Egui GPU shaders are not embedded in this build".to_owned());
    }
    let info = SDL_GPUShaderCreateInfo {
        code_size: code.len(),
        code: code.as_ptr(),
        entrypoint: if metal {
            shader.msl_entry.as_ptr()
        } else {
            c"main".as_ptr()
        },
        format: if metal {
            SDL_GPU_SHADERFORMAT_MSL
        } else {
            SDL_GPU_SHADERFORMAT_SPIRV
        },
        stage,
        num_samplers: shader.samplers,
        num_storage_buffers: shader.buffers,
        num_uniform_buffers: shader.uniforms,
        ..Default::default()
    };
    // SAFETY: `info` borrows static shader bytes for the duration of the call.
    let shader = unsafe { SDL_CreateGPUShader(device, &info) };
    NonNull::new(shader)
        .map(|handle| handle.as_ptr())
        .ok_or_else(|| failure("Create egui GPU shader"))
}

fn build_pipeline(
    device: *mut SDL_GPUDevice,
    vertex: *mut SDL_GPUShader,
    fragment: *mut SDL_GPUShader,
    format: SDL_GPUTextureFormat,
) -> Option<*mut SDL_GPUGraphicsPipeline> {
    let vertex_buffers = [SDL_GPUVertexBufferDescription {
        slot: 0,
        pitch: VERTEX_PITCH,
        input_rate: SDL_GPU_VERTEXINPUTRATE_VERTEX,
        ..Default::default()
    }];
    let attributes = [
        SDL_GPUVertexAttribute {
            location: 0,
            buffer_slot: 0,
            format: SDL_GPU_VERTEXELEMENTFORMAT_FLOAT2,
            offset: offset_of!(Vertex, pos) as u32,
        },
        SDL_GPUVertexAttribute {
            location: 1,
            buffer_slot: 0,
            format: SDL_GPU_VERTEXELEMENTFORMAT_FLOAT2,
            offset: offset_of!(Vertex, uv) as u32,
        },
        SDL_GPUVertexAttribute {
            location: 2,
            buffer_slot: 0,
            format: SDL_GPU_VERTEXELEMENTFORMAT_UBYTE4_NORM,
            offset: offset_of!(Vertex, color) as u32,
        },
    ];
    let blend = SDL_GPUColorTargetBlendState {
        src_color_blendfactor: SDL_GPU_BLENDFACTOR_ONE,
        dst_color_blendfactor: SDL_GPU_BLENDFACTOR_ONE_MINUS_SRC_ALPHA,
        color_blend_op: SDL_GPU_BLENDOP_ADD,
        src_alpha_blendfactor: SDL_GPU_BLENDFACTOR_ONE,
        dst_alpha_blendfactor: SDL_GPU_BLENDFACTOR_ONE_MINUS_SRC_ALPHA,
        alpha_blend_op: SDL_GPU_BLENDOP_ADD,
        color_write_mask: SDL_GPU_COLORCOMPONENT_R
            | SDL_GPU_COLORCOMPONENT_G
            | SDL_GPU_COLORCOMPONENT_B
            | SDL_GPU_COLORCOMPONENT_A,
        enable_blend: true,
        enable_color_write_mask: true,
        ..Default::default()
    };
    let targets = [SDL_GPUColorTargetDescription {
        format,
        blend_state: blend,
    }];
    let info = SDL_GPUGraphicsPipelineCreateInfo {
        vertex_shader: vertex,
        fragment_shader: fragment,
        vertex_input_state: SDL_GPUVertexInputState {
            vertex_buffer_descriptions: vertex_buffers.as_ptr(),
            num_vertex_buffers: 1,
            vertex_attributes: attributes.as_ptr(),
            num_vertex_attributes: attributes.len() as u32,
        },
        primitive_type: SDL_GPU_PRIMITIVETYPE_TRIANGLELIST,
        rasterizer_state: SDL_GPURasterizerState {
            fill_mode: SDL_GPU_FILLMODE_FILL,
            cull_mode: SDL_GPU_CULLMODE_NONE,
            enable_depth_clip: false,
            ..Default::default()
        },
        multisample_state: SDL_GPUMultisampleState {
            sample_count: SDL_GPU_SAMPLECOUNT_1,
            ..Default::default()
        },
        depth_stencil_state: SDL_GPUDepthStencilState {
            enable_depth_test: false,
            enable_depth_write: false,
            enable_stencil_test: false,
            ..Default::default()
        },
        target_info: SDL_GPUGraphicsPipelineTargetInfo {
            color_target_descriptions: targets.as_ptr(),
            num_color_targets: 1,
            ..Default::default()
        },
        ..Default::default()
    };
    // SAFETY: `info` borrows the local arrays and the live shaders for this call only.
    NonNull::new(unsafe { SDL_CreateGPUGraphicsPipeline(device, &info) })
        .map(|handle| handle.as_ptr())
}
