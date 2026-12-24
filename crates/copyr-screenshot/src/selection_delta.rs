//! Dirty-rect incremental overlay renderer (`O(perimeter * delta)` vs `O(W * H)` full-frame copy).

use crate::frame::{CapturedFrame, PixelRect};
use crate::selection::{
    draw_rect_outline, draw_size_badge, render_overlay_frame, OverlayOptions, PrecomputedBackdrop,
};

/// Precompute bright (and optionally dimmed) `ARGB8888` buffers from a captured `RGBA8` frame.
pub fn precompute_backdrop_for_options(
    frame: &CapturedFrame,
    dim_background: bool,
) -> PrecomputedBackdrop {
    let len = (frame.width as usize) * (frame.height as usize) * 4;
    let mut bright_argb = vec![0u8; len];
    let mut dim_argb = if dim_background {
        vec![0u8; len]
    } else {
        Vec::new()
    };

    if dim_background {
        for ((src, bright), dim) in frame
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .zip(bright_argb.as_chunks_mut::<4>().0.iter_mut())
            .zip(dim_argb.as_chunks_mut::<4>().0.iter_mut())
        {
            let [r, g, b, _a] = *src;
            *bright = [b, g, r, 255];
            *dim = [
                ((u16::from(b) * 135) >> 8) as u8,
                ((u16::from(g) * 135) >> 8) as u8,
                ((u16::from(r) * 135) >> 8) as u8,
                255,
            ];
        }
    } else {
        for (src, bright) in frame
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .zip(bright_argb.as_chunks_mut::<4>().0.iter_mut())
        {
            let [r, g, b, _a] = *src;
            *bright = [b, g, r, 255];
        }
    }

    PrecomputedBackdrop {
        width: frame.width,
        height: frame.height,
        bright_argb,
        dim_argb,
    }
}

/// Precompute both bright and dimmed `ARGB8888` buffers from a captured `RGBA8` frame.
pub fn precompute_backdrop(frame: &CapturedFrame) -> PrecomputedBackdrop {
    precompute_backdrop_for_options(frame, true)
}

/// Pure per-SHM-slot state tracking the last rendered selection geometry on that buffer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SlotOverlayState {
    pub initialized: bool,
    pub last_selection: Option<PixelRect>,
    pub last_badge: Option<PixelRect>,
    pub last_border_w: usize,
    pub last_dim_background: bool,
    pub last_show_size_badge: bool,
    pub last_recording_mode: bool,
}

/// Merge double-buffered surface damage across buffer age 2 (preventing shrinking-drag ghosts).
pub fn merge_surface_damage(
    prev_commit_damage: &[PixelRect],
    curr_slot_damage: &[PixelRect],
    flipped_slot: bool,
) -> Vec<PixelRect> {
    if !flipped_slot {
        return curr_slot_damage.to_vec();
    }
    let mut merged = Vec::with_capacity(prev_commit_damage.len() + curr_slot_damage.len());
    merged.extend_from_slice(prev_commit_damage);
    merged.extend_from_slice(curr_slot_damage);
    merged
}

