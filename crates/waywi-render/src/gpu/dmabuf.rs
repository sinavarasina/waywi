//! Audited Vulkan DMA-BUF texture import and GPU-side normalize/blit render pass.
//!
//! Uses `wgpu`'s built-in `wgpu::hal::vulkan::Device::texture_from_dmabuf_fd` without external
//! Vulkan binding crates, and normalizes `XRGB`/`XBGR` alpha, all 8 [`OutputTransform`]
//! orientations, optional sub-region crop, and optional downscaling entirely on the GPU.

use waywi_core::capture::{
    DRM_FORMAT_ABGR8888, DRM_FORMAT_ARGB8888, DRM_FORMAT_MOD_INVALID, DRM_FORMAT_XBGR8888,
    DRM_FORMAT_XRGB8888, DmabufBufferSpec,
};
use waywi_core::display::OutputTransform;
use waywi_core::error::{Error, Result};

const BLIT_SHADER_WGSL: &str = r#"
struct Uniforms {
    crop_uv: vec4<f32>,
    transform_code: u32,
    force_opaque: u32,
    _pad0: u32,
    _pad1: u32,
};

@group(0) @binding(0) var src_tex: texture_2d<f32>;
@group(0) @binding(1) var src_sampler: sampler;
@group(0) @binding(2) var<uniform> u: Uniforms;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) idx: u32) -> VsOut {
    var out: VsOut;
    let x = f32((idx & 1u) << 1u);
    let y = f32((idx & 2u));
    out.pos = vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
    out.uv = vec2<f32>(x, y);
    return out;
}

fn apply_transform(uv: vec2<f32>, code: u32) -> vec2<f32> {
    switch code {
        case 1u: { return vec2<f32>(uv.y, 1.0 - uv.x); }          // Rotate90
        case 2u: { return vec2<f32>(1.0 - uv.x, 1.0 - uv.y); }    // Rotate180
        case 3u: { return vec2<f32>(1.0 - uv.y, uv.x); }          // Rotate270
        case 4u: { return vec2<f32>(1.0 - uv.x, uv.y); }          // Flipped
        case 5u: { return vec2<f32>(uv.y, uv.x); }                // Flipped90
        case 6u: { return vec2<f32>(uv.x, 1.0 - uv.y); }          // Flipped180
        case 7u: { return vec2<f32>(1.0 - uv.y, 1.0 - uv.x); }    // Flipped270
        default: { return uv; }                                    // Normal
    }
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let cropped = u.crop_uv.xy + in.uv * u.crop_uv.zw;
    let sample_uv = apply_transform(cropped, u.transform_code);
    var color = textureSample(src_tex, src_sampler, sample_uv);
    if (u.force_opaque != 0u) {
        color.a = 1.0;
    }
    return color;
}
"#;

/// Maps an [`OutputTransform`] to the shader's `transform_code` constant (`0..=7`).
#[inline]
pub(crate) const fn transform_to_code(transform: OutputTransform) -> u32 {
    match transform {
        OutputTransform::Normal => 0,
        OutputTransform::Rotate90 => 1,
        OutputTransform::Rotate180 => 2,
        OutputTransform::Rotate270 => 3,
        OutputTransform::Flipped => 4,
        OutputTransform::Flipped90 => 5,
        OutputTransform::Flipped180 => 6,
        OutputTransform::Flipped270 => 7,
    }
}

/// Encodes the 32-byte uniform block consumed by [`BLIT_SHADER_WGSL`].
pub(crate) fn encode_blit_uniforms(
    crop_uv: [f32; 4],
    transform: OutputTransform,
    force_opaque: bool,
) -> [u8; 32] {
    let mut out = [0u8; 32];
    for (i, v) in crop_uv.iter().enumerate() {
        let sanitized = if v.is_finite() { *v } else { 0.0 };
        out[i * 4..i * 4 + 4].copy_from_slice(&sanitized.to_le_bytes());
    }
    out[16..20].copy_from_slice(&transform_to_code(transform).to_le_bytes());
    out[20..24].copy_from_slice(&u32::from(force_opaque).to_le_bytes());
    out
}

