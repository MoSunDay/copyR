//! Pure functional history state transitions aligned with CopyQ semantics.

use std::collections::BTreeSet;

use crate::model::{
    hash_text, make_text_preview, text_metrics, ClipboardDraft, ClipboardItem, HistoryPolicy,
    HistoryState, ItemContent, ItemSource, PushEffect, PushOutcome, DEFAULT_PREVIEW_CHARS,
    DEFAULT_PREVIEW_LINES,
};
use crate::shared_str::SharedStr;

/// Create an empty history snapshot.
pub fn empty_history() -> HistoryState {
    HistoryState {
        items: Vec::new(),
        next_id: 1,
    }
}

/// Hydrate a history snapshot from persisted items in display order (top first).
pub fn from_items(items: Vec<ClipboardItem>) -> HistoryState {
    let next_id = items
        .iter()
        .map(|item| item.id)
        .max()
        .unwrap_or(0)
        .saturating_add(1);
    HistoryState { items, next_id }
}

/// Push a text or image draft into history with exact hash deduplication,
/// CopyQ-compatible `move_to_top` promotion, and pin-safe `max_items` eviction.
pub fn push_item(
    state: &HistoryState,
    draft: ClipboardDraft,
    policy: &HistoryPolicy,
    now_ms: u64,
) -> PushOutcome {
    let Some((content_hash, content, source)) = materialize_draft(draft) else {
        return PushOutcome {
            state: state.clone(),
            effect: PushEffect::Ignored,
        };
    };

    if let Some(existing_idx) = state
        .items
        .iter()
        .position(|item| item.content_hash == content_hash)
    {
        return promote_or_update_existing(
            state,
            existing_idx,
            &content,
            source,
            policy.move_to_top,
            now_ms,
        );
    }

    let id = state.next_id;
    let new_item = ClipboardItem {
        id,
        content_hash,
        content,
        pinned: false,
        source,
        created_at_ms: now_ms,
        updated_at_ms: now_ms,
    };

    let mut items = Vec::with_capacity(state.items.len() + 1);
    items.push(new_item);
    items.extend(state.items.iter().cloned());

    let evicted_ids = evict_oldest_unpinned(&mut items, policy.max_items);

    PushOutcome {
        state: HistoryState {
            items,
            next_id: id.saturating_add(1),
        },
        effect: PushEffect::Inserted { id, evicted_ids },
    }
}

/// Activate an existing history item (Enter / click / tray selection),
/// optionally moving it to top (`move_to_top`) and returning the activated item.
pub fn activate_item(
    state: &HistoryState,
    id: u64,
    move_to_top: bool,
    now_ms: u64,
) -> (HistoryState, Option<ClipboardItem>) {
    let Some(idx) = state.items.iter().position(|item| item.id == id) else {
        return (state.clone(), None);
    };

    let mut items = state.items.clone();
    let mut item = items.remove(idx);
    item.updated_at_ms = now_ms;
    let activated = item.clone();

    if move_to_top {
        items.insert(0, item);
    } else {
        items.insert(idx, item);
    }

    (
        HistoryState {
            items,
            next_id: state.next_id,
        },
        Some(activated),
    )
}

/// Remove items by ID. Pinned items are protected unless `allow_pinned` is true.
/// Returns the updated state and the IDs that were actually removed.
pub fn remove_items(
    state: &HistoryState,
    ids: &[u64],
    allow_pinned: bool,
) -> (HistoryState, Vec<u64>) {
    let id_set: BTreeSet<u64> = ids.iter().copied().collect();
    let mut kept = Vec::with_capacity(state.items.len());
    let mut removed = Vec::new();

    for item in &state.items {
        if id_set.contains(&item.id) && (allow_pinned || !item.pinned) {
            removed.push(item.id);
        } else {
            kept.push(item.clone());
        }
    }

    (
        HistoryState {
            items: kept,
            next_id: state.next_id,
        },
        removed,
    )
}

/// Toggle pin protection on a single item.
pub fn toggle_pin(state: &HistoryState, id: u64) -> HistoryState {
    let items = state
        .items
        .iter()
        .map(|item| {
            if item.id == id {
                ClipboardItem {
                    pinned: !item.pinned,
                    ..item.clone()
                }
            } else {
                item.clone()
            }
        })
        .collect();
    HistoryState {
        items,
        next_id: state.next_id,
    }
}

/// Edit a text item inline (F2). Returns `None` if the item does not exist,
/// is an image item, or the edited text is empty.
/// If the edited content matches an existing duplicate item, the duplicate is merged cleanly.
pub fn edit_text_item(
    state: &HistoryState,
    id: u64,
    new_body: String,
    now_ms: u64,
) -> Option<HistoryState> {
    if new_body.is_empty() {
        return None;
    }
    let idx = state.items.iter().position(|item| item.id == id)?;
    if !matches!(state.items[idx].content, ItemContent::Text { .. }) {
        return None;
    }

    let new_hash = SharedStr::from(hash_text(&new_body));
    let (char_count, line_count) = text_metrics(&new_body);
    let preview = SharedStr::from(make_text_preview(
        &new_body,
        DEFAULT_PREVIEW_CHARS,
        DEFAULT_PREVIEW_LINES,
    ));
    let shared_body = SharedStr::from(new_body);

    let mut inherited_pin = state.items[idx].pinned;
    let mut items = Vec::with_capacity(state.items.len());

    for (i, item) in state.items.iter().enumerate() {
        if i != idx && item.content_hash == new_hash {
            inherited_pin = inherited_pin || item.pinned;
            continue;
        }
        if i == idx {
            items.push(ClipboardItem {
                id: item.id,
                content_hash: new_hash.clone(),
                content: ItemContent::Text {
                    body: shared_body.clone(),
                    preview: preview.clone(),
                    char_count,
                    line_count,
                },
                pinned: inherited_pin,
                source: ItemSource::Manual,
                created_at_ms: item.created_at_ms,
                updated_at_ms: now_ms,
            });
        } else {
            items.push(item.clone());
        }
    }

    // Ensure merged pin flag is reflected if duplicate appeared after `idx`.
    if let Some(edited) = items.iter_mut().find(|item| item.id == id) {
        edited.pinned = inherited_pin;
    }

    Some(HistoryState {
        items,
        next_id: state.next_id,
    })
}

