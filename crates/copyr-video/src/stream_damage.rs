//! Damage-rect intersection patching, native BGRx/BGRA zero-swizzle pass-through, and multi-monitor region lookup.

use copyr_screenshot::{OutputInfo, OutputTransform, PixelFormat, PixelRect};

use crate::model::{EncoderBackendKind, LogicalRegion, VideoError};

/// Pixel byte layout streamed directly into the active encoder (`Rgba` or zero-swizzle `Bgrx`/`Bgra`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RawPixelLayout {
    #[default]
    Rgba,
    Bgrx,
    Bgra,
}

/// Select the zero-swizzle [`RawPixelLayout`] compatible with both Wayland SHM `format` and `backend`.
pub fn preferred_raw_layout(
    shm_format: Option<PixelFormat>,
    backend: EncoderBackendKind,
    transform: OutputTransform,
) -> RawPixelLayout {
    if transform != OutputTransform::Normal {
        return RawPixelLayout::Rgba;
    }
    if !matches!(
        backend,
        EncoderBackendKind::Ffmpeg | EncoderBackendKind::Gstreamer
    ) {
        return RawPixelLayout::Rgba;
    }
    match shm_format {
        Some(PixelFormat::Xrgb8888) => RawPixelLayout::Bgrx,
        Some(PixelFormat::Argb8888) => RawPixelLayout::Bgra,
        _ => RawPixelLayout::Rgba,
    }
}

/// FFmpeg `-pixel_format` token for `layout`.
pub fn ffmpeg_pixel_format(layout: RawPixelLayout) -> &'static str {
    match layout {
        RawPixelLayout::Rgba => "rgba",
        RawPixelLayout::Bgrx => "bgr0",
        RawPixelLayout::Bgra => "bgra",
    }
}

/// GStreamer `rawvideoparse format=...` token for `layout`.
pub fn gstreamer_pixel_format(layout: RawPixelLayout) -> &'static str {
    match layout {
        RawPixelLayout::Rgba => "rgba",
        RawPixelLayout::Bgrx => "bgrx",
        RawPixelLayout::Bgra => "bgra",
    }
}

/// True when `format` bytes in little-endian memory already match `layout` 1:1 (pure `memcpy`).
#[inline]
pub fn shm_matches_layout(format: PixelFormat, layout: RawPixelLayout) -> bool {
    matches!(
        (format, layout),
        (PixelFormat::Abgr8888, RawPixelLayout::Rgba)
            | (PixelFormat::Xrgb8888, RawPixelLayout::Bgrx)
            | (PixelFormat::Argb8888, RawPixelLayout::Bgra)
    )
}

/// Intersect two physical pixel rectangles, returning `None` if disjoint.
#[inline]
pub fn intersect_pixel_rects(a: PixelRect, b: PixelRect) -> Option<PixelRect> {
    let x0 = a.x.max(b.x);
    let y0 = a.y.max(b.y);
    let x1 = a.x.saturating_add(a.width).min(b.x.saturating_add(b.width));
    let y1 =
        a.y.saturating_add(a.height)
            .min(b.y.saturating_add(b.height));
    if x1 > x0 && y1 > y0 {
        Some(PixelRect {
            x: x0,
            y: y0,
            width: x1 - x0,
            height: y1 - y0,
        })
    } else {
        None
    }
}

