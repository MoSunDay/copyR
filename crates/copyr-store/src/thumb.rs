//! Pure PNG header inspection, box-filter RGBA downsampling, and fast thumbnail PNG encoding.

use std::io::Cursor;

use image::{GenericImageView, ImageFormat};

use crate::paths::StoreError;

/// Parse `(width, height)` from a PNG header (`IHDR`) without decoding `IDAT` pixel streams.
pub fn parse_png_dimensions(png_bytes: &[u8]) -> Option<(u32, u32)> {
    let reader = png::Decoder::new(Cursor::new(png_bytes)).read_info().ok()?;
    let info = reader.info();
    if info.width == 0 || info.height == 0 {
        return None;
    }
    Some((info.width, info.height))
}

/// Fast aspect-preserving box-filter downsample directly on `RGBA8` pixels (hoisted bounds + `u32`).
pub fn downsample_rgba_box(
    rgba: &[u8],
    width: u32,
    height: u32,
    max_width: u32,
    max_height: u32,
) -> (u32, u32, Vec<u8>) {
    if width == 0 || height == 0 {
        return (0, 0, Vec::new());
    }
    let mw = max_width.max(1);
    let mh = max_height.max(1);
    if width <= mw && height <= mh {
        return (width, height, rgba.to_vec());
    }
    let scale = (f64::from(mw) / f64::from(width)).min(f64::from(mh) / f64::from(height));
    let dst_w = ((f64::from(width) * scale).round() as u32).clamp(1, mw);
    let dst_h = ((f64::from(height) * scale).round() as u32).clamp(1, mh);
    let sw = width as usize;
    let sh = height as usize;
    let needed = sw.saturating_mul(sh).saturating_mul(4);
    if rgba.len() < needed {
        return (width, height, rgba.to_vec());
    }
    let dw = dst_w as usize;
    let dh = dst_h as usize;
    let mut out = vec![0u8; dw * dh * 4];
    let row_stride = sw * 4;

    for dy in 0..dh {
        let y0 = (dy * sh) / dh;
        let y1 = (((dy + 1) * sh) / dh).max(y0 + 1).min(sh);
        let dst_row = dy * dw * 4;
        for dx in 0..dw {
            let x0 = (dx * sw) / dw;
            let x1 = (((dx + 1) * sw) / dw).max(x0 + 1).min(sw);
            let mut sr = 0u32;
            let mut sg = 0u32;
            let mut sb = 0u32;
            let mut sa = 0u32;
            for sy in y0..y1 {
                let row = &rgba[sy * row_stride + x0 * 4..sy * row_stride + x1 * 4];
                for px in row.as_chunks::<4>().0 {
                    sr += u32::from(px[0]);
                    sg += u32::from(px[1]);
                    sb += u32::from(px[2]);
                    sa += u32::from(px[3]);
                }
            }
            let c = ((y1 - y0) * (x1 - x0)).max(1) as u32;
            let dst_off = dst_row + dx * 4;
            out[dst_off] = (sr / c) as u8;
            out[dst_off + 1] = (sg / c) as u8;
            out[dst_off + 2] = (sb / c) as u8;
            out[dst_off + 3] = (sa / c) as u8;
        }
    }
    (dst_w, dst_h, out)
}

/// Fast-encode tightly packed `RGBA8` pixels into a valid PNG buffer (`Compression::Fast`).
pub fn encode_rgba_png_fast(rgba: &[u8], width: u32, height: u32) -> Result<Vec<u8>, StoreError> {
    let mut out = Vec::with_capacity((width as usize) * (height as usize));
    {
        let mut enc = png::Encoder::new(&mut out, width, height);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.set_compression(png::Compression::Fast);
        enc.set_filter(png::Filter::Sub);
        let mut writer = enc
            .write_header()
            .map_err(|e| StoreError::CorruptRow(format!("png header: {e}")))?;
        writer
            .write_image_data(rgba)
            .map_err(|e| StoreError::CorruptRow(format!("png write: {e}")))?;
    }
    Ok(out)
}

/// Decode a PNG buffer, return `(thumbnail_png_bytes, original_width, original_height)`.
pub fn generate_thumbnail_png(
    png_bytes: &[u8],
    max_width: u32,
    max_height: u32,
) -> Result<(Vec<u8>, u32, u32), StoreError> {
    if let Some((w, h)) = parse_png_dimensions(png_bytes) {
        if w <= max_width && h <= max_height {
            return Ok((png_bytes.to_vec(), w, h));
        }
    }
    let img = image::load_from_memory_with_format(png_bytes, ImageFormat::Png)?;
    let (width, height) = img.dimensions();

    if width <= max_width && height <= max_height {
        return Ok((png_bytes.to_vec(), width, height));
    }

    let rgba = img.to_rgba8();
    let (tw, th, small) = downsample_rgba_box(rgba.as_raw(), width, height, max_width, max_height);
    let out = encode_rgba_png_fast(&small, tw, th)?;
    Ok((out, width, height))
}
