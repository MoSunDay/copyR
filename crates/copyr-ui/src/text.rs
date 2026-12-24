//! Pure-Rust CJK + Latin system font discovery and cached anti-aliased glyph rasterizer.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use ab_glyph::{Font, FontArc, PxScale, ScaleFont};
use tiny_skia::{Color, Pixmap};

pub use crate::font_chain::system_font_chain;

const MAX_CACHED_GLYPHS: usize = 4096;

#[derive(Clone, Copy, Hash, PartialEq, Eq)]
struct GlyphKey {
    font_idx: u8,
    glyph_id: u16,
    size_q: u16,
}

struct CachedGlyph {
    width: u32,
    height: u32,
    min_x: i32,
    min_y: i32,
    alpha: Vec<u8>,
}

fn glyph_cache() -> &'static Mutex<HashMap<GlyphKey, CachedGlyph>> {
    static CACHE: OnceLock<Mutex<HashMap<GlyphKey, CachedGlyph>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::with_capacity(512)))
}

type ResolvedGlyph = (u8, ab_glyph::GlyphId, f32);

struct AsciiGlyphTable {
    ascii: [Option<ResolvedGlyph>; 128],
    ellipsis: Option<ResolvedGlyph>,
    cjk_uniform_adv: Option<f32>,
}

fn ascii_glyph_table() -> &'static AsciiGlyphTable {
    static TABLE: OnceLock<AsciiGlyphTable> = OnceLock::new();
    TABLE.get_or_init(|| {
        let fonts = system_font_chain();
        let unit = PxScale::from(1.0);
        let mut ascii = [None; 128];
        for (code, slot) in ascii.iter_mut().enumerate() {
            let ch = char::from(code as u8);
            *slot = pick_glyph(fonts, ch)
                .map(|(idx, f, gid)| (idx, gid, f.as_scaled(unit).h_advance(gid)));
        }
        let ellipsis = pick_glyph(fonts, '…')
            .map(|(idx, f, gid)| (idx, gid, f.as_scaled(unit).h_advance(gid)));
        let cjk_uniform_adv = probe_uniform_cjk_advance(fonts, unit);
        AsciiGlyphTable {
            ascii,
            ellipsis,
            cjk_uniform_adv,
        }
    })
}

fn probe_uniform_cjk_advance(fonts: &[FontArc], unit: PxScale) -> Option<f32> {
    let sample = [
        '一', '中', '剪', '贴', '板', '配', '置', '截', '图', '录', '屏', '龥',
    ];
    let mut expected: Option<(u8, f32)> = None;
    for ch in sample {
        let (idx, f, gid) = pick_glyph(fonts, ch)?;
        if gid.0 == 0 {
            return None;
        }
        let adv = f.as_scaled(unit).h_advance(gid);
        match expected {
            None => expected = Some((idx, adv)),
            Some((e_idx, e_adv)) if e_idx == idx && (adv - e_adv).abs() < 1e-4 => {}
            _ => return None,
        }
    }
    expected.map(|(_, adv)| adv)
}

#[inline]
fn is_cjk_unified(ch: char) -> bool {
    matches!(ch, '\u{4E00}'..='\u{9FFF}')
}

fn non_ascii_glyph_cache() -> &'static Mutex<HashMap<char, Option<ResolvedGlyph>>> {
    static CACHE: OnceLock<Mutex<HashMap<char, Option<ResolvedGlyph>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::with_capacity(512)))
}

#[inline]
fn resolve_glyph_cached(fonts: &[FontArc], ch: char) -> Option<ResolvedGlyph> {
    if ch.is_ascii() {
        return ascii_glyph_table().ascii[ch as usize];
    }
    if let Ok(mut guard) = non_ascii_glyph_cache().lock() {
        if let Some(&hit) = guard.get(&ch) {
            return hit;
        }
        if guard.len() >= MAX_CACHED_GLYPHS {
            guard.clear();
        }
        let unit = PxScale::from(1.0);
        let resolved =
            pick_glyph(fonts, ch).map(|(idx, f, gid)| (idx, gid, f.as_scaled(unit).h_advance(gid)));
        guard.insert(ch, resolved);
        return resolved;
    }
    let unit = PxScale::from(1.0);
    pick_glyph(fonts, ch).map(|(idx, f, gid)| (idx, gid, f.as_scaled(unit).h_advance(gid)))
}

/// Return horizontal advance width of a single Unicode scalar `ch` in logical pixels (`O(1)`).
#[inline]
pub fn glyph_advance(ch: char, size_px: f32) -> f32 {
    let fonts = system_font_chain();
    if fonts.is_empty() {
        return size_px * 0.6;
    }
    if let Some((_, _, unit_adv)) = resolve_glyph_cached(fonts, ch) {
        unit_adv * size_px
    } else {
        size_px * 0.55
    }
}

