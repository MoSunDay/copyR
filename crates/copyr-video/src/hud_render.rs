//! Pure `tiny-skia` HiDPI renderer and hit-tester for the floating recording control bar HUD.

use tiny_skia::{Color, FillRule, Paint, PathBuilder, Pixmap, Rect, Stroke, Transform};

use crate::model::format_duration_mmss;

/// Logical width of the floating recording HUD pill.
pub const HUD_LOGICAL_WIDTH: u32 = 286;
/// Logical height of the floating recording HUD pill.
pub const HUD_LOGICAL_HEIGHT: u32 = 40;
/// Logical edge margin applied via `zwlr_layer_surface_v1.set_margin`.
pub const HUD_LOGICAL_MARGIN: u32 = 12;
/// Internal pixel raster scale (paired with `wp_viewporter` for crisp HiDPI rendering).
pub const HUD_BUFFER_SCALE: u32 = 2;

/// Clickable button actions exposed on the floating recording control bar HUD.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HudHitAction {
    Stop,
    Cancel,
}

const STOP_BTN: (f32, f32, f32, f32) = (176.0, 6.0, 72.0, 28.0);
const CANCEL_BTN: (f32, f32, f32, f32) = (254.0, 6.0, 26.0, 28.0);

/// Pure hit-test mapping HUD logical coordinates to [`HudHitAction`].
pub fn hit_test_hud(logical_x: f64, logical_y: f64) -> Option<HudHitAction> {
    let x = logical_x as f32;
    let y = logical_y as f32;
    if point_in_rect(x, y, STOP_BTN) {
        return Some(HudHitAction::Stop);
    }
    if point_in_rect(x, y, CANCEL_BTN) {
        return Some(HudHitAction::Cancel);
    }
    None
}

/// Render the floating recording HUD pill into an `RGBA8` buffer (`width`, `height`, `rgba`).
pub fn render_hud_rgba(elapsed_ms: u64, rec_w: u32, rec_h: u32, scale: u32) -> (u32, u32, Vec<u8>) {
    let pulse_on = (elapsed_ms / 500).is_multiple_of(2);
    let timer = format_duration_mmss(elapsed_ms);
    render_hud_rgba_parts(pulse_on, Some(&timer), rec_w, rec_h, scale)
}

/// Render static HUD chrome + pulsing dot (without timer digits) for [`crate::hud_template`].
pub(crate) fn render_hud_base_rgba(
    pulse_on: bool,
    rec_w: u32,
    rec_h: u32,
    scale: u32,
) -> (u32, u32, Vec<u8>) {
    render_hud_rgba_parts(pulse_on, None, rec_w, rec_h, scale)
}

fn render_hud_rgba_parts(
    pulse_on: bool,
    timer: Option<&str>,
    rec_w: u32,
    rec_h: u32,
    scale: u32,
) -> (u32, u32, Vec<u8>) {
    let s = scale.clamp(1, 3);
    let pw = HUD_LOGICAL_WIDTH * s;
    let ph = HUD_LOGICAL_HEIGHT * s;
    let mut pixmap = Pixmap::new(pw, ph).expect("hud pixmap");
    pixmap.fill(Color::TRANSPARENT);
    let sf = s as f32;

    // Outer dark pill + subtle crimson border
    fill_round_rect(
        &mut pixmap,
        1.0,
        1.0,
        HUD_LOGICAL_WIDTH as f32 - 2.0,
        HUD_LOGICAL_HEIGHT as f32 - 2.0,
        10.0,
        Color::from_rgba8(18, 22, 32, 240),
        sf,
    );
    stroke_round_rect(
        &mut pixmap,
        1.0,
        1.0,
        HUD_LOGICAL_WIDTH as f32 - 2.0,
        HUD_LOGICAL_HEIGHT as f32 - 2.0,
        10.0,
        1.4,
        Color::from_rgba8(239, 68, 68, 210),
        sf,
    );

    // Pulsing red recording indicator dot
    let dot_color = if pulse_on {
        Color::from_rgba8(239, 68, 68, 255)
    } else {
        Color::from_rgba8(160, 44, 44, 210)
    };
    fill_round_rect(&mut pixmap, 12.0, 14.0, 12.0, 12.0, 6.0, dot_color, sf);

    // Timer text "MM:SS" + compact dims "WxH"
    if let Some(t) = timer {
        draw_bitmap_label(&mut pixmap, t, 30.0, 13.0, 2, [248, 250, 252, 255], s);
    }
    let dims = format!("{rec_w}x{rec_h}");
    draw_bitmap_label(&mut pixmap, &dims, 96.0, 16.0, 1, [156, 163, 175, 255], s);

    // Red STOP button with crisp white square icon + "STOP"
    fill_round_rect(
        &mut pixmap,
        STOP_BTN.0,
        STOP_BTN.1,
        STOP_BTN.2,
        STOP_BTN.3,
        6.0,
        Color::from_rgba8(220, 38, 38, 255),
        sf,
    );
    fill_round_rect(
        &mut pixmap,
        STOP_BTN.0 + 9.0,
        STOP_BTN.1 + 9.0,
        10.0,
        10.0,
        2.0,
        Color::from_rgba8(255, 255, 255, 255),
        sf,
    );
    draw_bitmap_label(
        &mut pixmap,
        "STOP",
        STOP_BTN.0 + 25.0,
        STOP_BTN.1 + 10.5,
        1,
        [255, 255, 255, 255],
        s,
    );

    // Subtle gray Cancel ('X') button
    fill_round_rect(
        &mut pixmap,
        CANCEL_BTN.0,
        CANCEL_BTN.1,
        CANCEL_BTN.2,
        CANCEL_BTN.3,
        6.0,
        Color::from_rgba8(55, 65, 81, 235),
        sf,
    );
    draw_bitmap_label(
        &mut pixmap,
        "X",
        CANCEL_BTN.0 + 10.5,
        CANCEL_BTN.1 + 10.5,
        1,
        [229, 231, 235, 255],
        s,
    );

    (pw, ph, pixmap.take())
}

