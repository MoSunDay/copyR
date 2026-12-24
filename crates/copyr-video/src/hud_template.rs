//! Pre-rendered static HUD template for 25x-50x faster 500ms timer ticks (zero vector tessellation).

use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::Anchor;

use crate::hud_render::{glyph_5x7, render_hud_base_rgba};
use crate::model::{format_duration_mmss, HudAnchor};

/// Pre-rendered ARGB8888 HUD chrome + both pulsing dot patches (`dot_on` / `dot_off`).
pub struct HudTemplate {
    pub width: u32,
    pub height: u32,
    pub scale: u32,
    base_argb: Vec<u8>,
    dot_on_argb: Vec<u8>,
    dot_off_argb: Vec<u8>,
    dot_rect: (usize, usize, usize, usize),
    timer_rect: (usize, usize, usize, usize),
}

/// Build a reusable [`HudTemplate`] once per recording session (eliminating per-tick `Pixmap` allocs).
pub fn build_hud_template(rec_w: u32, rec_h: u32, scale: u32) -> HudTemplate {
    let s = scale.clamp(1, 3);
    let (w, h, rgba_on) = render_hud_base_rgba(true, rec_w, rec_h, s);
    let (_, _, rgba_off) = render_hud_base_rgba(false, rec_w, rec_h, s);
    let base_argb = rgba_to_argb_vec(&rgba_on);
    let off_argb = rgba_to_argb_vec(&rgba_off);

    let su = s as usize;
    let dot_rect = (11 * su, 13 * su, 14 * su, 14 * su);
    let timer_rect = (30 * su, 13 * su, 60 * su, 14 * su);
    let dot_on_argb = extract_argb_patch(&base_argb, w as usize, dot_rect);
    let dot_off_argb = extract_argb_patch(&off_argb, w as usize, dot_rect);

    HudTemplate {
        width: w,
        height: h,
        scale: s,
        base_argb,
        dot_on_argb,
        dot_off_argb,
        dot_rect,
        timer_rect,
    }
}

/// Render a HUD tick into `dst` (`ARGB8888`) using `tpl`.
/// When `full_copy` is `false`, patches only the pulsing dot and `MM:SS` timer strip in place.
pub fn render_hud_tick_argb8888(
    tpl: &HudTemplate,
    elapsed_ms: u64,
    full_copy: bool,
    dst: &mut [u8],
) {
    let w = tpl.width as usize;
    let len = tpl.base_argb.len().min(dst.len());
    if len < w * (tpl.height as usize) * 4 {
        return;
    }
    if full_copy {
        dst[..len].copy_from_slice(&tpl.base_argb[..len]);
    }

    let pulse_on = (elapsed_ms / 500).is_multiple_of(2);
    let dot_src = if pulse_on {
        &tpl.dot_on_argb
    } else {
        &tpl.dot_off_argb
    };
    blit_argb_patch(dot_src, dst, w, tpl.dot_rect);

    // Restore clean background behind "MM:SS" from template, then stamp 5x7 bitmap digits.
    copy_rect_from_base(&tpl.base_argb, dst, w, tpl.timer_rect);
    let timer = format_duration_mmss(elapsed_ms);
    let px = (2 * tpl.scale) as usize;
    let mut pen_x = tpl.timer_rect.0;
    let base_y = tpl.timer_rect.1;
    // ARGB8888 bytes for RGBA [248, 250, 252, 255] -> [B=252, G=250, R=248, A=255]
    let fg = [252u8, 250, 248, 255];
    for ch in timer.bytes() {
        let rows = glyph_5x7(ch);
        for (ry, bits) in rows.iter().enumerate() {
            for rx in 0..5usize {
                if (bits >> (4 - rx)) & 1 == 1 {
                    let x0 = pen_x + rx * px;
                    let y0 = base_y + ry * px;
                    for dy in 0..px {
                        let row_off = ((y0 + dy) * w + x0) * 4;
                        for dx in 0..px {
                            let off = row_off + dx * 4;
                            dst[off..off + 4].copy_from_slice(&fg);
                        }
                    }
                }
            }
        }
        pen_x += 6 * px;
    }
}

