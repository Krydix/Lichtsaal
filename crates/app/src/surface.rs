//! Render into a reusable BGRA buffer, then use VideoToolbox or wgpu to write
//! pooled full-range NV12 IOSurfaces, the format GPUI's Metal backend accepts.
use anyhow::{Context, Result, ensure};
use objc2_core_foundation::{CFBoolean, CFDictionary, CFNumber, CFRetained, CFType};
use objc2_core_video::*;
use player::Player;
use std::{
    ffi::c_void,
    ptr::{self, NonNull},
};

#[link(name = "VideoToolbox", kind = "framework")]
unsafe extern "C" {
    fn VTPixelTransferSessionCreate(allocator: *const c_void, session: *mut *mut CFType) -> i32;
    fn VTPixelTransferSessionTransferImage(
        session: &CFType,
        source: &CVPixelBuffer,
        destination: &CVPixelBuffer,
    ) -> i32;
    fn VTPixelTransferSessionInvalidate(session: &CFType);
}

#[derive(Clone)]
pub struct Picture(pub CFRetained<CVPixelBuffer>);
// SAFETY: published buffers are immutable, and CoreVideo reference counting
// keeps them out of the pool until all users, including the scene, release them.
unsafe impl Send for Picture {}
unsafe impl Sync for Picture {}

enum Converter {
    System(CFRetained<CFType>),
    Wgpu(Box<renderer::metal::Bridge>),
}

pub struct Transfer {
    pub size: (usize, usize),
    input: CFRetained<CVPixelBuffer>,
    pool: CFRetained<CVPixelBufferPool>,
    converter: Converter,
}

impl Transfer {
    pub fn new(width: usize, height: usize, wgpu: bool) -> Result<Self> {
        ensure!(
            width.is_multiple_of(2) && height.is_multiple_of(2),
            "NV12 needs even dimensions"
        );
        // SAFETY: Create functions return retained references. All dictionaries
        // live through the call and all output pointers are checked before use.
        unsafe {
            let share = CFDictionary::<_, CFType>::from_slices(
                &[
                    kCVPixelBufferIOSurfacePropertiesKey,
                    kCVPixelBufferMetalCompatibilityKey,
                ],
                &[&CFDictionary::<CFType, CFType>::empty(), CFBoolean::new(true)],
            );
            let mut input = ptr::null_mut();
            ensure!(
                CVPixelBufferCreate(
                    None,
                    width,
                    height,
                    kCVPixelFormatType_32BGRA,
                    wgpu.then(|| share.as_opaque()),
                    NonNull::from(&mut input)
                ) == 0,
                "BGRA allocation"
            );
            let input = CFRetained::from_raw(NonNull::new(input).context("missing BGRA buffer")?);
            let attributes = CFDictionary::<_, CFType>::from_slices(
                &[
                    kCVPixelBufferWidthKey,
                    kCVPixelBufferHeightKey,
                    kCVPixelBufferPixelFormatTypeKey,
                    kCVPixelBufferIOSurfacePropertiesKey,
                    kCVPixelBufferMetalCompatibilityKey,
                ],
                &[
                    &CFNumber::new_i64(width as i64),
                    &CFNumber::new_i64(height as i64),
                    &CFNumber::new_i64(kCVPixelFormatType_420YpCbCr8BiPlanarFullRange as i64),
                    &CFDictionary::<CFType, CFType>::empty(),
                    CFBoolean::new(true),
                ],
            );
            let mut pool = ptr::null_mut();
            ensure!(
                CVPixelBufferPool::create(None, None, Some(attributes.as_opaque()), NonNull::from(&mut pool)) == 0,
                "Metal buffer pool"
            );
            let pool = CFRetained::from_raw(NonNull::new(pool).context("missing Metal pool")?);
            let converter = if wgpu {
                Converter::Wgpu(Box::new(renderer::metal::Bridge::new()?))
            } else {
                let mut session = ptr::null_mut();
                ensure!(
                    VTPixelTransferSessionCreate(ptr::null(), &mut session) == 0,
                    "VideoToolbox session"
                );
                Converter::System(CFRetained::from_raw(
                    NonNull::new(session).context("missing transfer session")?,
                ))
            };
            Ok(Self {
                size: (width, height),
                input,
                pool,
                converter,
            })
        }
    }

    pub fn draw(&mut self, player: &Player) -> Result<Option<Picture>> {
        let (width, height) = self.size;
        let opaque = matches!(self.converter, Converter::System(_));
        self.draw_with(|bytes, stride| {
            if opaque {
                player.render_strided(bytes, width, height, stride)
            } else {
                player.render_bgr0(bytes, width, height, stride)
            }
        })
    }

