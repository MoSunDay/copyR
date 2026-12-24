//! Pure-Rust HiDPI 2D vector, palette, hit-test, and RGBA blitting primitives (`tiny-skia`).

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex, OnceLock};

use tiny_skia::{Color, FillRule, Paint, Path, PathBuilder, Pixmap, Stroke, Transform};

/// Axis-aligned rectangle in logical UI coordinates.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct UiRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// Clickable UI target emitted during rendering for deterministic pointer hit-testing.
#[derive(Clone, Debug, PartialEq)]
pub struct HitTarget<E> {
    pub rect: UiRect,
    pub event: E,
}

/// Dark frosted-glass palette harmonized with LinuxRUI (`m0-shell`).
pub struct ThemePalette {
    pub bg: Color,
    pub surface: Color,
    pub card: Color,
    pub card_hover: Color,
    pub border: Color,
    pub accent: Color,
    pub accent_soft: Color,
    pub danger: Color,
    pub danger_soft: Color,
    pub success: Color,
    pub text_primary: Color,
    pub text_secondary: Color,
    pub text_muted: Color,
}

/// Default CopyR dark palette harmonized with `m0-shell`.
pub fn dark_palette() -> ThemePalette {
    ThemePalette {
        bg: rgba(18, 23, 34, 242),
        surface: rgba(25, 32, 46, 250),
        card: rgba(34, 43, 61, 255),
        card_hover: rgba(44, 56, 78, 255),
        border: rgba(68, 82, 108, 180),
        accent: rgba(76, 154, 255, 255),
        accent_soft: rgba(76, 154, 255, 48),
        danger: rgba(255, 96, 96, 255),
        danger_soft: rgba(255, 96, 96, 46),
        success: rgba(72, 204, 136, 255),
        text_primary: rgba(238, 243, 252, 255),
        text_secondary: rgba(176, 189, 212, 255),
        text_muted: rgba(124, 139, 166, 255),
    }
}

/// Construct a `tiny_skia::Color` from 8-bit `RGBA` channels.
pub fn rgba(r: u8, g: u8, b: u8, a: u8) -> Color {
    Color::from_rgba8(r, g, b, a)
}

/// Test whether logical point `(px, py)` falls inside `rect`.
pub fn rect_contains(rect: UiRect, px: f32, py: f32) -> bool {
    px >= rect.x && py >= rect.y && px <= rect.x + rect.w && py <= rect.y + rect.h
}

/// Find the topmost hit target matching logical pointer coordinates `(px, py)`.
pub fn hit_test<E: Clone>(targets: &[HitTarget<E>], px: f32, py: f32) -> Option<E> {
    targets
        .iter()
        .rev()
        .find(|t| rect_contains(t.rect, px, py))
        .map(|t| t.event.clone())
}

/// Fill a rounded rectangle in logical coordinates scaled by `scale`.
pub fn fill_rounded_rect(pixmap: &mut Pixmap, rect: UiRect, radius: f32, color: Color, scale: f32) {
    if radius <= 0.0 {
        let Some(r) = tiny_skia::Rect::from_xywh(
            rect.x * scale,
            rect.y * scale,
            rect.w * scale,
            rect.h * scale,
        ) else {
            return;
        };
        let mut paint = Paint::default();
        paint.set_color(color);
        paint.anti_alias = true;
        pixmap.fill_rect(r, &paint, Transform::identity(), None);
        return;
    }
    let Some(path) = rounded_rect_path(rect, radius, scale) else {
        return;
    };
    let mut paint = Paint::default();
    paint.set_color(color);
    paint.anti_alias = true;
    pixmap.fill_path(
        &path,
        &paint,
        FillRule::Winding,
        Transform::identity(),
        None,
    );
}

/// Stroke a rounded rectangle outline in logical coordinates scaled by `scale`.
pub fn stroke_rounded_rect(
    pixmap: &mut Pixmap,
    rect: UiRect,
    radius: f32,
    width: f32,
    color: Color,
    scale: f32,
) {
    let Some(path) = rounded_rect_path(rect, radius, scale) else {
        return;
    };
    let mut paint = Paint::default();
    paint.set_color(color);
    paint.anti_alias = true;
    let stroke = Stroke {
        width: (width * scale).max(1.0),
        ..Stroke::default()
    };
    pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
}

