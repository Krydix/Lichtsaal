//! Import CoreVideo planes on wgpu's own Metal device. GPUI reads the finished
//! NV12 buffer on a different command queue, so publication must be fenced.
use crate::{Compositor, Target};
use anyhow::{Context, Result, ensure};
use objc2_core_foundation::{CFDictionary, CFNumber, CFRetained};
use objc2_core_video::*;
use objc2_metal::{MTLPixelFormat, MTLTexture, MTLTextureType, MTLTextureUsage};
use std::{
    ptr::{self, NonNull},
    sync::{Arc, OnceLock},
    time::Duration,
};
use wgpu::{TextureFormat, TextureUsages, TextureUses, hal::api::Metal};

pub struct Bridge {
    device: wgpu::Device,
    queue: wgpu::Queue,
    cache: CFRetained<CVMetalTextureCache>,
    compositor: Compositor,
    failure: Arc<OnceLock<String>>,
}

// CoreVideo requires the CVMetalTexture (not just the MTLTexture) to live
// through GPU completion. Keep both the mapping and its pixel buffer alive
// even when a timed-out submission outlives the render worker.
struct Lease {
    _mapping: CFRetained<CVMetalTexture>,
    _buffer: CFRetained<CVPixelBuffer>,
}
// SAFETY: this opaque lease is only moved into the HAL drop callback. Its
// fields are never accessed there except for thread-safe reference releases.
unsafe impl Send for Lease {}
unsafe impl Sync for Lease {}