    fn draw_with(&mut self, render: impl FnOnce(&mut [u8], usize) -> Result<bool>) -> Result<Option<Picture>> {
        let height = self.size.1;
        // SAFETY: only the worker owns input. Its writable bytes are borrowed
        // exclusively between lock and unlock. Output is never edited after transfer.
        unsafe {
            let mut out = ptr::null_mut();
            ensure!(
                CVPixelBufferPool::create_pixel_buffer(None, &self.pool, NonNull::from(&mut out)) == 0,
                "surface allocation"
            );
            let out = CFRetained::from_raw(NonNull::new(out).context("missing surface")?);
            let flags = CVPixelBufferLockFlags::empty();
            ensure!(CVPixelBufferLockBaseAddress(&self.input, flags) == 0, "BGRA lock");
            let stride = CVPixelBufferGetBytesPerRow(&self.input);
            let address = CVPixelBufferGetBaseAddress(&self.input).cast::<u8>();
            let result = if address.is_null() {
                Err(anyhow::anyhow!("missing pixel data"))
            } else {
                let bytes = std::slice::from_raw_parts_mut(address, stride * height);
                render(bytes, stride)
            };
            ensure!(CVPixelBufferUnlockBaseAddress(&self.input, flags) == 0, "BGRA unlock");
            if !result? {
                return Ok(None);
            }
            match &self.converter {
                Converter::System(session) => ensure!(
                    VTPixelTransferSessionTransferImage(session, &self.input, &out) == 0,
                    "NV12 conversion"
                ),
                // Only this worker has access to the unlocked input and fresh
                // output. On error the caller retires the entire transfer.
                Converter::Wgpu(gpu) => gpu.convert(&self.input, &out)?,
            }
            Ok(Some(Picture(out)))
        }
    }
}
impl Drop for Transfer {
    fn drop(&mut self) {
        // SAFETY: worker owns the session and no transfer is in progress.
        if let Converter::System(session) = &self.converter {
            unsafe { VTPixelTransferSessionInvalidate(session) }
        }
    }
}

impl Picture {
    /// Capture just the luminance of the last displayed full-range NV12 frame
    /// for the return to the theatre. No readback during ordinary playback.
    pub fn monochrome(&self) -> Option<image::RgbaImage> {
        let frame = &self.0;
        let flags = CVPixelBufferLockFlags::ReadOnly;
        let width = CVPixelBufferGetWidthOfPlane(frame, 0);
        let height = CVPixelBufferGetHeightOfPlane(frame, 0);
        let stride = CVPixelBufferGetBytesPerRowOfPlane(frame, 0);
        if width == 0 || height == 0 || stride < width {
            return None;
        }
        // Keep a single still, bounded even when the stream is 4K or 8K.
        let step = width.div_ceil(1920).max(height.div_ceil(1080));
        let (w, h) = (width.div_ceil(step), height.div_ceil(step));
        let mut pixels = image::RgbaImage::new(w as u32, h as u32);
        // SAFETY: Transfer creates full-range NV12 buffers. Plane zero has one
        // byte per pixel. The retained buffer is immutable, each sampled row is
        // within the plane, and the read lock covers the entire copy.
        unsafe {
            if CVPixelBufferLockBaseAddress(frame, flags) != 0 {
                return None;
            }
            let base = CVPixelBufferGetBaseAddressOfPlane(frame, 0).cast::<u8>();
            if !base.is_null() {
                for (y, dest) in pixels.as_mut().chunks_exact_mut(w * 4).enumerate() {
                    let row = std::slice::from_raw_parts(base.add(y * step * stride), width);
                    for (grey, pixel) in row.iter().step_by(step).zip(dest.as_chunks_mut::<4>().0) {
                        *pixel = [*grey, *grey, *grey, 255];
                    }
                }
            }
            CVPixelBufferUnlockBaseAddress(frame, flags);
            (!base.is_null()).then_some(pixels)
        }
    }
}

#[test]
fn reject_odd_surface_sizes() {
    assert!(Transfer::new(319, 180, true).is_err());
    assert!(Transfer::new(320, 179, false).is_err());
}

#[test]
#[ignore = "requires a Mac with Metal and IOSurface access"]
fn wgpu_writes_real_gpui_surfaces() -> Result<()> {
    let mut transfer = Transfer::new(320, 180, true)?;
    // Retain one output during the next draw, as the GPUI window does.
    let mut previous = None;
    for (bgr0, luma) in [([0, 0, 255, 0], 76u8), ([255, 0, 0, 42], 29), ([255; 4], 255)] {
        let picture = transfer
            .draw_with(|bytes, _| {
                for pixel in bytes.chunks_exact_mut(4) {
                    pixel.copy_from_slice(&bgr0);
                }
                Ok(true)
            })?
            .unwrap();
        let still = picture.monochrome().unwrap();
        assert_eq!(still.dimensions(), (320, 180));
        assert!(still.pixels().all(|pixel| pixel[0].abs_diff(luma) <= 1));
        previous = Some(picture);
    }
    drop(previous);
    Ok(())
}