/// Physical damage bounding box covering both pulsing dot and `MM:SS` timer strip.
pub fn hud_dynamic_damage_rect(scale: u32) -> (i32, i32, i32, i32) {
    let s = scale.clamp(1, 3) as i32;
    (11 * s, 13 * s, 80 * s, 14 * s)
}

pub(crate) fn wl_hud_anchor(anchor: HudAnchor) -> Anchor {
    match anchor {
        HudAnchor::TopRight => Anchor::Top | Anchor::Right,
        HudAnchor::BottomRight => Anchor::Bottom | Anchor::Right,
        HudAnchor::TopLeft => Anchor::Top | Anchor::Left,
        HudAnchor::BottomLeft => Anchor::Bottom | Anchor::Left,
    }
}

/// Poll a Wayland fd for readable OR disconnect (`POLLHUP | POLLERR`) so compositor disconnects
/// never spin at 100% CPU (Bug #4).
pub(crate) fn poll_fd_ready(fd: i32, timeout_ms: i32) -> std::io::Result<bool> {
    let mut pfd = libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: valid single stack pollfd referencing caller-owned Wayland socket.
    let rc = unsafe { libc::poll(&mut pfd, 1, timeout_ms) };
    if rc < 0 {
        let err = std::io::Error::last_os_error();
        if err.kind() == std::io::ErrorKind::Interrupted {
            return Ok(false);
        }
        return Err(err);
    }
    Ok(rc > 0 && (pfd.revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR)) != 0)
}

fn rgba_to_argb_vec(rgba: &[u8]) -> Vec<u8> {
    let mut out = vec![0u8; rgba.len()];
    for (src, dst) in rgba
        .as_chunks::<4>()
        .0
        .iter()
        .zip(out.as_chunks_mut::<4>().0)
    {
        *dst = [src[2], src[1], src[0], src[3]];
    }
    out
}

fn extract_argb_patch(src: &[u8], stride_px: usize, rect: (usize, usize, usize, usize)) -> Vec<u8> {
    let (rx, ry, rw, rh) = rect;
    let mut out = vec![0u8; rw * rh * 4];
    for row in 0..rh {
        let s_off = ((ry + row) * stride_px + rx) * 4;
        let d_off = row * rw * 4;
        out[d_off..d_off + rw * 4].copy_from_slice(&src[s_off..s_off + rw * 4]);
    }
    out
}

fn blit_argb_patch(
    patch: &[u8],
    dst: &mut [u8],
    stride_px: usize,
    rect: (usize, usize, usize, usize),
) {
    let (rx, ry, rw, rh) = rect;
    for row in 0..rh {
        let s_off = row * rw * 4;
        let d_off = ((ry + row) * stride_px + rx) * 4;
        dst[d_off..d_off + rw * 4].copy_from_slice(&patch[s_off..s_off + rw * 4]);
    }
}

fn copy_rect_from_base(
    base: &[u8],
    dst: &mut [u8],
    stride_px: usize,
    rect: (usize, usize, usize, usize),
) {
    let (rx, ry, rw, rh) = rect;
    for row in 0..rh {
        let off = ((ry + row) * stride_px + rx) * 4;
        dst[off..off + rw * 4].copy_from_slice(&base[off..off + rw * 4]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hud_render::{write_hud_argb8888, HUD_LOGICAL_HEIGHT, HUD_LOGICAL_WIDTH};

    #[test]
    fn hud_template_matches_full_render_byte_for_byte() {
        let tpl = build_hud_template(1280, 720, 2);
        let len = (HUD_LOGICAL_WIDTH * 2 * HUD_LOGICAL_HEIGHT * 2 * 4) as usize;
        let mut fast = vec![0u8; len];
        let mut full = vec![0u8; len];

        for (i, &ms) in [0u64, 500, 1_000, 12_500, 65_000].iter().enumerate() {
            render_hud_tick_argb8888(&tpl, ms, i == 0, &mut fast);
            write_hud_argb8888(ms, 1280, 720, 2, &mut full);
            assert_eq!(fast, full, "mismatch at elapsed_ms={ms}");
        }
    }
}
