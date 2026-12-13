//! Pure data models, pixel format conversion, output transforms, and cropping for screenshots.

use thiserror::Error;
use wayland_client::protocol::{wl_output, wl_shm};

/// Active Wayland screen capture protocol negotiated at runtime.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptureProtocol {
    ExtImageCopyCaptureV1,
    WlrScreencopyV1,
}

/// Output rotation / reflection matching `wl_output::Transform`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OutputTransform {
    #[default]
    Normal,
    Rot90,
    Rot180,
    Rot270,
    Flipped,
    Flipped90,
    Flipped180,
    Flipped270,
}

/// Supported 32-bit `wl_shm` pixel layouts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PixelFormat {
    Argb8888,
    Xrgb8888,
    Abgr8888,
    Xbgr8888,
    Bgra8888,
    Bgrx8888,
    Rgba8888,
    Rgbx8888,
}

/// Logical and physical geometry of a Wayland display output.
#[derive(Clone, Debug, PartialEq)]
pub struct OutputInfo {
    pub name: String,
    pub description: String,
    pub logical_x: i32,
    pub logical_y: i32,
    pub logical_width: u32,
    pub logical_height: u32,
    pub physical_width: u32,
    pub physical_height: u32,
    pub scale_x: f64,
    pub scale_y: f64,
    pub transform: OutputTransform,
}

/// Physical pixel rectangle for cropping a [`CapturedFrame`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PixelRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// Captured full-output frame normalized to tightly packed `RGBA8` (`width * height * 4` bytes).
#[derive(Clone, Debug, PartialEq)]
pub struct CapturedFrame {
    pub output: OutputInfo,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub protocol: CaptureProtocol,
}

