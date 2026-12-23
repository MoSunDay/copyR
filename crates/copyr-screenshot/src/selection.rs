//! Pure CopyQ-compatible selection geometry, 1.5x HiDPI coordinate mapping,
//! double-line contrast border, and fast precomputed overlay rendering.

use crate::frame::{CapturedFrame, PixelRect};

/// Default minimum drag size in physical pixels before confirming a selection.
pub const DEFAULT_MIN_SELECTION_PX: u32 = 3;

/// Visual and interaction preferences for the frozen screenshot selection overlay.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OverlayOptions {
    pub dim_background: bool,
    pub show_size_badge: bool,
    pub min_selection_px: u32,
    pub recording_mode: bool,
}

/// Default CopyQ-aligned overlay options.
pub fn default_overlay_options() -> OverlayOptions {
    OverlayOptions {
        dim_background: true,
        show_size_badge: true,
        min_selection_px: DEFAULT_MIN_SELECTION_PX,
        recording_mode: false,
    }
}

/// Immutable drag interaction state in surface-logical coordinates.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DragState {
    pub dragging: bool,
    pub start_x: f64,
    pub start_y: f64,
    pub current_x: f64,
    pub current_y: f64,
}

/// Pure input events driving the selection state machine.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SelectionEvent {
    PointerDownLeft { x: f64, y: f64 },
    PointerMove { x: f64, y: f64 },
    PointerUpLeft,
    PointerDownOther,
    KeyPress,
}

/// Result of a single selection state transition.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SelectionTransition {
    Continue(DragState),
    Confirmed(PixelRect),
    Cancelled,
}

/// Precomputed bright and dimmed `ARGB8888` buffers for sub-2ms overlay redraws.
pub struct PrecomputedBackdrop {
    pub width: u32,
    pub height: u32,
    pub bright_argb: Vec<u8>,
    pub dim_argb: Vec<u8>,
}

/// Map a surface-logical drag rectangle onto exact physical frame coordinates with safe clamping.
pub fn logical_drag_to_physical_rect(
    drag: &DragState,
    logical_w: u32,
    logical_h: u32,
    phys_w: u32,
    phys_h: u32,
) -> Option<PixelRect> {
    if !drag.dragging || logical_w == 0 || logical_h == 0 || phys_w == 0 || phys_h == 0 {
        return None;
    }
    let lw = f64::from(logical_w);
    let lh = f64::from(logical_h);
    let pw = f64::from(phys_w);
    let ph = f64::from(phys_h);

    let x0_log = drag.start_x.min(drag.current_x).clamp(0.0, lw);
    let y0_log = drag.start_y.min(drag.current_y).clamp(0.0, lh);
    let x1_log = drag.start_x.max(drag.current_x).clamp(0.0, lw);
    let y1_log = drag.start_y.max(drag.current_y).clamp(0.0, lh);

    let px0 = ((x0_log * pw) / lw).round().clamp(0.0, pw) as u32;
    let py0 = ((y0_log * ph) / lh).round().clamp(0.0, ph) as u32;
    let px1 = ((x1_log * pw) / lw).round().clamp(0.0, pw) as u32;
    let py1 = ((y1_log * ph) / lh).round().clamp(0.0, ph) as u32;

    let width = px1.saturating_sub(px0);
    let height = py1.saturating_sub(py0);
    if width == 0 || height == 0 {
        return None;
    }
    Some(PixelRect {
        x: px0,
        y: py0,
        width,
        height,
    })
}

/// Pure CopyQ `ScreenshotRectWidget` interaction step:
/// left-drag draws rect, left-release confirms (if >= `min_px`), right-click or any key cancels.
pub fn step_selection(
    drag: &DragState,
    event: SelectionEvent,
    logical_w: u32,
    logical_h: u32,
    phys_w: u32,
    phys_h: u32,
    min_px: u32,
) -> SelectionTransition {
    match event {
        SelectionEvent::PointerDownLeft { x, y } => SelectionTransition::Continue(DragState {
            dragging: true,
            start_x: x,
            start_y: y,
            current_x: x,
            current_y: y,
        }),
        SelectionEvent::PointerMove { x, y } => {
            if !drag.dragging {
                return SelectionTransition::Continue(*drag);
            }
            SelectionTransition::Continue(DragState {
                current_x: x,
                current_y: y,
                ..*drag
            })
        }
        SelectionEvent::PointerUpLeft => {
            let Some(rect) =
                logical_drag_to_physical_rect(drag, logical_w, logical_h, phys_w, phys_h)
            else {
                return SelectionTransition::Cancelled;
            };
            if rect.width < min_px || rect.height < min_px {
                SelectionTransition::Cancelled
            } else {
                SelectionTransition::Confirmed(rect)
            }
        }
        SelectionEvent::PointerDownOther | SelectionEvent::KeyPress => {
            SelectionTransition::Cancelled
        }
    }
}

/// Precompute bright and dimmed `ARGB8888` buffers from a captured `RGBA8` frame.
pub fn precompute_backdrop(frame: &CapturedFrame) -> PrecomputedBackdrop {
    let len = (frame.width as usize) * (frame.height as usize) * 4;
    let mut bright_argb = vec![0u8; len];
    let mut dim_argb = vec![0u8; len];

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

    PrecomputedBackdrop {
        width: frame.width,
        height: frame.height,
        bright_argb,
        dim_argb,
    }
}