/// Copy ONLY the intersection of compositor `damage_rects` and `region` into `dst` (for `Normal` transform).
/// Returns `Ok(false)` in O(damage_rects.len()) (~50ns) with zero pixel reads when damage is outside `region`.
#[allow(clippy::too_many_arguments)]
pub fn copy_shm_region_damage_checked(
    raw: &[u8],
    src_w: u32,
    src_h: u32,
    stride: u32,
    format: PixelFormat,
    region: PixelRect,
    damage_rects: &[PixelRect],
    layout: RawPixelLayout,
    dst: &mut Vec<u8>,
) -> Result<bool, VideoError> {
    let rw = region.width as usize;
    let rh = region.height as usize;
    let needed = rw * rh * 4;
    if dst.len() != needed {
        return copy_shm_region_layout_checked(
            raw, src_w, src_h, stride, format, region, layout, dst,
        );
    }
    if region.x.saturating_add(region.width) > src_w
        || region.y.saturating_add(region.height) > src_h
    {
        return Err(VideoError::InvalidGeometry(String::from(
            "video capture region exceeds SHM dimensions",
        )));
    }
    let stride_u = stride as usize;
    let direct = shm_matches_layout(format, layout);
    let mut changed = false;

    for &dmg in damage_rects {
        let Some(hit) = intersect_pixel_rects(region, dmg) else {
            continue;
        };
        let sub_w = hit.width as usize;
        let sub_bytes = sub_w * 4;
        let dst_col = (hit.x - region.x) as usize;
        for row in 0..hit.height as usize {
            let sy = hit.y as usize + row;
            let dy = (hit.y - region.y) as usize + row;
            let src_off = sy * stride_u + (hit.x as usize) * 4;
            let dst_off = (dy * rw + dst_col) * 4;
            if src_off + sub_bytes > raw.len() || dst_off + sub_bytes > dst.len() {
                continue;
            }
            let s = &raw[src_off..src_off + sub_bytes];
            let d = &mut dst[dst_off..dst_off + sub_bytes];
            if direct {
                if d != s {
                    d.copy_from_slice(s);
                    changed = true;
                }
            } else if copy_row_to_layout_checked(s, d, format, layout) {
                changed = true;
            }
        }
    }
    Ok(changed)
}

/// Full-region copy for `Normal` transform supporting zero-swizzle `Bgrx`/`Bgra` or `Rgba`.
#[allow(clippy::too_many_arguments)]
pub fn copy_shm_region_layout_checked(
    raw: &[u8],
    src_w: u32,
    src_h: u32,
    stride: u32,
    format: PixelFormat,
    region: PixelRect,
    layout: RawPixelLayout,
    dst: &mut Vec<u8>,
) -> Result<bool, VideoError> {
    if region.x.saturating_add(region.width) > src_w
        || region.y.saturating_add(region.height) > src_h
    {
        return Err(VideoError::InvalidGeometry(String::from(
            "video capture region exceeds SHM dimensions",
        )));
    }
    let rw = region.width as usize;
    let rh = region.height as usize;
    let row_bytes = rw * 4;
    let needed = row_bytes * rh;
    let mut changed = dst.len() != needed;
    if changed {
        dst.resize(needed, 0);
    }
    let stride_u = stride as usize;
    let direct = shm_matches_layout(format, layout);
    for row in 0..rh {
        let sy = region.y as usize + row;
        let src_off = sy * stride_u + (region.x as usize) * 4;
        let dst_off = row * row_bytes;
        if src_off + row_bytes > raw.len() {
            return Err(VideoError::InvalidGeometry(String::from(
                "SHM buffer smaller than expected stride*height",
            )));
        }
        let s = &raw[src_off..src_off + row_bytes];
        let d = &mut dst[dst_off..dst_off + row_bytes];
        if direct {
            if d != s {
                d.copy_from_slice(s);
                changed = true;
            }
        } else if copy_row_to_layout_checked(s, d, format, layout) {
            changed = true;
        }
    }
    Ok(changed)
}

pub(crate) fn copy_row_to_layout_checked(
    src_slice: &[u8],
    dst_slice: &mut [u8],
    format: PixelFormat,
    layout: RawPixelLayout,
) -> bool {
    let src = src_slice.as_chunks::<4>().0;
    let dst = dst_slice.as_chunks_mut::<4>().0;
    let mut changed = false;
    match (format, layout) {
        (PixelFormat::Xrgb8888, RawPixelLayout::Rgba) => {
            for (s, d) in src.iter().zip(dst.iter_mut()) {
                let px = [s[2], s[1], s[0], 255];
                if *d != px {
                    *d = px;
                    changed = true;
                }
            }
        }
        (PixelFormat::Argb8888, RawPixelLayout::Rgba) => {
            for (s, d) in src.iter().zip(dst.iter_mut()) {
                let px = [s[2], s[1], s[0], s[3]];
                if *d != px {
                    *d = px;
                    changed = true;
                }
            }
        }
        (PixelFormat::Xbgr8888, RawPixelLayout::Rgba) => {
            for (s, d) in src.iter().zip(dst.iter_mut()) {
                let px = [s[0], s[1], s[2], 255];
                if *d != px {
                    *d = px;
                    changed = true;
                }
            }
        }
        _ => {
            for (s, d) in src.iter().zip(dst.iter_mut()) {
                let rgba = match format {
                    PixelFormat::Argb8888 => [s[2], s[1], s[0], s[3]],
                    PixelFormat::Xrgb8888 => [s[2], s[1], s[0], 255],
                    PixelFormat::Abgr8888 => [s[0], s[1], s[2], s[3]],
                    PixelFormat::Xbgr8888 => [s[0], s[1], s[2], 255],
                    PixelFormat::Bgra8888 => [s[1], s[2], s[3], s[0]],
                    PixelFormat::Bgrx8888 => [s[1], s[2], s[3], 255],
                    PixelFormat::Rgba8888 => [s[3], s[2], s[1], s[0]],
                    PixelFormat::Rgbx8888 => [s[3], s[2], s[1], 255],
                };
                let px = match layout {
                    RawPixelLayout::Rgba => rgba,
                    RawPixelLayout::Bgrx => [rgba[2], rgba[1], rgba[0], 255],
                    RawPixelLayout::Bgra => [rgba[2], rgba[1], rgba[0], rgba[3]],
                };
                if *d != px {
                    *d = px;
                    changed = true;
                }
            }
        }
    }
    changed
}