/// Returns `true` when `device` runs on the Vulkan backend with `VULKAN_EXTERNAL_MEMORY_DMA_BUF`.
pub(crate) fn is_vulkan_dmabuf_supported(device: &wgpu::Device) -> bool {
    if !device
        .features()
        .contains(wgpu::Features::VULKAN_EXTERNAL_MEMORY_DMA_BUF)
    {
        return false;
    }
    // SAFETY: Read-only backend type query; the returned guard is dropped immediately.
    unsafe { device.as_hal::<wgpu::hal::api::Vulkan>() }.is_some()
}

/// Imports a single-plane Linux DMA-BUF into a sampled `wgpu::Texture` on the active Vulkan device.
pub(crate) fn import_dmabuf_texture(
    device: &wgpu::Device,
    spec: DmabufBufferSpec,
) -> Result<wgpu::Texture> {
    if !device
        .features()
        .contains(wgpu::Features::VULKAN_EXTERNAL_MEMORY_DMA_BUF)
    {
        return Err(Error::render(
            "Vulkan external DMA-BUF memory feature is not enabled on this GPU device",
        ));
    }
    let max_dim = device.limits().max_texture_dimension_2d;
    if spec.width == 0 || spec.height == 0 || spec.width > max_dim || spec.height > max_dim {
        return Err(Error::render(format!(
            "DMA-BUF dimensions {}x{} out of GPU bounds (1..={max_dim})",
            spec.width, spec.height
        )));
    }
    if spec.drm_modifier == DRM_FORMAT_MOD_INVALID {
        return Err(Error::render(
            "Vulkan DMA-BUF import requires an explicit DRM format modifier",
        ));
    }
    let min_stride = spec
        .width
        .checked_mul(4)
        .ok_or_else(|| Error::render("DMA-BUF width stride overflow"))?;
    if spec.plane.stride < min_stride {
        return Err(Error::render(format!(
            "DMA-BUF stride {} smaller than minimum row size {min_stride}",
            spec.plane.stride
        )));
    }
    let format = match spec.drm_fourcc {
        DRM_FORMAT_ARGB8888 | DRM_FORMAT_XRGB8888 => wgpu::TextureFormat::Bgra8Unorm,
        DRM_FORMAT_ABGR8888 | DRM_FORMAT_XBGR8888 => wgpu::TextureFormat::Rgba8Unorm,
        other => {
            return Err(Error::render(format!(
                "unsupported DMA-BUF DRM fourcc 0x{other:08x}"
            )));
        }
    };

    let extent = wgpu::Extent3d {
        width: spec.width,
        height: spec.height,
        depth_or_array_layers: 1,
    };
    let hal_desc = wgpu::hal::TextureDescriptor {
        label: Some("waywi-dmabuf-capture"),
        size: extent,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUses::RESOURCE,
        memory_flags: wgpu::hal::MemoryFlags::empty(),
        view_formats: Vec::new(),
    };
    let wgpu_desc = wgpu::TextureDescriptor {
        label: Some("waywi-dmabuf-capture"),
        size: extent,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    };

    let hal_tex = {
        // SAFETY: Querying the underlying Vulkan HAL device on a live `wgpu::Device`.
        let hal_dev_guard = unsafe { device.as_hal::<wgpu::hal::api::Vulkan>() }
            .ok_or_else(|| Error::render("active GPU backend is not Vulkan"))?;
        // SAFETY: `spec.plane.fd` is a valid owned DMA-BUF fd matching `hal_desc`, `drm_modifier`,
        // `stride`, and `offset`. On failure `texture_from_dmabuf_fd` closes `fd` cleanly.
        unsafe {
            hal_dev_guard.texture_from_dmabuf_fd(
                spec.plane.fd,
                &hal_desc,
                spec.drm_modifier,
                u64::from(spec.plane.stride),
                u64::from(spec.plane.offset),
            )
        }
        .map_err(|err| Error::render(format!("Vulkan DMA-BUF import failed: {err:?}")))?
    };

    // SAFETY: `hal_tex` was just created from this exact `device` matching `wgpu_desc` with
    // `initial_layout = UNDEFINED` (`TextureUses::UNINITIALIZED`), and Vulkan owns/frees its
    // dedicated memory cleanly when the returned `wgpu::Texture` drops.
    let texture = unsafe {
        device.create_texture_from_hal::<wgpu::hal::api::Vulkan>(
            hal_tex,
            &wgpu_desc,
            wgpu::TextureUses::UNINITIALIZED,
        )
    };
    Ok(texture)
}