/// Blit an `RGBA8` image (e.g. screenshot thumbnail or preview) scaled into logical `dest` rect.
/// Uses 16.16 fixed-point stepping with an opaque fast path and clips negative origins safely.
pub fn blit_rgba_scaled(
    pixmap: &mut Pixmap,
    src_rgba: &[u8],
    src_w: u32,
    src_h: u32,
    dest: UiRect,
    scale: f32,
) {
    let sw = src_w as usize;
    let sh = src_h as usize;
    if sw == 0 || sh == 0 || src_rgba.len() < sw * sh * 4 {
        return;
    }
    let dx0 = (dest.x * scale).round() as i32;
    let dy0 = (dest.y * scale).round() as i32;
    let dw = (dest.w * scale).round().max(1.0) as i32;
    let dh = (dest.h * scale).round().max(1.0) as i32;
    let pw = pixmap.width() as i32;
    let ph = pixmap.height() as i32;

    let rx_start = (-dx0).max(0) as usize;
    let ry_start = (-dy0).max(0) as usize;
    let rx_end = (pw - dx0).clamp(0, dw) as usize;
    let ry_end = (ph - dy0).clamp(0, dh) as usize;
    if rx_start >= rx_end || ry_start >= ry_end {
        return;
    }

    let step_x = ((sw as u64) << 16) / (dw as u64);
    let step_y = ((sh as u64) << 16) / (dh as u64);
    let dst_data = pixmap.data_mut();
    let pwu = pw as usize;

    for ry in ry_start..ry_end {
        let py = (dy0 + ry as i32) as usize;
        let sy = (((ry as u64) * step_y) >> 16).min((sh - 1) as u64) as usize;
        let src_row = &src_rgba[sy * sw * 4..(sy + 1) * sw * 4];
        let dst_row_off = py * pwu;
        let mut sx_fp = (rx_start as u64) * step_x;
        for rx in rx_start..rx_end {
            let sx = (sx_fp >> 16).min((sw - 1) as u64) as usize;
            sx_fp += step_x;
            let soff = sx * 4;
            let doff = (dst_row_off + (dx0 + rx as i32) as usize) * 4;
            let a = src_row[soff + 3];
            if a == 255 {
                dst_data[doff..doff + 4].copy_from_slice(&src_row[soff..soff + 4]);
            } else {
                let au = u16::from(a);
                let pr = ((u16::from(src_row[soff]) * au + 128) >> 8) as u8;
                let pg = ((u16::from(src_row[soff + 1]) * au + 128) >> 8) as u8;
                let pb = ((u16::from(src_row[soff + 2]) * au + 128) >> 8) as u8;
                dst_data[doff..doff + 4].copy_from_slice(&[pr, pg, pb, a]);
            }
        }
    }
}

/// Cached 30x-100x scaled premultiplied RGBA blitter for steady-state `F7` image preview frames.
#[allow(clippy::too_many_arguments)]
pub fn blit_rgba_scaled_cached(
    pixmap: &mut Pixmap,
    cache_key: &str,
    src_rgba: &[u8],
    src_w: u32,
    src_h: u32,
    dst: UiRect,
    scale: f32,
) {
    let sw = src_w as usize;
    let sh = src_h as usize;
    if sw == 0 || sh == 0 || src_rgba.len() < sw * sh * 4 {
        return;
    }
    let dx0 = (dst.x * scale).round() as i32;
    let dy0 = (dst.y * scale).round() as i32;
    let dw = (dst.w * scale).round().max(1.0) as usize;
    let dh = (dst.h * scale).round().max(1.0) as usize;

    let mut hasher = DefaultHasher::new();
    cache_key.hash(&mut hasher);
    let key = (hasher.finish(), src_w, src_h, dw as u32, dh as u32);
    type Slot = ((u64, u32, u32, u32, u32), Arc<[u8]>);
    static SCALED_CACHE: OnceLock<Mutex<Vec<Slot>>> = OnceLock::new();
    let cache = SCALED_CACHE.get_or_init(|| Mutex::new(Vec::with_capacity(32)));

    let cached_buf = cache.lock().ok().and_then(|mut g| {
        g.iter().position(|(k, _)| *k == key).map(|idx| {
            let entry = g.remove(idx);
            let arc = Arc::clone(&entry.1);
            g.push(entry);
            arc
        })
    });

    let premul: Arc<[u8]> = if let Some(hit) = cached_buf {
        hit
    } else {
        let mut buf = vec![0u8; dw * dh * 4];
        let x_step = ((sw as u64) << 16) / (dw as u64);
        let y_step = ((sh as u64) << 16) / (dh as u64);
        for ly in 0..dh {
            let sy = (((ly as u64) * y_step) >> 16).min((sh - 1) as u64) as usize;
            let src_row = &src_rgba[sy * sw * 4..(sy + 1) * sw * 4];
            let dst_row = &mut buf[ly * dw * 4..(ly + 1) * dw * 4];
            let mut sx_fp = 0u64;
            for dpx in dst_row.as_chunks_mut::<4>().0 {
                let sx = (sx_fp >> 16).min((sw - 1) as u64) as usize;
                sx_fp += x_step;
                let soff = sx * 4;
                let a = src_row[soff + 3];
                if a == 255 {
                    *dpx = [src_row[soff], src_row[soff + 1], src_row[soff + 2], 255];
                } else {
                    let au = u16::from(a);
                    *dpx = [
                        ((u16::from(src_row[soff]) * au + 128) >> 8) as u8,
                        ((u16::from(src_row[soff + 1]) * au + 128) >> 8) as u8,
                        ((u16::from(src_row[soff + 2]) * au + 128) >> 8) as u8,
                        a,
                    ];
                }
            }
        }
        let arc: Arc<[u8]> = Arc::from(buf);
        if let Ok(mut g) = cache.lock() {
            if g.len() >= 32 {
                g.remove(0);
            }
            g.push((key, Arc::clone(&arc)));
        }
        arc
    };

    let pw = pixmap.width() as i32;
    let ph = pixmap.height() as i32;
    let x_start = dx0.max(0);
    let y_start = dy0.max(0);
    let x_end = (dx0 + dw as i32).min(pw);
    let y_end = (dy0 + dh as i32).min(ph);
    if x_start >= x_end || y_start >= y_end {
        return;
    }
    let src_x0 = (x_start - dx0) as usize;
    let copy_bytes = ((x_end - x_start) as usize) * 4;
    let dst_stride = (pw as usize) * 4;
    let dst_data = pixmap.data_mut();
    for py in y_start..y_end {
        let ly = (py - dy0) as usize;
        let s_off = (ly * dw + src_x0) * 4;
        let d_off = (py as usize) * dst_stride + (x_start as usize) * 4;
        dst_data[d_off..d_off + copy_bytes].copy_from_slice(&premul[s_off..s_off + copy_bytes]);
    }
}

