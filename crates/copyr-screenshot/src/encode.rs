//! Fast lossless PNG encoding and high-level region / full-screen screenshot capture.

use std::io::Cursor;

use copyr_core::hash_image_png;

use crate::frame::{crop_rgba, CaptureProtocol, CapturedFrame, PixelRect, ScreenshotError};
use crate::overlay::select_region_on_frame;
use crate::selection::OverlayOptions;
use crate::wayland_capture::capture_output_frame;

/// Mode selecting interactive region selection vs immediate full-output capture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScreenshotMode {
    Region(OverlayOptions),
    FullScreen,
}

/// Lossless PNG screenshot artifact ready to commit into history and Wayland clipboard.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EncodedScreenshot {
    pub png_bytes: Vec<u8>,
    pub thumb_png: Option<Vec<u8>>,
    pub width: u32,
    pub height: u32,
    pub content_hash: String,
    pub output_name: String,
    pub protocol: CaptureProtocol,
}

const SCREENSHOT_THUMB_MAX_W: u32 = 320;
const SCREENSHOT_THUMB_MAX_H: u32 = 240;

/// Encode tightly packed `RGBA8` pixels into lossless `image/png` using fast compression.
/// Uses 3-channel `ColorType::Rgb` when all pixels are opaque (`a == 255`), cutting PNG work by ~25%.
pub fn encode_rgba_to_png_fast(
    rgba: &[u8],
    width: u32,
    height: u32,
) -> Result<Vec<u8>, ScreenshotError> {
    let expected_len = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| ScreenshotError::InvalidBuffer(String::from("PNG dimension overflow")))?;
    if width == 0 || height == 0 || rgba.len() != expected_len {
        return Err(ScreenshotError::InvalidBuffer(format!(
            "expected {expected_len} RGBA bytes for {width}x{height}, got {}",
            rgba.len()
        )));
    }

    let opaque = rgba.as_chunks::<4>().0.iter().all(|px| px[3] == 255);
    let mut out = Cursor::new(Vec::with_capacity(expected_len / 4));
    {
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(if opaque {
            png::ColorType::Rgb
        } else {
            png::ColorType::Rgba
        });
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        encoder.set_filter(png::Filter::Sub);

        let mut writer = encoder
            .write_header()
            .map_err(|e| ScreenshotError::PngEncode(e.to_string()))?;
        if opaque {
            let mut rgb = Vec::with_capacity((width as usize) * (height as usize) * 3);
            for px in rgba.as_chunks::<4>().0 {
                rgb.extend_from_slice(&px[..3]);
            }
            writer
                .write_image_data(&rgb)
                .map_err(|e| ScreenshotError::PngEncode(e.to_string()))?;
        } else {
            writer
                .write_image_data(rgba)
                .map_err(|e| ScreenshotError::PngEncode(e.to_string()))?;
        }
    }
    Ok(out.into_inner())
}

/// Crop (when `region` is `Some`) and fast-encode a [`CapturedFrame`] to [`EncodedScreenshot`],
/// also building a pre-downsampled `<= 320x240` thumbnail directly from in-memory RGBA.
pub fn encode_captured_region(
    frame: &CapturedFrame,
    region: Option<PixelRect>,
) -> Result<EncodedScreenshot, ScreenshotError> {
    let (width, height, png_bytes, thumb_png) = match region {
        Some(rect) => {
            let (cw, ch, cropped) = crop_rgba(frame, rect)?;
            let encoded = encode_rgba_to_png_fast(&cropped, cw, ch)?;
            let thumb = build_thumb_png_from_rgba(&cropped, cw, ch, &encoded).ok();
            (cw, ch, encoded, thumb)
        }
        None => {
            let encoded = encode_rgba_to_png_fast(&frame.rgba, frame.width, frame.height)?;
            let thumb =
                build_thumb_png_from_rgba(&frame.rgba, frame.width, frame.height, &encoded).ok();
            (frame.width, frame.height, encoded, thumb)
        }
    };
    let content_hash = hash_image_png(&png_bytes);
    Ok(EncodedScreenshot {
        png_bytes,
        thumb_png,
        width,
        height,
        content_hash,
        output_name: frame.output.name.clone(),
        protocol: frame.protocol,
    })
}

fn build_thumb_png_from_rgba(
    rgba: &[u8],
    width: u32,
    height: u32,
    full_png: &[u8],
) -> Result<Vec<u8>, ScreenshotError> {
    if width <= SCREENSHOT_THUMB_MAX_W && height <= SCREENSHOT_THUMB_MAX_H {
        return Ok(full_png.to_vec());
    }
    let scale = (f64::from(SCREENSHOT_THUMB_MAX_W) / f64::from(width))
        .min(f64::from(SCREENSHOT_THUMB_MAX_H) / f64::from(height));
    let dw = ((f64::from(width) * scale).round() as u32).clamp(1, SCREENSHOT_THUMB_MAX_W) as usize;
    let dh = ((f64::from(height) * scale).round() as u32).clamp(1, SCREENSHOT_THUMB_MAX_H) as usize;
    let sw = width as usize;
    let sh = height as usize;
    let row_stride = sw * 4;
    let mut small = vec![0u8; dw * dh * 4];
    for dy in 0..dh {
        let y0 = (dy * sh) / dh;
        let y1 = (((dy + 1) * sh) / dh).max(y0 + 1).min(sh);
        let dst_row = dy * dw * 4;
        for dx in 0..dw {
            let x0 = (dx * sw) / dw;
            let x1 = (((dx + 1) * sw) / dw).max(x0 + 1).min(sw);
            let (mut sr, mut sg, mut sb, mut sa) = (0u32, 0u32, 0u32, 0u32);
            for sy in y0..y1 {
                let slice = &rgba[sy * row_stride + x0 * 4..sy * row_stride + x1 * 4];
                for px in slice.as_chunks::<4>().0 {
                    sr += u32::from(px[0]);
                    sg += u32::from(px[1]);
                    sb += u32::from(px[2]);
                    sa += u32::from(px[3]);
                }
            }
            let c = ((y1 - y0) * (x1 - x0)).max(1) as u32;
            let off = dst_row + dx * 4;
            small[off] = (sr / c) as u8;
            small[off + 1] = (sg / c) as u8;
            small[off + 2] = (sb / c) as u8;
            small[off + 3] = (sa / c) as u8;
        }
    }
    encode_rgba_to_png_fast(&small, dw as u32, dh as u32)
}

/// Run the full pure-Wayland screenshot workflow (capture -> optional frozen overlay -> PNG).
/// Returns `Ok(None)` if the user cancels the interactive selection overlay.
pub fn capture_screenshot(
    mode: ScreenshotMode,
    output_name: Option<&str>,
    include_cursor: bool,
) -> Result<Option<EncodedScreenshot>, ScreenshotError> {
    let frame = capture_output_frame(output_name, include_cursor)?;
    match mode {
        ScreenshotMode::FullScreen => Ok(Some(encode_captured_region(&frame, None)?)),
        ScreenshotMode::Region(options) => {
            let Some(rect) = select_region_on_frame(&frame, options)? else {
                return Ok(None);
            };
            Ok(Some(encode_captured_region(&frame, Some(rect))?))
        }
    }
}