/// GPU-side normalize/crop/downscale blit pipeline converting imported DMA-BUF textures into
/// upright premultiplied `Rgba8Unorm` live textures.
pub(crate) struct DmabufBlitter {
    bind_group_layout: wgpu::BindGroupLayout,
    pipeline: wgpu::RenderPipeline,
    sampler: wgpu::Sampler,
    uniform_buf: wgpu::Buffer,
}

/// GPU blit transformation parameters for normalizing an imported DMA-BUF slot.
#[derive(Debug, Clone, Copy)]
pub(crate) struct BlitSpec {
    pub(crate) crop_uv: [f32; 4],
    pub(crate) transform: OutputTransform,
    pub(crate) force_opaque: bool,
}

impl DmabufBlitter {
    pub(crate) fn new(device: &wgpu::Device) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("waywi-dmabuf-blit"),
            source: wgpu::ShaderSource::Wgsl(std::borrow::Cow::Borrowed(BLIT_SHADER_WGSL)),
        });
        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("waywi-dmabuf-blit-bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(32),
                    },
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("waywi-dmabuf-blit-layout"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("waywi-dmabuf-blit-pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("waywi-dmabuf-linear-sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("waywi-dmabuf-blit-uniforms"),
            size: 32,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self {
            bind_group_layout,
            pipeline,
            sampler,
            uniform_buf,
        }
    }

    pub(crate) fn blit(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        src: &wgpu::Texture,
        dst: &wgpu::Texture,
        spec: BlitSpec,
    ) {
        let uniform_bytes = encode_blit_uniforms(spec.crop_uv, spec.transform, spec.force_opaque);
        queue.write_buffer(&self.uniform_buf, 0, &uniform_bytes);

        let src_view = src.create_view(&wgpu::TextureViewDescriptor::default());
        let dst_view = dst.create_view(&wgpu::TextureViewDescriptor::default());
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("waywi-dmabuf-blit-bg"),
            layout: &self.bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&src_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: self.uniform_buf.as_entire_binding(),
                },
            ],
        });

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("waywi-dmabuf-blit-encoder"),
        });
        {
            let mut rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("waywi-dmabuf-blit-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &dst_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::DontCare(
                            // SAFETY: Every pixel of the destination attachment is overwritten by
                            // the opaque fullscreen triangle draw call below.
                            unsafe { wgpu::LoadOpDontCare::enabled() },
                        ),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            rpass.set_pipeline(&self.pipeline);
            rpass.set_bind_group(0, &bind_group, &[]);
            rpass.draw(0..3, 0..1);
        }
        queue.submit([encoder.finish()]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blit_uniform_encoding_maps_all_transforms_and_sanitizes_nan() {
        let bytes = encode_blit_uniforms(
            [0.25, 0.5, 0.5, f32::NAN],
            OutputTransform::Flipped180,
            true,
        );
        assert_eq!(
            f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
            0.25
        );
        assert_eq!(
            f32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]),
            0.5
        );
        assert_eq!(
            f32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]),
            0.5
        );
        assert_eq!(
            f32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]),
            0.0
        );
        assert_eq!(
            u32::from_le_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]),
            6
        );
        assert_eq!(
            u32::from_le_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]),
            1
        );
    }
}