/// Blit an `RGBA8` image at 1:1 native pixel resolution clipped strictly to logical `viewport`.
#[allow(clippy::too_many_arguments)]
pub fn blit_rgba_actual_clipped(
    pixmap: &mut Pixmap,
    src_rgba: &[u8],
    src_w: u32,
    src_h: u32,
    viewport: UiRect,
    scroll_y: f32,
    scale: f32,
) {
    let sw = src_w as usize;
    let sh = src_h as usize;
    if sw == 0 || sh == 0 || src_rgba.len() < sw * sh * 4 {
        return;
    }
    let pw = pixmap.width() as usize;
    let ph = pixmap.height() as usize;
    let vx0 = (viewport.x * scale).round().max(0.0) as usize;
    let vy0 = (viewport.y * scale).round().max(0.0) as usize;
    let vw = (viewport.w * scale).round().max(1.0) as usize;
    let vh = (viewport.h * scale).round().max(1.0) as usize;
    let vx1 = (vx0 + vw).min(pw);
    let vy1 = (vy0 + vh).min(ph);
    if vx0 >= vx1 || vy0 >= vy1 {
        return;
    }

    let x_pad = vw.saturating_sub(sw) / 2;
    let y_pad = vh.saturating_sub(sh) / 2;
    let src_x_off = sw.saturating_sub(vw) / 2;
    let max_scroll_px = sh.saturating_sub(vh);
    let src_y_off = ((scroll_y * scale).round().max(0.0) as usize).min(max_scroll_px);

    let px_start = (vx0 + x_pad).min(vx1);
    let px_count = (vx1 - px_start).min(sw.saturating_sub(src_x_off));
    if px_count == 0 {
        return;
    }

    let dst_data = pixmap.data_mut();
    for py in (vy0 + y_pad).min(vy1)..vy1 {
        let sy = (py - vy0 - y_pad) + src_y_off;
        if sy >= sh {
            break;
        }
        let s_off = (sy * sw + src_x_off) * 4;
        let d_off = (py * pw + px_start) * 4;
        let src_slice = &src_rgba[s_off..s_off + px_count * 4];
        let dst_slice = &mut dst_data[d_off..d_off + px_count * 4];
        if src_slice.as_chunks::<4>().0.iter().all(|p| p[3] == 255) {
            dst_slice.copy_from_slice(src_slice);
            continue;
        }
        for (spx, dpx) in src_slice
            .as_chunks::<4>()
            .0
            .iter()
            .zip(dst_slice.as_chunks_mut::<4>().0.iter_mut())
        {
            if spx[3] == 255 {
                *dpx = *spx;
            } else {
                let a = u16::from(spx[3]);
                *dpx = [
                    ((u16::from(spx[0]) * a + 128) >> 8) as u8,
                    ((u16::from(spx[1]) * a + 128) >> 8) as u8,
                    ((u16::from(spx[2]) * a + 128) >> 8) as u8,
                    spx[3],
                ];
            }
        }
    }
}

pub use crate::canvas_fast::pixmap_rgba_to_wl_argb8888;

fn rounded_rect_path(rect: UiRect, radius: f32, scale: f32) -> Option<Path> {
    let x = rect.x * scale;
    let y = rect.y * scale;
    let w = rect.w * scale;
    let h = rect.h * scale;
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    let r = (radius * scale).clamp(0.0, (w * 0.5).min(h * 0.5));
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.quad_to(x + w, y, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.quad_to(x + w, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.quad_to(x, y + h, x, y + h - r);
    pb.line_to(x, y + r);
    pb.quad_to(x, y, x + r, y);
    pb.close();
    pb.finish()
}
