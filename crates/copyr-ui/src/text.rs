//! Pure-Rust CJK + Latin system font discovery and anti-aliased glyph rasterizer (`fontdb` + `ab_glyph`).

use std::fs;
use std::path::PathBuf;
use std::sync::OnceLock;

use ab_glyph::{Font, FontArc, FontVec, PxScale, ScaleFont};
use tiny_skia::{Color, Pixmap};

/// Load a process-cached fallback font chain (Latin sans + CJK sans) from system fonts.
pub fn system_font_chain() -> &'static [FontArc] {
    static FONTS: OnceLock<Vec<FontArc>> = OnceLock::new();
    FONTS.get_or_init(discover_system_fonts)
}

/// Measure horizontal advance width of `text` in logical pixels.
pub fn measure_text(text: &str, size_px: f32) -> f32 {
    let fonts = system_font_chain();
    if fonts.is_empty() {
        return text.chars().count() as f32 * (size_px * 0.6);
    }
    let px_scale = PxScale::from(size_px);
    let mut width = 0.0f32;
    for ch in text.chars() {
        if let Some((font, gid)) = pick_glyph(fonts, ch) {
            width += font.as_scaled(px_scale).h_advance(gid);
        } else {
            width += size_px * 0.55;
        }
    }
    width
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
    let px_scale = PxScale::from(physical_size);
    let max_phys_w = max_width * scale;
    let ellipsis_w = measure_text("…", size_px) * scale;

    let ascent = fonts[0].as_scaled(px_scale).ascent();
    let baseline_y = y * scale + ascent;
    let mut pen_x = x * scale;
    let start_x = pen_x;
    let r = (color.red() * 255.0).round() as u8;
    let g = (color.green() * 255.0).round() as u8;
    let b = (color.blue() * 255.0).round() as u8;
    let base_a = color.alpha();

    let chars: Vec<char> = text.chars().collect();
    for (idx, &ch) in chars.iter().enumerate() {
        let Some((font, gid)) = pick_glyph(fonts, ch) else {
            pen_x += physical_size * 0.5;
            continue;
        };
        let adv = font.as_scaled(px_scale).h_advance(gid);
        let remaining = idx + 1 < chars.len();
        if remaining && (pen_x - start_x) + adv + ellipsis_w > max_phys_w {
            if let Some((ef, egid)) = pick_glyph(fonts, '…') {
                rasterize_glyph(
                    pixmap, ef, egid, px_scale, pen_x, baseline_y, r, g, b, base_a,
                );
            }
            pen_x += ellipsis_w;
            break;
        }
        if (pen_x - start_x) + adv > max_phys_w {
            break;
        }
        rasterize_glyph(
            pixmap, font, gid, px_scale, pen_x, baseline_y, r, g, b, base_a,
        );
        pen_x += adv;
    }

    (pen_x - start_x) / scale
}

fn pick_glyph(fonts: &[FontArc], ch: char) -> Option<(&FontArc, ab_glyph::GlyphId)> {
    for font in fonts {
        let gid = font.glyph_id(ch);
        if gid.0 != 0 {
            return Some((font, gid));
        }
    }
    fonts.first().map(|f| (f, f.glyph_id(ch)))
}

#[allow(clippy::too_many_arguments)]
fn rasterize_glyph(
    pixmap: &mut Pixmap,
    font: &FontArc,
    gid: ab_glyph::GlyphId,
    scale: PxScale,
    pen_x: f32,
    baseline_y: f32,
    r: u8,
    g: u8,
    b: u8,
    base_a: f32,
) {
    let glyph = gid.with_scale_and_position(scale, ab_glyph::point(pen_x, baseline_y));
    let Some(outlined) = font.outline_glyph(glyph) else {
        return;
    };
    let bounds = outlined.px_bounds();
    let pw = pixmap.width() as i32;
    let ph = pixmap.height() as i32;
    let data = pixmap.data_mut();

    outlined.draw(|gx, gy, cov| {
        let alpha = (cov * base_a).clamp(0.0, 1.0);
        if alpha <= 0.004 {
            return;
        }
        let px = bounds.min.x as i32 + gx as i32;
        let py = bounds.min.y as i32 + gy as i32;
        if px < 0 || py < 0 || px >= pw || py >= ph {
            return;
        }
        let off = ((py * pw + px) as usize) * 4;
        let inv = 1.0 - alpha;
        data[off] = (f32::from(r) * alpha + f32::from(data[off]) * inv).min(255.0) as u8;
        data[off + 1] = (f32::from(g) * alpha + f32::from(data[off + 1]) * inv).min(255.0) as u8;
        data[off + 2] = (f32::from(b) * alpha + f32::from(data[off + 2]) * inv).min(255.0) as u8;
        data[off + 3] = (255.0 * alpha + f32::from(data[off + 3]) * inv).min(255.0) as u8;
    });
}

fn discover_system_fonts() -> Vec<FontArc> {
    let mut db = fontdb::Database::new();
    for dir in ["/usr/share/fonts", "/usr/local/share/fonts"] {
        db.load_fonts_dir(dir);
    }
    if let Ok(home) = std::env::var("HOME") {
        db.load_fonts_dir(PathBuf::from(home).join(".local/share/fonts"));
    }

    let preferred_families = [
        "Inter",
        "Noto Sans",
        "DejaVu Sans",
        "Noto Sans CJK SC",
        "Noto Sans CJK TC",
        "WenQuanYi Zen Hei",
        "WenQuanYi Micro Hei",
        "Droid Sans Fallback",
    ];

    let mut loaded = Vec::new();
    let mut seen_paths = Vec::new();

    for family in preferred_families {
        let query = fontdb::Query {
            families: &[fontdb::Family::Name(family)],
            weight: fontdb::Weight::NORMAL,
            stretch: fontdb::Stretch::Normal,
            style: fontdb::Style::Normal,
        };
        if let Some(id) = db.query(&query) {
            if let Some(font) = load_face_from_db(&db, id, &mut seen_paths) {
                loaded.push(font);
            }
        }
    }

    if loaded.is_empty() {
        let fallback = fontdb::Query {
            families: &[fontdb::Family::SansSerif],
            ..Default::default()
        };
        if let Some(id) = db.query(&fallback) {
            if let Some(font) = load_face_from_db(&db, id, &mut seen_paths) {
                loaded.push(font);
            }
        }
    }
    loaded
}

fn load_face_from_db(
    db: &fontdb::Database,
    id: fontdb::ID,
    seen: &mut Vec<(PathBuf, u32)>,
) -> Option<FontArc> {
    let face = db.face(id)?;
    match &face.source {
        fontdb::Source::File(path) => {
            let key = (path.clone(), face.index);
            if seen.contains(&key) {
                return None;
            }
            let bytes = fs::read(path).ok()?;
            let font = FontVec::try_from_vec_and_index(bytes, face.index)
                .map(FontArc::new)
                .ok()?;
            seen.push(key);
            Some(font)
        }
        fontdb::Source::Binary(data) => {
            FontVec::try_from_vec_and_index(data.as_ref().as_ref().to_vec(), face.index)
                .map(FontArc::new)
                .ok()
        }
    }
}
