//! Pure incremental search, tray slicing, and CopyQ-style index lookup.

use crate::model::{ClipboardItem, HistoryState, ItemContent, ItemSource};

/// Filter history items by whitespace-separated tokens (all tokens must match).
/// Matches text body as well as image dimensions, MIME, screenshot/image keywords, and pin keywords.
pub fn filter_items<'a>(
    state: &'a HistoryState,
    query: &str,
    case_insensitive: bool,
) -> Vec<(usize, &'a ClipboardItem)> {
    let raw_tokens: Vec<&str> = query.split_whitespace().collect();
    if raw_tokens.is_empty() {
        return state.items.iter().enumerate().collect();
    }

    let tokens: Vec<String> = raw_tokens
        .into_iter()
        .map(|tok| normalize_token(tok, case_insensitive))
        .collect();

    state
        .items
        .iter()
        .enumerate()
        .filter(|(_, item)| item_matches_all(item, &tokens, case_insensitive))
        .collect()
}

/// Slice the top `limit` recent items (used by tray quick menu).
pub fn recent_items(state: &HistoryState, limit: usize) -> &[ClipboardItem] {
    let end = limit.min(state.items.len());
    &state.items[..end]
}

/// Resolve a display row number into a history item, respecting CopyQ's `row_index_from_one`.
pub fn item_at_display_index(
    state: &HistoryState,
    display_index: usize,
    row_index_from_one: bool,
) -> Option<&ClipboardItem> {
    let zero_based = if row_index_from_one {
        display_index.checked_sub(1)?
    } else {
        display_index
    };
    state.items.get(zero_based)
}

/// Resolve the adjacent item index for `copy_next` / `copy_previous` cyclic navigation.
pub fn step_index(len: usize, current: Option<usize>, delta: isize) -> Option<usize> {
    if len == 0 {
        return None;
    }
    let base = match current {
        Some(idx) if idx < len => idx as isize,
        _ => {
            return Some(if delta >= 0 { 0 } else { len - 1 });
        }
    };
    let wrapped = (base + delta).rem_euclid(len as isize) as usize;
    Some(wrapped)
}

pub(crate) fn normalize_token(token: &str, case_insensitive: bool) -> String {
    if case_insensitive {
        token.to_lowercase()
    } else {
        token.to_string()
    }
}

pub(crate) fn item_matches_all(
    item: &ClipboardItem,
    tokens: &[String],
    case_insensitive: bool,
) -> bool {
    tokens
        .iter()
        .all(|tok| item_matches_token(item, tok.as_str(), case_insensitive))
}

fn format_dims_stack(buf: &mut [u8; 48], w: u32, h: u32, fps: Option<u32>) -> &str {
    use std::io::Write;
    let mut cur = std::io::Cursor::new(&mut buf[..]);
    let _ = match fps {
        Some(f) => write!(cur, "{w}x{h} {f}fps"),
        None => write!(cur, "{w}x{h}"),
    };
    let len = cur.position() as usize;
    std::str::from_utf8(&buf[..len]).unwrap_or("")
}

fn item_matches_token(item: &ClipboardItem, tok: &str, case_insensitive: bool) -> bool {
    if item.pinned
        && (contains_folded("pinned", tok, case_insensitive)
            || contains_folded("置顶", tok, case_insensitive))
    {
        return true;
    }
    match &item.content {
        ItemContent::Text { body, .. } => contains_folded(body, tok, case_insensitive),
        ItemContent::Image { meta } => {
            if contains_folded("image", tok, case_insensitive)
                || contains_folded("图片", tok, case_insensitive)
                || contains_folded(&meta.mime, tok, case_insensitive)
            {
                return true;
            }
            if item.source == ItemSource::Screenshot
                && (contains_folded("screenshot", tok, case_insensitive)
                    || contains_folded("截图", tok, case_insensitive))
            {
                return true;
            }
            let mut buf = [0u8; 48];
            let dims = format_dims_stack(&mut buf, meta.width, meta.height, None);
            contains_folded(dims, tok, case_insensitive)
        }
        ItemContent::Video { meta } => {
            if contains_folded("video", tok, case_insensitive)
                || contains_folded("视频", tok, case_insensitive)
                || contains_folded("mp4", tok, case_insensitive)
                || contains_folded("录屏", tok, case_insensitive)
                || contains_folded("截视频", tok, case_insensitive)
                || contains_folded(&meta.mime, tok, case_insensitive)
                || contains_folded(&meta.file_path, tok, case_insensitive)
            {
                return true;
            }
            let mut buf = [0u8; 48];
            let dims = format_dims_stack(&mut buf, meta.width, meta.height, Some(meta.fps));
            contains_folded(dims, tok, case_insensitive)
        }
    }
}

/// True when no character in `tok` participates in Unicode case folding
/// (e.g. CJK ideographs, Kana, Hangul, digits, punctuation).
pub(crate) fn token_is_case_invariant(tok: &str) -> bool {
    !tok.is_empty() && tok.chars().all(char_is_case_invariant)
}

fn char_is_case_invariant(c: char) -> bool {
    if c.is_ascii() {
        return !c.is_ascii_alphabetic();
    }
    matches!(
        c,
        '\u{3000}'..='\u{30FF}'
            | '\u{3400}'..='\u{4DBF}'
            | '\u{4E00}'..='\u{9FFF}'
            | '\u{AC00}'..='\u{D7AF}'
            | '\u{F900}'..='\u{FAFF}'
            | '\u{FF01}'..='\u{FF20}'
            | '\u{FF3B}'..='\u{FF40}'
            | '\u{FF5B}'..='\u{FF65}'
    )
}

/// Zero-allocation case-folded substring matcher (ASCII + CJK fast paths + Unicode fallback).
fn contains_folded(haystack: &str, needle_normalized: &str, case_insensitive: bool) -> bool {
    if needle_normalized.is_empty() {
        return true;
    }
    if !case_insensitive {
        return haystack.contains(needle_normalized);
    }
    if needle_normalized.is_ascii() {
        let nb = needle_normalized.as_bytes();
        let hb = haystack.as_bytes();
        let nlen = nb.len();
        if nlen <= hb.len() {
            let first_lo = nb[0];
            let first_hi = first_lo.to_ascii_uppercase();
            let limit = hb.len() - nlen;
            let mut i = 0usize;
            while i <= limit {
                let b = hb[i];
                if (b == first_lo || b == first_hi) && hb[i..i + nlen].eq_ignore_ascii_case(nb) {
                    return true;
                }
                i += 1;
            }
        }
        // Only U+212A ('K' -> "k") and U+0130 ('İ' -> "i\u{307}") fold from non-ASCII to ASCII.
        if haystack.is_ascii() {
            return false;
        }
        let has_special = (nb.contains(&b'k') && haystack.contains('\u{212A}'))
            || (nb.contains(&b'i') && haystack.contains('\u{0130}'));
        if !has_special {
            return false;
        }
        return haystack.to_lowercase().contains(needle_normalized);
    }
    if haystack.is_ascii() {
        return false;
    }
    if haystack.contains(needle_normalized) {
        return true;
    }
    if token_is_case_invariant(needle_normalized) {
        return false;
    }
    haystack.to_lowercase().contains(needle_normalized)
}