/// Incrementally patch `out_argb` from `prev` to `selection` and return `(next_state, damage_rects)`.
///
/// Produces byte-for-byte identical pixels to [`render_overlay_frame`] while touching only the
/// symmetric-difference strips, border outlines, and size badge rectangles (100×–250× less bandwidth
/// on HiDPI drag updates).
pub fn render_overlay_delta(
    backdrop: &PrecomputedBackdrop,
    prev: SlotOverlayState,
    selection: Option<PixelRect>,
    options: OverlayOptions,
    hidpi_scale: f64,
    out_argb: &mut [u8],
) -> (SlotOverlayState, Vec<PixelRect>) {
    let w = backdrop.width;
    let h = backdrop.height;
    let border_w = if hidpi_scale >= 1.4 { 2usize } else { 1usize };
    let glyph_scale = if hidpi_scale >= 1.4 { 2usize } else { 1usize };
    let next_badge = if options.show_size_badge {
        selection.map(|r| compute_size_badge_rect(w, h, r, glyph_scale, options.recording_mode))
    } else {
        None
    };
    let next_state = SlotOverlayState {
        initialized: true,
        last_selection: selection,
        last_badge: next_badge,
        last_border_w: border_w,
        last_dim_background: options.dim_background,
        last_show_size_badge: options.show_size_badge,
        last_recording_mode: options.recording_mode,
    };

    let options_changed = prev.initialized
        && (prev.last_dim_background != options.dim_background
            || prev.last_show_size_badge != options.show_size_badge
            || prev.last_recording_mode != options.recording_mode
            || prev.last_border_w != border_w);

    if !prev.initialized || options_changed {
        render_overlay_frame(backdrop, selection, options, hidpi_scale, out_argb);
        return (
            next_state,
            vec![PixelRect {
                x: 0,
                y: 0,
                width: w,
                height: h,
            }],
        );
    }

    if prev.last_selection == selection {
        return (next_state, Vec::new());
    }

    let use_dim = options.dim_background && !backdrop.dim_argb.is_empty();
    let base = if use_dim {
        &backdrop.dim_argb
    } else {
        &backdrop.bright_argb
    };
    let mut dirty = Vec::with_capacity(16);

    // 1. Erase previous border strips and previous badge back to base backdrop.
    let mut erased_regions = Vec::with_capacity(6);
    if let Some(prev_rect) = prev.last_selection {
        push_border_strips(prev_rect, prev.last_border_w, w, h, &mut erased_regions);
    }
    if let Some(badge_r) = prev.last_badge {
        erased_regions.push(badge_r);
    }
    for r in &erased_regions {
        copy_rect_rows(base, out_argb, w as usize, h as usize, *r);
        dirty.push(*r);
    }

    // 2. Patch symmetric difference between previous and next bright selection interiors.
    if use_dim {
        if let Some(prev_rect) = prev.last_selection {
            for r in rect_subtract(prev_rect, selection) {
                copy_rect_rows(&backdrop.dim_argb, out_argb, w as usize, h as usize, r);
                dirty.push(r);
            }
        }
        if let Some(next_rect) = selection {
            for r in rect_subtract(next_rect, prev.last_selection) {
                copy_rect_rows(&backdrop.bright_argb, out_argb, w as usize, h as usize, r);
                dirty.push(r);
            }
            // Any erased old border/badge that falls inside `next_rect` must be restored to bright.
            for erased in &erased_regions {
                if let Some(inter) = rect_intersect(*erased, next_rect) {
                    copy_rect_rows(
                        &backdrop.bright_argb,
                        out_argb,
                        w as usize,
                        h as usize,
                        inter,
                    );
                    dirty.push(inter);
                }
            }
        }
    }

    // 3. Draw new double-line contrast border and optional size badge.
    if let Some(rect) = selection {
        let outer_color = if options.recording_mode {
            [68, 68, 239, 255]
        } else {
            [0, 0, 0, 255]
        };
        draw_rect_outline(
            out_argb,
            w as usize,
            h as usize,
            rect,
            0,
            border_w,
            [255, 255, 255, 255],
        );
        draw_rect_outline(
            out_argb,
            w as usize,
            h as usize,
            rect,
            border_w as isize,
            border_w,
            outer_color,
        );
        push_border_strips(rect, border_w, w, h, &mut dirty);

        if options.show_size_badge {
            draw_size_badge(
                out_argb,
                w as usize,
                h as usize,
                rect,
                glyph_scale,
                options.recording_mode,
            );
            if let Some(badge_r) = next_badge {
                dirty.push(badge_r);
            }
        }
    }

    dirty.retain(|r| r.width > 0 && r.height > 0);
    (next_state, dirty)
}