/// Iterate `(byte_idx, ch, logical_advance)` across `text` with lock-free ASCII + CJK LUT
/// and at most ONE mutex acquisition for any remaining non-ASCII scalars.
pub fn for_each_char_advance<F: FnMut(usize, char, f32)>(text: &str, size_px: f32, mut f: F) {
    let fonts = system_font_chain();
    if fonts.is_empty() {
        let fallback = size_px * 0.6;
        for (idx, ch) in text.char_indices() {
            f(idx, ch, fallback);
        }
        return;
    }
    let table = ascii_glyph_table();
    let mut non_ascii_guard = None;
    let unit = PxScale::from(1.0);
    for (idx, ch) in text.char_indices() {
        let unit_adv = if ch.is_ascii() {
            table.ascii[ch as usize].map_or(0.55, |(_, _, a)| a)
        } else if is_cjk_unified(ch) {
            if let Some(uadv) = table.cjk_uniform_adv {
                uadv
            } else {
                let guard =
                    non_ascii_guard.get_or_insert_with(|| non_ascii_glyph_cache().lock().ok());
                lookup_non_ascii_unit_adv(guard.as_deref_mut(), fonts, unit, ch)
            }
        } else {
            let guard = non_ascii_guard.get_or_insert_with(|| non_ascii_glyph_cache().lock().ok());
            lookup_non_ascii_unit_adv(guard.as_deref_mut(), fonts, unit, ch)
        };
        f(idx, ch, unit_adv * size_px);
    }
}

fn lookup_non_ascii_unit_adv(
    guard: Option<&mut HashMap<char, Option<ResolvedGlyph>>>,
    fonts: &[FontArc],
    unit: PxScale,
    ch: char,
) -> f32 {
    if let Some(map) = guard {
        if let Some(&hit) = map.get(&ch) {
            return hit.map_or(0.55, |(_, _, a)| a);
        }
        if map.len() >= MAX_CACHED_GLYPHS {
            map.clear();
        }
        let resolved =
            pick_glyph(fonts, ch).map(|(idx, f, gid)| (idx, gid, f.as_scaled(unit).h_advance(gid)));
        map.insert(ch, resolved);
        return resolved.map_or(0.55, |(_, _, a)| a);
    }
    pick_glyph(fonts, ch).map_or(0.55, |(_, f, gid)| f.as_scaled(unit).h_advance(gid))
}

/// Measure horizontal advance width of `text` in logical pixels using lock-free ASCII + CJK LUT.
pub fn measure_text(text: &str, size_px: f32) -> f32 {
    let mut total = 0.0f32;
    for_each_char_advance(text, size_px, |_, _, adv| total += adv);
    total
}

/// Draw single-line UTF-8/CJK text clipped to `max_width` (adding `…` when truncated).
/// `x, y` specify the logical top-left origin of the text box; returns drawn logical width.
#[allow(clippy::too_many_arguments)]
pub fn draw_text_line(
    pixmap: &mut Pixmap,
    text: &str,
    x: f32,
    y: f32,
    size_px: f32,
    max_width: f32,
    color: Color,
    scale: f32,
) -> f32 {
    let fonts = system_font_chain();
    if fonts.is_empty() || text.is_empty() || max_width <= 2.0 {
        return 0.0;
    }

    let physical_size = (size_px * scale).max(6.0);
    let size_q = (physical_size * 4.0).round().clamp(1.0, 65535.0) as u16;
    let phys_q = f32::from(size_q) * 0.25;
    let px_scale = PxScale::from(phys_q);
    let max_phys_w = max_width * scale;
    let table = ascii_glyph_table();
    let ellipsis = table.ellipsis;
    let ellipsis_w = ellipsis
        .map(|(_, _, uadv)| uadv * phys_q)
        .unwrap_or(physical_size * 0.6);

    let ascent = fonts[0].as_scaled(px_scale).ascent();
    let baseline_y = (y * scale + ascent).round() as i32;
    let mut pen_x = x * scale;
    let start_x = pen_x;
    let r = (color.red() * 255.0).round() as u8;
    let g = (color.green() * 255.0).round() as u8;
    let b = (color.blue() * 255.0).round() as u8;
    let base_a = (color.alpha() * 255.0).round().clamp(0.0, 255.0) as u16;

    // Acquire glyph cache mutex ONCE per line instead of once per character.
    let Ok(mut cache_map) = glyph_cache().lock() else {
        return 0.0;
    };
    let mut iter = text.chars().peekable();
    while let Some(ch) = iter.next() {
        let resolved = if ch.is_ascii() {
            table.ascii[ch as usize]
        } else {
            resolve_glyph_cached(fonts, ch)
        };
        let Some((font_idx, gid, unit_adv)) = resolved else {
            pen_x += physical_size * 0.5;
            continue;
        };
        let adv = unit_adv * phys_q;
        let remaining = iter.peek().is_some();
        if remaining && (pen_x - start_x) + adv + ellipsis_w > max_phys_w {
            if let Some((e_idx, egid, _)) = ellipsis {
                blit_cached_glyph_locked(
                    &mut cache_map,
                    pixmap,
                    e_idx,
                    &fonts[e_idx as usize],
                    egid,
                    px_scale,
                    size_q,
                    pen_x,
                    baseline_y,
                    r,
                    g,
                    b,
                    base_a,
                );
            }
            pen_x += ellipsis_w;
            break;
        }
        if (pen_x - start_x) + adv > max_phys_w {
            break;
        }
        blit_cached_glyph_locked(
            &mut cache_map,
            pixmap,
            font_idx,
            &fonts[font_idx as usize],
            gid,
            px_scale,
            size_q,
            pen_x,
            baseline_y,
            r,
            g,
            b,
            base_a,
        );
        pen_x += adv;
    }

    (pen_x - start_x) / scale
}