/// Unified error type for `copyr-screenshot`.
#[derive(Debug, Error)]
pub enum ScreenshotError {
    #[error("failed to connect to Wayland display: {0}")]
    WaylandConnect(String),
    #[error("Wayland compositor missing required globals: {0}")]
    MissingProtocol(String),
    #[error("Wayland dispatch error: {0}")]
    WaylandDispatch(String),
    #[error("requested Wayland output not found: {0}")]
    OutputNotFound(String),
    #[error("compositor reported capture failure: {0}")]
    CaptureFailed(String),
    #[error("unsupported Wayland shm pixel format: {0}")]
    UnsupportedFormat(String),
    #[error("invalid buffer dimensions or stride: {0}")]
    InvalidBuffer(String),
    #[error("shared memory allocation error: {0}")]
    ShmIo(#[from] std::io::Error),
    #[error("empty or out-of-bounds crop rectangle")]
    InvalidCrop,
    #[error("screenshot selection overlay is already active")]
    AlreadyActive,
    #[error("PNG encoding error: {0}")]
    PngEncode(String),
}

/// Map `wl_shm::Format` to a supported [`PixelFormat`].
pub fn pixel_format_from_wl(format: wl_shm::Format) -> Option<PixelFormat> {
    match format {
        wl_shm::Format::Argb8888 => Some(PixelFormat::Argb8888),
        wl_shm::Format::Xrgb8888 => Some(PixelFormat::Xrgb8888),
        wl_shm::Format::Abgr8888 => Some(PixelFormat::Abgr8888),
        wl_shm::Format::Xbgr8888 => Some(PixelFormat::Xbgr8888),
        wl_shm::Format::Bgra8888 => Some(PixelFormat::Bgra8888),
        wl_shm::Format::Bgrx8888 => Some(PixelFormat::Bgrx8888),
        wl_shm::Format::Rgba8888 => Some(PixelFormat::Rgba8888),
        wl_shm::Format::Rgbx8888 => Some(PixelFormat::Rgbx8888),
        _ => None,
    }
}

/// Map [`PixelFormat`] back to `wl_shm::Format`.
pub fn pixel_format_to_wl(format: PixelFormat) -> wl_shm::Format {
    match format {
        PixelFormat::Argb8888 => wl_shm::Format::Argb8888,
        PixelFormat::Xrgb8888 => wl_shm::Format::Xrgb8888,
        PixelFormat::Abgr8888 => wl_shm::Format::Abgr8888,
        PixelFormat::Xbgr8888 => wl_shm::Format::Xbgr8888,
        PixelFormat::Bgra8888 => wl_shm::Format::Bgra8888,
        PixelFormat::Bgrx8888 => wl_shm::Format::Bgrx8888,
        PixelFormat::Rgba8888 => wl_shm::Format::Rgba8888,
        PixelFormat::Rgbx8888 => wl_shm::Format::Rgbx8888,
    }
}

/// Pick the best supported 32-bit format from compositor-advertised formats.
pub fn select_best_shm_format(advertised: &[wl_shm::Format]) -> Option<PixelFormat> {
    const PREFERENCE: &[PixelFormat] = &[
        PixelFormat::Xrgb8888,
        PixelFormat::Argb8888,
        PixelFormat::Xbgr8888,
        PixelFormat::Abgr8888,
        PixelFormat::Bgrx8888,
        PixelFormat::Bgra8888,
        PixelFormat::Rgbx8888,
        PixelFormat::Rgba8888,
    ];
    for &pref in PREFERENCE {
        let wl = pixel_format_to_wl(pref);
        if advertised.contains(&wl) {
            return Some(pref);
        }
    }
    None
}

/// Convert `wl_output::Transform` into [`OutputTransform`].
pub fn transform_from_wl(transform: wl_output::Transform) -> OutputTransform {
    match transform {
        wl_output::Transform::Normal => OutputTransform::Normal,
        wl_output::Transform::_90 => OutputTransform::Rot90,
        wl_output::Transform::_180 => OutputTransform::Rot180,
        wl_output::Transform::_270 => OutputTransform::Rot270,
        wl_output::Transform::Flipped => OutputTransform::Flipped,
        wl_output::Transform::Flipped90 => OutputTransform::Flipped90,
        wl_output::Transform::Flipped180 => OutputTransform::Flipped180,
        wl_output::Transform::Flipped270 => OutputTransform::Flipped270,
        _ => OutputTransform::Normal,
    }
}

/// Convert a strided Wayland `wl_shm` pixel buffer into tightly packed `RGBA8`.
pub fn convert_shm_to_rgba(
    raw: &[u8],
    width: u32,
    height: u32,
    stride: u32,
    format: PixelFormat,
    y_invert: bool,
) -> Result<Vec<u8>, ScreenshotError> {
    let w = width as usize;
    let h = height as usize;
    let s = stride as usize;
    if w == 0 || h == 0 || s < w.saturating_mul(4) {
        return Err(ScreenshotError::InvalidBuffer(format!(
            "width={width}, height={height}, stride={stride}"
        )));
    }
    let required = s.saturating_mul(h);
    if raw.len() < required {
        return Err(ScreenshotError::InvalidBuffer(format!(
            "buffer len {} < required {required}",
            raw.len()
        )));
    }

    let mut out = vec![0u8; w * h * 4];
    for dst_y in 0..h {
        let src_y = if y_invert { h - 1 - dst_y } else { dst_y };
        let src_row = &raw[src_y * s..src_y * s + w * 4];
        let dst_row = &mut out[dst_y * w * 4..(dst_y + 1) * w * 4];

        for (src_px, dst_px) in src_row
            .as_chunks::<4>()
            .0
            .iter()
            .zip(dst_row.as_chunks_mut::<4>().0)
        {
            *dst_px = swizzle_to_rgba(*src_px, format);
        }
    }
    Ok(out)
}

/// Apply a Wayland output rotation/reflection so captured buffers appear upright on screen.
pub fn apply_output_transform(
    rgba: &[u8],
    width: u32,
    height: u32,
    transform: OutputTransform,
) -> (u32, u32, Vec<u8>) {
    if transform == OutputTransform::Normal {
        return (width, height, rgba.to_vec());
    }
    let sw = width as usize;
    let sh = height as usize;
    let (dw, dh) = match transform {
        OutputTransform::Normal
        | OutputTransform::Rot180
        | OutputTransform::Flipped
        | OutputTransform::Flipped180 => (sw, sh),
        OutputTransform::Rot90
        | OutputTransform::Rot270
        | OutputTransform::Flipped90
        | OutputTransform::Flipped270 => (sh, sw),
    };

    let mut out = vec![0u8; dw * dh * 4];
    for sy in 0..sh {
        for sx in 0..sw {
            let (dx, dy) = map_transform_coord(sx, sy, sw, sh, transform);
            let s_off = (sy * sw + sx) * 4;
            let d_off = (dy * dw + dx) * 4;
            out[d_off..d_off + 4].copy_from_slice(&rgba[s_off..s_off + 4]);
        }
    }
    (dw as u32, dh as u32, out)
}

/// Crop a physical pixel rectangle from a [`CapturedFrame`] with safe bounds clamping.
pub fn crop_rgba(
    frame: &CapturedFrame,
    rect: PixelRect,
) -> Result<(u32, u32, Vec<u8>), ScreenshotError> {
    if rect.width == 0 || rect.height == 0 || frame.width == 0 || frame.height == 0 {
        return Err(ScreenshotError::InvalidCrop);
    }
    let x0 = rect.x.min(frame.width.saturating_sub(1));
    let y0 = rect.y.min(frame.height.saturating_sub(1));
    let x1 = rect.x.saturating_add(rect.width).min(frame.width);
    let y1 = rect.y.saturating_add(rect.height).min(frame.height);
    if x1 <= x0 || y1 <= y0 {
        return Err(ScreenshotError::InvalidCrop);
    }

    let cw = (x1 - x0) as usize;
    let ch = (y1 - y0) as usize;
    let fw = frame.width as usize;
    let mut out = vec![0u8; cw * ch * 4];

    for row in 0..ch {
        let src_start = ((y0 as usize + row) * fw + x0 as usize) * 4;
        let dst_start = row * cw * 4;
        out[dst_start..dst_start + cw * 4]
            .copy_from_slice(&frame.rgba[src_start..src_start + cw * 4]);
    }
    Ok((cw as u32, ch as u32, out))
}

#[inline]
fn swizzle_to_rgba(px: [u8; 4], format: PixelFormat) -> [u8; 4] {
    match format {
        // Little-endian 32-bit packed formats:
        PixelFormat::Argb8888 => [px[2], px[1], px[0], px[3]],
        PixelFormat::Xrgb8888 => [px[2], px[1], px[0], 255],
        PixelFormat::Abgr8888 => [px[0], px[1], px[2], px[3]],
        PixelFormat::Xbgr8888 => [px[0], px[1], px[2], 255],
        PixelFormat::Bgra8888 => [px[1], px[2], px[3], px[0]],
        PixelFormat::Bgrx8888 => [px[1], px[2], px[3], 255],
        PixelFormat::Rgba8888 => [px[3], px[2], px[1], px[0]],
        PixelFormat::Rgbx8888 => [px[3], px[2], px[1], 255],
    }
}

#[inline]
fn map_transform_coord(
    sx: usize,
    sy: usize,
    sw: usize,
    sh: usize,
    transform: OutputTransform,
) -> (usize, usize) {
    match transform {
        OutputTransform::Normal => (sx, sy),
        OutputTransform::Rot90 => (sy, sw - 1 - sx),
        OutputTransform::Rot180 => (sw - 1 - sx, sh - 1 - sy),
        OutputTransform::Rot270 => (sh - 1 - sy, sx),
        OutputTransform::Flipped => (sw - 1 - sx, sy),
        OutputTransform::Flipped90 => (sy, sx),
        OutputTransform::Flipped180 => (sx, sh - 1 - sy),
        OutputTransform::Flipped270 => (sh - 1 - sy, sw - 1 - sx),
    }
}