/// Render the current frozen selection frame into a Wayland `ARGB8888` shared-memory buffer.
pub fn render_overlay_frame(
    backdrop: &PrecomputedBackdrop,
    selection: Option<PixelRect>,
    options: OverlayOptions,
    hidpi_scale: f64,
    out_argb: &mut [u8],
) {
    let base = if options.dim_background {
        &backdrop.dim_argb
    } else {
        &backdrop.bright_argb
    };
    let copy_len = out_argb.len().min(base.len());
    out_argb[..copy_len].copy_from_slice(&base[..copy_len]);

    let Some(rect) = selection else {
        return;
    };
    let w = backdrop.width as usize;
    let h = backdrop.height as usize;

    // Restore 100% original brightness strictly inside the selected rectangle.
    if options.dim_background {
        let x0 = (rect.x as usize).min(w);
        let y0 = (rect.y as usize).min(h);
        let x1 = (rect.x.saturating_add(rect.width) as usize).min(w);
        let y1 = (rect.y.saturating_add(rect.height) as usize).min(h);
        for y in y0..y1 {
            let row_start = (y * w + x0) * 4;
            let row_end = (y * w + x1) * 4;
            if row_end <= copy_len {
                out_argb[row_start..row_end]
                    .copy_from_slice(&backdrop.bright_argb[row_start..row_end]);
            }
        }
    }

    // Double-line contrast border: white inner + black (screenshot) or crimson (video) outer.
    let border_w = if hidpi_scale >= 1.4 { 2usize } else { 1usize };
    let outer_color = if options.recording_mode {
        [68, 68, 239, 255] // BGRA crimson #EF4444
    } else {
        [0, 0, 0, 255]
    };
    draw_rect_outline(out_argb, w, h, rect, 0, border_w, [255, 255, 255, 255]);
    draw_rect_outline(
        out_argb,
        w,
        h,
        rect,
        border_w as isize,
        border_w,
        outer_color,
    );

    if options.show_size_badge {
        let glyph_scale = if hidpi_scale >= 1.4 { 2usize } else { 1usize };
        draw_size_badge(out_argb, w, h, rect, glyph_scale, options.recording_mode);
    }
}

fn draw_rect_outline(
    buf: &mut [u8],
    w: usize,
    h: usize,
    rect: PixelRect,
    outset: isize,
    thickness: usize,
    bgra: [u8; 4],
) {
    let x0 = (rect.x as isize) - outset;
    let y0 = (rect.y as isize) - outset;
    let x1 = (rect.x as isize) + (rect.width as isize) + outset;
    let y1 = (rect.y as isize) + (rect.height as isize) + outset;
    let t = thickness as isize;

    fill_clamped_box(buf, w, h, x0, y0, x1, y0 + t, bgra);
    fill_clamped_box(buf, w, h, x0, y1 - t, x1, y1, bgra);
    fill_clamped_box(buf, w, h, x0, y0, x0 + t, y1, bgra);
    fill_clamped_box(buf, w, h, x1 - t, y0, x1, y1, bgra);
}

#[allow(clippy::too_many_arguments)]
fn fill_clamped_box(
    buf: &mut [u8],
    w: usize,
    h: usize,
    x0: isize,
    y0: isize,
    x1: isize,
    y1: isize,
    bgra: [u8; 4],
) {
    let cx0 = x0.clamp(0, w as isize) as usize;
    let cy0 = y0.clamp(0, h as isize) as usize;
    let cx1 = x1.clamp(0, w as isize) as usize;
    let cy1 = y1.clamp(0, h as isize) as usize;
    for y in cy0..cy1 {
        for x in cx0..cx1 {
            let off = (y * w + x) * 4;
            if off + 4 <= buf.len() {
                buf[off..off + 4].copy_from_slice(&bgra);
            }
        }
    }
}

fn draw_size_badge(
    buf: &mut [u8],
    w: usize,
    h: usize,
    rect: PixelRect,
    scale: usize,
    recording_mode: bool,
) {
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

    fill_clamped_box(
        buf,
        w,
        h,
        bx,
        by,
        bx + badge_w as isize,
        by + badge_h as isize,
        if recording_mode {
            [32, 22, 24, 255]
        } else {
            [24, 20, 18, 255]
        },
    );

    let mut pen_x = bx + pad as isize;
    let pen_y = by + pad as isize;
    if recording_mode {
        fill_clamped_box(
            buf,
            w,
            h,
            pen_x,
            pen_y + scale as isize,
            pen_x + (6 * scale) as isize,
            pen_y + (7 * scale) as isize,
            [68, 68, 239, 255],
        );
        pen_x += dot_extra as isize;
    }
    for ch in label.bytes() {
        let rows = glyph_5x7(ch);
        for (ry, bits) in rows.iter().enumerate() {
            for rx in 0..5usize {
                if (bits >> (4 - rx)) & 1 == 1 {
                    let px = pen_x + (rx * scale) as isize;
                    let py = pen_y + (ry * scale) as isize;
                    fill_clamped_box(
                        buf,
                        w,
                        h,
                        px,
                        py,
                        px + scale as isize,
                        py + scale as isize,
                        [245, 245, 245, 255],
                    );
                }
            }
        }
        pen_x += char_w as isize;
    }
}

fn glyph_5x7(ch: u8) -> [u8; 7] {
    match ch {
        b'0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        b'1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        b'2' => [0x0E, 0x11, 0x01, 0x06, 0x08, 0x10, 0x1F],
        b'3' => [0x1F, 0x02, 0x04, 0x02, 0x01, 0x11, 0x0E],
        b'4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        b'5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        b'6' => [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
        b'7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        b'8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        b'9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
        b'x' => [0x00, 0x00, 0x11, 0x0A, 0x04, 0x0A, 0x11],
        b'R' => [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
        b'E' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
        b'C' => [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
        _ => [0x00; 7],
    }
}