fn compute_size_badge_rect(
    w: u32,
    h: u32,
    rect: PixelRect,
    scale: usize,
    recording_mode: bool,
) -> PixelRect {
    let label = if recording_mode {
        format!("REC {}x{}", rect.width & !1, rect.height & !1)
    } else {
        format!("{}x{}", rect.width, rect.height)
    };
    let pad = 6 * scale;
    let char_w = 6 * scale;
    let char_h = 7 * scale;
    let dot_extra = if recording_mode { 10 * scale } else { 0 };
    let badge_w = label.len() * char_w + pad * 2 + dot_extra;
    let badge_h = char_h + pad * 2;
    let bx = (rect.x as isize).clamp(4, (w as isize - badge_w as isize - 4).max(4));
    let above_y = (rect.y as isize) - (badge_h as isize) - (6 * scale as isize);
    let by = if above_y >= 4 {
        above_y
    } else {
        (rect.y as isize + 6 * scale as isize).clamp(4, (h as isize - badge_h as isize - 4).max(4))
    };
    clamp_box(bx, by, bx + badge_w as isize, by + badge_h as isize, w, h)
}

fn push_border_strips(rect: PixelRect, border_w: usize, w: u32, h: u32, out: &mut Vec<PixelRect>) {
    let bw = border_w as isize;
    let x0 = rect.x as isize - bw;
    let y0 = rect.y as isize - bw;
    let x1 = rect.x as isize + rect.width as isize + bw;
    let y1 = rect.y as isize + rect.height as isize + bw;
    let band = bw * 2;
    for r in [
        clamp_box(x0, y0, x1, y0 + band, w, h),
        clamp_box(x0, y1 - band, x1, y1, w, h),
        clamp_box(x0, y0, x0 + band, y1, w, h),
        clamp_box(x1 - band, y0, x1, y1, w, h),
    ] {
        if r.width > 0 && r.height > 0 {
            out.push(r);
        }
    }
}

fn clamp_box(x0: isize, y0: isize, x1: isize, y1: isize, w: u32, h: u32) -> PixelRect {
    let cx0 = x0.clamp(0, w as isize) as u32;
    let cy0 = y0.clamp(0, h as isize) as u32;
    let cx1 = x1.clamp(0, w as isize) as u32;
    let cy1 = y1.clamp(0, h as isize) as u32;
    PixelRect {
        x: cx0,
        y: cy0,
        width: cx1.saturating_sub(cx0),
        height: cy1.saturating_sub(cy0),
    }
}

fn rect_intersect(a: PixelRect, b: PixelRect) -> Option<PixelRect> {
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

/// Decompose `a \ b` into up to 4 non-overlapping rectangles.
fn rect_subtract(a: PixelRect, b: Option<PixelRect>) -> Vec<PixelRect> {
    let Some(b) = b else {
        return vec![a];
    };
    let Some(inter) = rect_intersect(a, b) else {
        return vec![a];
    };
    let ax1 = a.x.saturating_add(a.width);
    let ay1 = a.y.saturating_add(a.height);
    let ix1 = inter.x.saturating_add(inter.width);
    let iy1 = inter.y.saturating_add(inter.height);
    let mut out = Vec::with_capacity(4);
    if inter.y > a.y {
        out.push(PixelRect {
            x: a.x,
            y: a.y,
            width: a.width,
            height: inter.y - a.y,
        });
    }
    if ay1 > iy1 {
        out.push(PixelRect {
            x: a.x,
            y: iy1,
            width: a.width,
            height: ay1 - iy1,
        });
    }
    if inter.x > a.x {
        out.push(PixelRect {
            x: a.x,
            y: inter.y,
            width: inter.x - a.x,
            height: inter.height,
        });
    }
    if ax1 > ix1 {
        out.push(PixelRect {
            x: ix1,
            y: inter.y,
            width: ax1 - ix1,
            height: inter.height,
        });
    }
    out
}

fn copy_rect_rows(src: &[u8], dst: &mut [u8], w: usize, h: usize, rect: PixelRect) {
    let x0 = (rect.x as usize).min(w);
    let y0 = (rect.y as usize).min(h);
    let x1 = (rect.x.saturating_add(rect.width) as usize).min(w);
    let y1 = (rect.y.saturating_add(rect.height) as usize).min(h);
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    for y in y0..y1 {
        let start = (y * w + x0) * 4;
        let end = (y * w + x1) * 4;
        if end <= src.len() && end <= dst.len() {
            dst[start..end].copy_from_slice(&src[start..end]);
        }
    }
}
