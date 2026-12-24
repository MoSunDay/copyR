//! System Latin + CJK font chain discovery cached once per process via `OnceLock`.

use std::fs;
use std::path::PathBuf;
use std::sync::OnceLock;

use ab_glyph::{FontArc, FontVec};

/// Load a process-cached fallback font chain (Latin sans + CJK sans) from system fonts.
pub fn system_font_chain() -> &'static [FontArc] {
    static FONTS: OnceLock<Vec<FontArc>> = OnceLock::new();
    FONTS.get_or_init(discover_system_fonts)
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
