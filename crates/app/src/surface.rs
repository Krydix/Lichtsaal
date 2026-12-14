//! Render into a reusable BGRA buffer, then let VideoToolbox transfer to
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
    fn VTPixelTransferSessionTransferImage(session: &CFType, source: &CVPixelBuffer, destination: &CVPixelBuffer) -> i32;
    fn VTPixelTransferSessionInvalidate(session: &CFType);
}

#[derive(Clone)]
pub struct Picture(pub CFRetained<CVPixelBuffer>);
// SAFETY: published buffers are immutable, and CoreVideo reference counting
// keeps them out of the pool until all users, including the scene, release them.
unsafe impl Send for Picture {}
unsafe impl Sync for Picture {}

pub struct Transfer {
    pub size: (usize, usize),
    input: CFRetained<CVPixelBuffer>,
    pool: CFRetained<CVPixelBufferPool>,
    session: CFRetained<CFType>,
}

impl Transfer {
    pub fn new(width: usize, height: usize) -> Result<Self> {
        ensure!(width.is_multiple_of(2) && height.is_multiple_of(2), "NV12 needs even dimensions");
        // SAFETY: Create functions return retained references. All dictionaries
        // live through the call and all output pointers are checked before use.
        unsafe {
            let mut input = ptr::null_mut();
            ensure!(
                CVPixelBufferCreate(None, width, height, kCVPixelFormatType_32BGRA, None, NonNull::from(&mut input)) == 0,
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
            let mut session = ptr::null_mut();
            ensure!(VTPixelTransferSessionCreate(ptr::null(), &mut session) == 0, "VideoToolbox session");
            let session = CFRetained::from_raw(NonNull::new(session).context("missing transfer session")?);
            Ok(Self { size: (width, height), input, pool, session })
        }
    }

    pub fn draw(&mut self, player: &Player) -> Result<Option<Picture>> {
        let (width, height) = self.size;
        // SAFETY: only the worker owns input. Its writable bytes are borrowed
        // exclusively between lock and unlock. Output is never edited after transfer.
        unsafe {
            let mut out = ptr::null_mut();
            ensure!(CVPixelBufferPool::create_pixel_buffer(None, &self.pool, NonNull::from(&mut out)) == 0, "surface allocation");
            let out = CFRetained::from_raw(NonNull::new(out).context("missing surface")?);
            let flags = CVPixelBufferLockFlags::empty();
            ensure!(CVPixelBufferLockBaseAddress(&self.input, flags) == 0, "BGRA lock");
            let stride = CVPixelBufferGetBytesPerRow(&self.input);
            let address = CVPixelBufferGetBaseAddress(&self.input).cast::<u8>();
            let result = if address.is_null() {
                Err(anyhow::anyhow!("missing pixel data"))
            } else {
                let bytes = std::slice::from_raw_parts_mut(address, stride * height);
                player.render_strided(bytes, width, height, stride)
            };
            CVPixelBufferUnlockBaseAddress(&self.input, flags);
            if !result? {
                return Ok(None);
            }
            ensure!(VTPixelTransferSessionTransferImage(&self.session, &self.input, &out) == 0, "NV12 conversion");
            Ok(Some(Picture(out)))
        }
    }
}
impl Drop for Transfer {
    fn drop(&mut self) {
        // SAFETY: worker owns the session and no transfer is in progress.
        unsafe { VTPixelTransferSessionInvalidate(&self.session) }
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
