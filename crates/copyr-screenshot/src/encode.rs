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
    pub width: u32,
    pub height: u32,
    pub content_hash: String,
    pub output_name: String,
    pub protocol: CaptureProtocol,
}

/// Encode tightly packed `RGBA8` pixels into lossless `image/png` using fast compression.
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

    let mut out = Cursor::new(Vec::with_capacity(expected_len / 4));
    {
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        encoder.set_filter(png::Filter::Sub);

        let mut writer = encoder
            .write_header()
            .map_err(|e| ScreenshotError::PngEncode(e.to_string()))?;
        writer
            .write_image_data(rgba)
            .map_err(|e| ScreenshotError::PngEncode(e.to_string()))?;
    }
    Ok(out.into_inner())
}

/// Crop (when `region` is `Some`) and fast-encode a [`CapturedFrame`] to [`EncodedScreenshot`].
pub fn encode_captured_region(
    frame: &CapturedFrame,
    region: Option<PixelRect>,
) -> Result<EncodedScreenshot, ScreenshotError> {
    let (width, height, png_bytes) = match region {
        Some(rect) => {
            let (cw, ch, cropped) = crop_rgba(frame, rect)?;
            let encoded = encode_rgba_to_png_fast(&cropped, cw, ch)?;
            (cw, ch, encoded)
        }
        None => {
            let encoded = encode_rgba_to_png_fast(&frame.rgba, frame.width, frame.height)?;
            (frame.width, frame.height, encoded)
        }
    };
    let content_hash = hash_image_png(&png_bytes);
    Ok(EncodedScreenshot {
        png_bytes,
        width,
        height,
        content_hash,
        output_name: frame.output.name.clone(),
        protocol: frame.protocol,
    })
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