fn pick_glyph(fonts: &[FontArc], ch: char) -> Option<(u8, &FontArc, ab_glyph::GlyphId)> {
    for (idx, font) in fonts.iter().enumerate() {
        let gid = font.glyph_id(ch);
        if gid.0 != 0 {
            return Some((idx as u8, font, gid));
        }
    }
    fonts.first().map(|f| (0, f, f.glyph_id(ch)))
}

#[allow(clippy::too_many_arguments)]
fn blit_cached_glyph_locked(
    map: &mut HashMap<GlyphKey, CachedGlyph>,
    pixmap: &mut Pixmap,
    font_idx: u8,
    font: &FontArc,
    gid: ab_glyph::GlyphId,
    scale: PxScale,
    size_q: u16,
    pen_x: f32,
    baseline_y: i32,
    r: u8,
    g: u8,
    b: u8,
    base_a: u16,
) {
    let key = GlyphKey {
        font_idx,
        glyph_id: gid.0,
        size_q,
    };
    if map.len() >= MAX_CACHED_GLYPHS && !map.contains_key(&key) {
        map.clear();
    }
    let entry = map
        .entry(key)
        .or_insert_with(|| rasterize_glyph_mask(font, gid, scale));
    if entry.width == 0 || entry.height == 0 {
        return;
    }

    let ox = pen_x.round() as i32 + entry.min_x;
    let oy = baseline_y + entry.min_y;
    let pw = pixmap.width() as i32;
    let ph = pixmap.height() as i32;
    let gw = entry.width as i32;
    let gh = entry.height as i32;
    let gy_start = (-oy).max(0);
    let gy_end = (ph - oy).clamp(0, gh);
    let gx_start = (-ox).max(0);
    let gx_end = (pw - ox).clamp(0, gw);
    if gy_start >= gy_end || gx_start >= gx_end {
        return;
    }
    let data = pixmap.data_mut();
    let (ru, gu, bu) = (u16::from(r), u16::from(g), u16::from(b));

    for gy in gy_start..gy_end {
        let src_row = (gy as usize) * (gw as usize);
        let dst_row = ((oy + gy) as usize) * (pw as usize);
        for gx in gx_start..gx_end {
            let cov = u16::from(entry.alpha[src_row + gx as usize]);
            if cov == 0 {
                continue;
            }
            let alpha = (cov * base_a + 128) >> 8;
            if alpha == 0 {
                continue;
            }
            let inv = 255 - alpha;
            let off = (dst_row + (ox + gx) as usize) * 4;
            data[off] = ((ru * alpha + u16::from(data[off]) * inv + 128) >> 8) as u8;
            data[off + 1] = ((gu * alpha + u16::from(data[off + 1]) * inv + 128) >> 8) as u8;
            data[off + 2] = ((bu * alpha + u16::from(data[off + 2]) * inv + 128) >> 8) as u8;
            data[off + 3] = ((255 * alpha + u16::from(data[off + 3]) * inv + 128) >> 8) as u8;
        }
    }
}

fn rasterize_glyph_mask(font: &FontArc, gid: ab_glyph::GlyphId, scale: PxScale) -> CachedGlyph {
    let glyph = gid.with_scale_and_position(scale, ab_glyph::point(0.0, 0.0));
    let Some(outlined) = font.outline_glyph(glyph) else {
        return CachedGlyph {
            width: 0,
            height: 0,
            min_x: 0,
            min_y: 0,
            alpha: Vec::new(),
        };
    };
    let bounds = outlined.px_bounds();
    let w = (bounds.max.x - bounds.min.x).ceil().max(0.0) as u32;
    let h = (bounds.max.y - bounds.min.y).ceil().max(0.0) as u32;
    let mut alpha = vec![0u8; (w as usize) * (h as usize)];
    outlined.draw(|gx, gy, cov| {
        let idx = (gy as usize) * (w as usize) + (gx as usize);
        if idx < alpha.len() {
            alpha[idx] = (cov.clamp(0.0, 1.0) * 255.0).round() as u8;
        }
    });
    CachedGlyph {
        width: w,
        height: h,
        min_x: bounds.min.x.floor() as i32,
        min_y: bounds.min.y.floor() as i32,
        alpha,
    }
}