/// Remove all non-pinned items, returning the remaining state and removed IDs.
pub fn clear_unpinned(state: &HistoryState) -> (HistoryState, Vec<u64>) {
    let mut kept = Vec::new();
    let mut removed = Vec::new();
    for item in &state.items {
        if item.pinned {
            kept.push(item.clone());
        } else {
            removed.push(item.id);
        }
    }
    (
        HistoryState {
            items: kept,
            next_id: state.next_id,
        },
        removed,
    )
}

/// Collect all image content hashes currently referenced by history items (for PNG blob GC).
pub fn referenced_image_hashes(state: &HistoryState) -> BTreeSet<String> {
    state
        .items
        .iter()
        .filter(|item| matches!(item.content, ItemContent::Image { .. }))
        .map(|item| item.content_hash.to_string())
        .collect()
}

/// Collect all image and video content hashes currently referenced (for thumbnail cache GC).
pub fn referenced_thumb_hashes(state: &HistoryState) -> BTreeSet<String> {
    state
        .items
        .iter()
        .filter(|item| {
            matches!(
                item.content,
                ItemContent::Image { .. } | ItemContent::Video { .. }
            )
        })
        .map(|item| item.content_hash.to_string())
        .collect()
}

fn materialize_draft(draft: ClipboardDraft) -> Option<(SharedStr, ItemContent, ItemSource)> {
    match draft {
        ClipboardDraft::Text { body, source } if !body.is_empty() => {
            let content_hash = SharedStr::from(hash_text(&body));
            let (char_count, line_count) = text_metrics(&body);
            let preview = SharedStr::from(make_text_preview(
                &body,
                DEFAULT_PREVIEW_CHARS,
                DEFAULT_PREVIEW_LINES,
            ));
            Some((
                content_hash,
                ItemContent::Text {
                    body: SharedStr::from(body),
                    preview,
                    char_count,
                    line_count,
                },
                source,
            ))
        }
        ClipboardDraft::Image {
            content_hash,
            meta,
            source,
        } if !content_hash.is_empty() && meta.byte_len > 0 && meta.width > 0 && meta.height > 0 => {
            Some((
                SharedStr::from(content_hash),
                ItemContent::Image { meta },
                source,
            ))
        }
        ClipboardDraft::Video {
            content_hash,
            meta,
            source,
        } if !content_hash.is_empty()
            && meta.byte_len > 0
            && meta.width > 0
            && meta.height > 0
            && !meta.file_path.trim().is_empty() =>
        {
            Some((
                SharedStr::from(content_hash),
                ItemContent::Video { meta },
                source,
            ))
        }
        _ => None,
    }
}

fn promote_or_update_existing(
    state: &HistoryState,
    existing_idx: usize,
    incoming_content: &ItemContent,
    incoming_source: ItemSource,
    should_move_to_top: bool,
    now_ms: u64,
) -> PushOutcome {
    let mut items = state.items.clone();
    let mut item = items.remove(existing_idx);
    let id = item.id;
    item.updated_at_ms = now_ms;
    if matches!(
        incoming_source,
        ItemSource::Screenshot | ItemSource::VideoCapture
    ) {
        item.source = incoming_source;
    }
    if matches!(
        (&item.content, incoming_content),
        (ItemContent::Video { .. }, ItemContent::Video { .. })
    ) {
        item.content = incoming_content.clone();
    }
    if should_move_to_top {
        items.insert(0, item);
        PushOutcome {
            state: HistoryState {
                items,
                next_id: state.next_id,
            },
            effect: PushEffect::MovedToTop { id },
        }
    } else {
        items.insert(existing_idx, item);
        PushOutcome {
            state: HistoryState {
                items,
                next_id: state.next_id,
            },
            effect: PushEffect::UpdatedInPlace { id },
        }
    }
}

fn evict_oldest_unpinned(items: &mut Vec<ClipboardItem>, max_items: usize) -> Vec<u64> {
    if max_items == 0 {
        return Vec::new();
    }
    let mut evicted = Vec::new();
    while items.len() > max_items {
        // Never evict the freshly inserted item at index 0 even if pinned items >= max_items.
        let Some(victim_idx) = items
            .iter()
            .enumerate()
            .skip(1)
            .rev()
            .find(|(_, item)| !item.pinned)
            .map(|(idx, _)| idx)
        else {
            break;
        };
        let removed = items.remove(victim_idx);
        evicted.push(removed.id);
    }
    evicted
}