impl Bridge {
    pub fn new() -> Result<Self> {
        let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
        desc.backends = wgpu::Backends::METAL;
        let instance = wgpu::Instance::new(desc);
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            ..Default::default()
        }))
        .context("no Metal adapter for wgpu")?;
        let (device, queue) = pollster::block_on(adapter.request_device(&Default::default()))?;
        let failure = Arc::new(OnceLock::new());
        let errors = failure.clone();
        device.on_uncaptured_error(Arc::new(move |e: wgpu::Error| {
            let _ = errors.set(e.to_string());
        }));
        let lost = failure.clone();
        device.set_device_lost_callback(move |_, message| {
            let _ = lost.set(message);
        });
        // SAFETY: borrow the Metal device only to construct the CoreVideo cache.
        let cache = unsafe {
            let hal = device.as_hal::<Metal>().context("wgpu is not using Metal")?;
            let mut raw = ptr::null_mut();
            let status = CVMetalTextureCache::create(None, None, hal.raw_device(), None, NonNull::from(&mut raw));
            ensure!(status == 0, "create Metal texture cache ({status})");
            CFRetained::from_raw(NonNull::new(raw).context("missing texture cache")?)
        };
        let compositor = Compositor::new(&device);
        let bridge = Self {
            device,
            queue,
            compositor,
            cache,
            failure,
        };
        bridge.check()?;
        Ok(bridge)
    }

    fn check(&self) -> Result<()> {
        if let Some(message) = self.failure.get() {
            anyhow::bail!("wgpu: {message}");
        }
        Ok(())
    }

    fn view(&self, image: &CFRetained<CVPixelBuffer>, plane: usize, input: bool) -> Result<wgpu::TextureView> {
        let (format, pixel_format, usage, flags, state) = if input {
            (
                TextureFormat::Bgra8Unorm,
                MTLPixelFormat::BGRA8Unorm,
                TextureUsages::TEXTURE_BINDING,
                MTLTextureUsage::ShaderRead,
                TextureUses::RESOURCE,
            )
        } else {
            let (f, mtl) = if plane == 0 {
                (TextureFormat::R8Unorm, MTLPixelFormat::R8Unorm)
            } else {
                (TextureFormat::Rg8Unorm, MTLPixelFormat::RG8Unorm)
            };
            (
                f,
                mtl,
                TextureUsages::RENDER_ATTACHMENT,
                MTLTextureUsage::RenderTarget,
                TextureUses::UNINITIALIZED,
            )
        };
        // SAFETY: convert() validates format and dimensions. Cache and texture
        // share a single device. Plane numbers are fixed by the NV12 layout.
        unsafe {
            let (width, height) = if input {
                (CVPixelBufferGetWidth(image), CVPixelBufferGetHeight(image))
            } else {
                (
                    CVPixelBufferGetWidthOfPlane(image, plane),
                    CVPixelBufferGetHeightOfPlane(image, plane),
                )
            };
            let attrs = CFDictionary::<_, CFNumber>::from_slices(
                &[kCVMetalTextureUsage],
                &[&CFNumber::new_i64(flags.bits() as i64)],
            );
            let mut mapping = ptr::null_mut();
            let status = CVMetalTextureCache::create_texture_from_image(
                None,
                &self.cache,
                image,
                Some(attrs.as_opaque()),
                pixel_format,
                width,
                height,
                plane,
                NonNull::from(&mut mapping),
            );
            ensure!(status == 0, "map CoreVideo plane {plane} ({status})");
            let mapping = CFRetained::from_raw(NonNull::new(mapping).context("missing CoreVideo mapping")?);
            let texture = CVMetalTextureGetTexture(&mapping).context("missing Metal texture")?;
            ensure!(
                texture.textureType() == MTLTextureType::Type2D
                    && texture.pixelFormat() == pixel_format
                    && texture.width() == width
                    && texture.height() == height
                    && texture.mipmapLevelCount() == 1
                    && texture.arrayLength() == 1
                    && texture.sampleCount() == 1
                    && (texture.usage().is_empty() || texture.usage().contains(flags)),
                "incompatible Metal texture"
            );
            let size = wgpu::Extent3d {
                width: width.try_into()?,
                height: height.try_into()?,
                depth_or_array_layers: 1,
            };
            let lease = Lease {
                _mapping: mapping,
                _buffer: image.clone(),
            };
            let raw = wgpu::hal::metal::Device::texture_from_raw(
                texture,
                format,
                MTLTextureType::Type2D,
                1,
                1,
                size.into(),
                Some(Box::new(move || drop(lease))),
            );
            let texture = self.device.create_texture_from_hal::<Metal>(
                raw,
                &wgpu::TextureDescriptor {
                    label: Some("CoreVideo plane"),
                    size,
                    format,
                    usage,
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    view_formats: &[],
                },
                state,
            );
            Ok(texture.create_view(&Default::default()))
        }
    }

    /// # Safety
    /// The caller must own exclusive access to both IOSurfaces until this
    /// returns. Input must have been filled and unlocked. On error, retire the
    /// buffers and bridge without reading or writing their pixels again.
    pub unsafe fn convert(&self, input: &CFRetained<CVPixelBuffer>, output: &CFRetained<CVPixelBuffer>) -> Result<()> {
        self.check()?;
        objc2::rc::autoreleasepool(|_| {
            ensure!(
                CVPixelBufferGetPixelFormatType(input) == kCVPixelFormatType_32BGRA
                    && CVPixelBufferGetPixelFormatType(output) == kCVPixelFormatType_420YpCbCr8BiPlanarFullRange
                    && CVPixelBufferGetPlaneCount(output) == 2
                    && CVPixelBufferGetWidth(input) == CVPixelBufferGetWidth(output)
                    && CVPixelBufferGetHeight(input) == CVPixelBufferGetHeight(output),
                "expected BGRA and matching full-range NV12"
            );
            let src = self.view(input, 0, true)?;
            let y = self.view(output, 0, false)?;
            let uv = self.view(output, 1, false)?;
            let mut encoder = self.device.create_command_encoder(&Default::default());
            self.compositor
                .encode(&self.device, &mut encoder, &src, Target::Nv12 { y: &y, uv: &uv });
            self.check()?;
            let index = self.queue.submit([encoder.finish()]);
            self.device.poll(wgpu::PollType::Wait {
                submission_index: Some(index),
                timeout: Some(Duration::from_secs(2)),
            })?;
            self.check()
        })
    }
}
