//! Fast physical dirty-rect primitives, partial ARGB8888 swizzle, and buffer-age-2 damage merge.

use tiny_skia::{Color, Pixmap};

use crate::canvas::UiRect;

/// Axis-aligned rectangle in physical framebuffer pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PhysRect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

/// Convert a logical [`UiRect`] plus `pad_px` AA border margin into a clamped [`PhysRect`].
pub fn logical_rect_to_phys(
    rect: UiRect,
    pad_px: u32,
    scale: f32,
    pw: u32,
    ph: u32,
) -> Option<PhysRect> {
    if pw == 0 || ph == 0 || rect.w <= 0.0 || rect.h <= 0.0 {
        return None;
    }
    let x0 = ((rect.x * scale).floor() as i32 - pad_px as i32).clamp(0, pw as i32) as u32;
    let y0 = ((rect.y * scale).floor() as i32 - pad_px as i32).clamp(0, ph as i32) as u32;
    let x1 = (((rect.x + rect.w) * scale).ceil() as i32 + pad_px as i32).clamp(0, pw as i32) as u32;
    let y1 = (((rect.y + rect.h) * scale).ceil() as i32 + pad_px as i32).clamp(0, ph as i32) as u32;
    if x1 > x0 && y1 > y0 {
        Some(PhysRect {
            x: x0,
            y: y0,
            w: x1 - x0,
            h: y1 - y0,
        })
    } else {
        None
    }
}

/// Overwrite a physical rectangle inside `pixmap` with premultiplied `color` (exact match to `Pixmap::fill`).
pub fn fill_solid_phys_rect(pixmap: &mut Pixmap, rect: PhysRect, color: Color) {
    let pw = pixmap.width() as usize;
    let ph = pixmap.height() as usize;
    let x0 = (rect.x as usize).min(pw);
    let y0 = (rect.y as usize).min(ph);
    let x1 = (rect.x.saturating_add(rect.w) as usize).min(pw);
    let y1 = (rect.y.saturating_add(rect.h) as usize).min(ph);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let premul = color.premultiply().to_color_u8();
    let px = [premul.red(), premul.green(), premul.blue(), premul.alpha()];
    let data = pixmap.data_mut();
    for py in y0..y1 {
        let off0 = (py * pw + x0) * 4;
        let off1 = (py * pw + x1) * 4;
        data[off0..off1].as_chunks_mut::<4>().0.fill(px);
    }
}

/// Convert premultiplied `RGBA8888` `tiny_skia::Pixmap` bytes into Wayland `wl_shm::Format::Argb8888`.
pub fn pixmap_rgba_to_wl_argb8888(pixmap: &Pixmap, out_argb: &mut [u8]) {
    let src = pixmap.data();
    let len = src.len().min(out_argb.len());
    for (s, d) in src[..len]
        .as_chunks::<4>()
        .0
        .iter()
        .zip(out_argb[..len].as_chunks_mut::<4>().0.iter_mut())
    {
        *d = [s[2], s[1], s[0], s[3]];
    }
}

/// Convert ONLY the physical sub-rectangle `rect` from premultiplied `RGBA8888` to Wayland `ARGB8888`.
pub fn pixmap_rgba_to_wl_argb8888_rect(pixmap: &Pixmap, out_argb: &mut [u8], rect: PhysRect) {
    let pw = pixmap.width() as usize;
    let ph = pixmap.height() as usize;
    let x0 = (rect.x as usize).min(pw);
    let y0 = (rect.y as usize).min(ph);
    let x1 = (rect.x.saturating_add(rect.w) as usize).min(pw);
    let y1 = (rect.y.saturating_add(rect.h) as usize).min(ph);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let src = pixmap.data();
    let max_len = src.len().min(out_argb.len());
    for py in y0..y1 {
        let off0 = (py * pw + x0) * 4;
        let off1 = (py * pw + x1) * 4;
        if off1 > max_len {
            break;
        }
        for (s, d) in src[off0..off1]
            .as_chunks::<4>()
            .0
            .iter()
            .zip(out_argb[off0..off1].as_chunks_mut::<4>().0.iter_mut())
        {
            *d = [s[2], s[1], s[0], s[3]];
        }
    }
}

/// Merge current and previous-frame damage rects (buffer-age=2) for partial SHM slot swizzle.
pub fn merge_damage_rects(curr: &[PhysRect], prev: &[PhysRect], pw: u32, ph: u32) -> Vec<PhysRect> {
    let mut out = Vec::with_capacity(curr.len() + prev.len());
    for &r in curr.iter().chain(prev.iter()) {
        let x0 = r.x.min(pw);
        let y0 = r.y.min(ph);
        let x1 = r.x.saturating_add(r.w).min(pw);
        let y1 = r.y.saturating_add(r.h).min(ph);
        if x1 > x0 && y1 > y0 {
            let clamped = PhysRect {
                x: x0,
                y: y0,
                w: x1 - x0,
                h: y1 - y0,
            };
            if !out.contains(&clamped) {
                out.push(clamped);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::canvas::{dark_palette, fill_rounded_rect};
    use crate::main_overlays::{wrap_text_ranges, wrap_text_ranges_cached_keyed};
    use crate::text::{for_each_char_advance, glyph_advance};

    #[test]
    fn partial_argb_swizzle_matches_full_and_keyed_wrap_and_cjk_advances_match() {
        let pal = dark_palette();
        let mut pm = Pixmap::new(120, 80).unwrap();
        pm.fill(pal.bg);
        let mut full = vec![0u8; 120 * 80 * 4];
        let mut partial = vec![0u8; 120 * 80 * 4];
        pixmap_rgba_to_wl_argb8888(&pm, &mut partial);

        let rect = UiRect {
            x: 10.0,
            y: 12.0,
            w: 60.0,
            h: 30.0,
        };
        fill_rounded_rect(&mut pm, rect, 6.0, pal.card_hover, 1.0);
        let dirty = logical_rect_to_phys(rect, 2, 1.0, 120, 80).unwrap();
        for r in merge_damage_rects(&[dirty], &[], 120, 80) {
            pixmap_rgba_to_wl_argb8888_rect(&pm, &mut partial, r);
        }
        pixmap_rgba_to_wl_argb8888(&pm, &mut full);
        assert_eq!(partial, full);

        let sample = "剪贴板配置 Wayland 纯函数测试 12345 汉字折行校验".repeat(12);
        let expected = wrap_text_ranges(&sample, 240.0, 12.5);
        let k1 = wrap_text_ranges_cached_keyed("hash-abc", &sample, 240.0, 12.5);
        let k2 = wrap_text_ranges_cached_keyed("hash-abc", &sample, 240.0, 12.5);
        assert_eq!(*k1, expected);
        assert!(Arc::ptr_eq(&k1, &k2));

        let mut fast_sum = 0.0f32;
        for_each_char_advance("中文测试ABC123", 14.0, |_, _, a| fast_sum += a);
        let slow_sum: f32 = "中文测试ABC123"
            .chars()
            .map(|c| glyph_advance(c, 14.0))
            .sum();
        assert!((fast_sum - slow_sum).abs() < 0.05);
    }
}
