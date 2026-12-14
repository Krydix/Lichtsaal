//! Shared SDR video passes. The host owns the decoder and presentation surface.
//! All input and output views must belong to the same wgpu device.
use wgpu::{Device, RenderPipeline, TextureFormat, TextureView};

#[cfg(target_os = "macos")]
pub mod metal;

const SHADER: &str = include_str!("../shaders/video.wgsl");

/// Non-sRGB textures hold already encoded display values. The NV12 target
/// consists of a full-resolution R8 view and a half-resolution RG8 view.
pub enum Target<'a> {
    Bgra(&'a TextureView),
    Nv12 { y: &'a TextureView, uv: &'a TextureView },
}

pub struct Compositor {
    video: RenderPipeline,
    luma: RenderPipeline,
    chroma: RenderPipeline,
    sampler: wgpu::Sampler,
}

impl Compositor {
    pub fn new(device: &Device) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Lichtsaal SDR video"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let pass = |entry, format: TextureFormat| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(entry),
                layout: None,
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("fullscreen"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &[Some(format.into())],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        Self {
            video: pass("video", TextureFormat::Bgra8Unorm),
            luma: pass("luma", TextureFormat::R8Unorm),
            chroma: pass("chroma", TextureFormat::Rg8Unorm),
            sampler: device.create_sampler(&wgpu::SamplerDescriptor {
                min_filter: wgpu::FilterMode::Linear,
                mag_filter: wgpu::FilterMode::Linear,
                ..Default::default()
            }),
        }
    }

    /// Encode into the caller's command stream so that a native presenter can
    /// either batch composition or explicitly fence a cross-queue handoff.
    pub fn encode(&self, device: &Device, encoder: &mut wgpu::CommandEncoder, input: &TextureView, target: Target<'_>) {
        let mut draw = |pipeline: &RenderPipeline, view: &TextureView| {
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Video input"),
                layout: &pipeline.get_bind_group_layout(0),
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(input),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&self.sampler),
                    },
                ],
            });
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Video composition"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.draw(0..3, 0..1);
        };
        match target {
            Target::Bgra(target) => draw(&self.video, target),
            Target::Nv12 { y, uv } => {
                draw(&self.luma, y);
                draw(&self.chroma, uv);
            }
        }
    }
}

#[cfg(test)]
mod tests;
