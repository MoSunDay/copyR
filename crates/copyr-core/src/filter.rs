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

fn normalize_token(token: &str, case_insensitive: bool) -> String {
    if case_insensitive {
        token.to_lowercase()
    } else {
        token.to_string()
    }
}

fn item_matches_all(item: &ClipboardItem, tokens: &[String], case_insensitive: bool) -> bool {
    let searchable = build_searchable_haystack(item, case_insensitive);
    tokens.iter().all(|tok| searchable.contains(tok.as_str()))
}

fn build_searchable_haystack(item: &ClipboardItem, case_insensitive: bool) -> String {
    let mut buf = match &item.content {
        ItemContent::Text { body, .. } => body.clone(),
        ItemContent::Image { meta } => {
            let source_tag = if item.source == ItemSource::Screenshot {
                "screenshot 截图"
            } else {
                ""
            };
            format!(
                "image 图片 {} {}x{} {}",
                meta.mime, meta.width, meta.height, source_tag
            )
        }
        ItemContent::Video { meta } => {
            format!(
                "video 视频 mp4 录屏 截视频 {} {}x{} {}fps {}",
                meta.mime, meta.width, meta.height, meta.fps, meta.file_path
            )
        }
    };
    if item.pinned {
        buf.push_str(" pinned 置顶");
    }
    if case_insensitive {
        buf.to_lowercase()
    } else {
        buf
    }
}