/// Convert premultiplied `RGBA8` from [`render_hud_rgba`] into Wayland `ARGB8888` (`[B, G, R, A]`).
pub fn write_hud_argb8888(elapsed_ms: u64, rec_w: u32, rec_h: u32, scale: u32, dst: &mut [u8]) {
    let (_, _, rgba) = render_hud_rgba(elapsed_ms, rec_w, rec_h, scale);
    let len = rgba.len().min(dst.len());
    for (src_px, dst_px) in rgba[..len]
        .as_chunks::<4>()
        .0
        .iter()
        .zip(dst[..len].as_chunks_mut::<4>().0)
    {
        *dst_px = [src_px[2], src_px[1], src_px[0], src_px[3]];
    }
}

fn point_in_rect(x: f32, y: f32, r: (f32, f32, f32, f32)) -> bool {
    x >= r.0 && x <= r.0 + r.2 && y >= r.1 && y <= r.1 + r.3
}

#[allow(clippy::too_many_arguments)]
fn fill_round_rect(
    pixmap: &mut Pixmap,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    color: Color,
    scale: f32,
) {
    let Some(path) = build_round_rect(x * scale, y * scale, w * scale, h * scale, r * scale) else {
        return;
    };
    let mut paint = Paint {
        anti_alias: true,
        ..Paint::default()
    };
    paint.set_color(color);
    pixmap.fill_path(
        &path,
        &paint,
        FillRule::Winding,
        Transform::identity(),
        None,
    );
}

#[allow(clippy::too_many_arguments)]
fn stroke_round_rect(
    pixmap: &mut Pixmap,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    width: f32,
    color: Color,
    scale: f32,
) {
    let Some(path) = build_round_rect(x * scale, y * scale, w * scale, h * scale, r * scale) else {
        return;
    };
    let mut paint = Paint {
        anti_alias: true,
        ..Paint::default()
    };
    paint.set_color(color);
    let stroke = Stroke {
        width: width * scale,
        ..Stroke::default()
    };
    pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
}

fn build_round_rect(x: f32, y: f32, w: f32, h: f32, radius: f32) -> Option<tiny_skia::Path> {
    let r = radius.min(w * 0.5).min(h * 0.5);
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

fn draw_bitmap_label(
    pixmap: &mut Pixmap,
    label: &str,
    x: f32,
    y: f32,
    glyph_scale: u32,
    rgba: [u8; 4],
    buf_scale: u32,
) {
    let px = (glyph_scale * buf_scale) as f32;
    let mut pen_x = x * (buf_scale as f32);
    let base_y = y * (buf_scale as f32);
    let mut paint = Paint::default();
    paint.set_color(Color::from_rgba8(rgba[0], rgba[1], rgba[2], rgba[3]));
    for ch in label.bytes() {
        let rows = glyph_5x7(ch);
        for (ry, bits) in rows.iter().enumerate() {
            for rx in 0..5usize {
                if (bits >> (4 - rx)) & 1 == 1 {
                    if let Some(rect) =
                        Rect::from_xywh(pen_x + (rx as f32) * px, base_y + (ry as f32) * px, px, px)
                    {
                        pixmap.fill_rect(rect, &paint, Transform::identity(), None);
                    }
                }
            }
        }
        pen_x += 6.0 * px;
    }
}

pub(crate) fn glyph_5x7(ch: u8) -> [u8; 7] {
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
        b':' => [0x00, 0x04, 0x04, 0x00, 0x04, 0x04, 0x00],
        b'x' => [0x00, 0x00, 0x11, 0x0A, 0x04, 0x0A, 0x11],
        b'X' => [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11],
        b'S' => [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
        b'T' => [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        b'O' => [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        b'P' => [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
        _ => [0x00; 7],
    }
}