/// Convert a downsampled poster buffer from `layout` to RGBA8 (in-place channel swap for BGRx/BGRA).
pub fn normalize_poster_to_rgba(buf: &mut [u8], layout: RawPixelLayout) {
    if layout == RawPixelLayout::Rgba {
        return;
    }
    for px in buf.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
        if layout == RawPixelLayout::Bgrx {
            px[3] = 255;
        }
    }
}

/// Pick the Wayland output whose logical rectangle contains `(region.x, region.y)`.
pub fn find_output_containing_region(
    outputs: &[OutputInfo],
    region: LogicalRegion,
) -> Option<&OutputInfo> {
    outputs.iter().find(|o| {
        let x1 = o.logical_x.saturating_add(o.logical_width as i32);
        let y1 = o.logical_y.saturating_add(o.logical_height as i32);
        region.x >= o.logical_x && region.x < x1 && region.y >= o.logical_y && region.y < y1
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn damage_rect_skips_outside_region_and_matches_full_copy_on_partial_patch() {
        let (w, h, stride) = (64u32, 64u32, 64u32 * 4);
        let mut shm = vec![0u8; (stride * h) as usize];
        for y in 0..h as usize {
            for x in 0..w as usize {
                let off = y * stride as usize + x * 4;
                shm[off] = (x * 3) as u8; // B
                shm[off + 1] = (y * 2) as u8; // G
                shm[off + 2] = 0x80; // R
                shm[off + 3] = 0xFF;
            }
        }
        let region = PixelRect {
            x: 8,
            y: 8,
            width: 32,
            height: 32,
        };
        let mut dst = Vec::new();
        assert!(copy_shm_region_layout_checked(
            &shm,
            w,
            h,
            stride,
            PixelFormat::Xrgb8888,
            region,
            RawPixelLayout::Rgba,
            &mut dst
        )
        .unwrap());

        // Damage outside region (e.g. HUD tick at top-right) -> 0 bytes touched, returns false!
        let hud_dmg = [PixelRect {
            x: 44,
            y: 0,
            width: 20,
            height: 12,
        }];
        assert!(!copy_shm_region_damage_checked(
            &shm,
            w,
            h,
            stride,
            PixelFormat::Xrgb8888,
            region,
            &hud_dmg,
            RawPixelLayout::Rgba,
            &mut dst
        )
        .unwrap());

        // Mutate a 4x4 patch inside region and apply damage patch -> byte-identical to full copy.
        for y in 12..16usize {
            for x in 14..18usize {
                let off = y * stride as usize + x * 4;
                shm[off] = 10;
                shm[off + 1] = 200;
                shm[off + 2] = 250;
                shm[off + 3] = 255;
            }
        }
        let patch_dmg = [PixelRect {
            x: 14,
            y: 12,
            width: 4,
            height: 4,
        }];
        assert!(copy_shm_region_damage_checked(
            &shm,
            w,
            h,
            stride,
            PixelFormat::Xrgb8888,
            region,
            &patch_dmg,
            RawPixelLayout::Rgba,
            &mut dst
        )
        .unwrap());
        let mut full = Vec::new();
        copy_shm_region_layout_checked(
            &shm,
            w,
            h,
            stride,
            PixelFormat::Xrgb8888,
            region,
            RawPixelLayout::Rgba,
            &mut full,
        )
        .unwrap();
        assert_eq!(dst, full);
    }
}
