//! Pure-ish store/summary/thumbnail helpers split out of `daemon_state.rs` to stay <= 400 lines.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use anyhow::Result;
use copyr_clipboard::{
    make_file_uri_payload, make_image_payload, make_text_payload, ClipboardPayload,
};
use copyr_core::{ClipboardItem, HistoryState, ItemContent, ItemSource};
use copyr_ipc::HistorySummary;
use copyr_store::{load_image_bytes, load_thumbnail_bytes, StorePaths};
use copyr_ui::{decode_png_thumb, default_png_export_name, export_png_atomically, DecodedThumb};

/// Incrementally synchronize decoded PNG thumbnails for `history`, pruning evicted entries
/// and loading only newly added image/video hashes (zero disk I/O on steady-state redraws).
pub fn sync_thumb_map(
    paths: &StorePaths,
    history: &HistoryState,
    cache: &mut HashMap<String, DecodedThumb>,
    limit: Option<usize>,
) {
    let mut active_hashes = HashSet::new();
    let iter = history
        .items
        .iter()
        .take(limit.unwrap_or(history.items.len()));
    for item in iter {
        if matches!(
            item.content,
            ItemContent::Image { .. } | ItemContent::Video { .. }
        ) {
            active_hashes.insert(item.content_hash.as_str());
            if !cache.contains_key(&item.content_hash) {
                if let Ok(bytes) = load_thumbnail_bytes(paths, &item.content_hash) {
                    if let Some(thumb) = decode_png_thumb(&bytes) {
                        cache.insert(item.content_hash.clone(), thumb);
                    }
                }
            }
        }
    }
    cache.retain(|k, _| active_hashes.contains(k.as_str()));
}

/// Load decoded PNG thumbnails for up to `limit` leading items (fast path for `Alt+S` popup).
pub fn load_thumb_map_limited(
    paths: &StorePaths,
    history: &HistoryState,
    limit: usize,
) -> HashMap<String, DecodedThumb> {
    let mut map = HashMap::new();
    sync_thumb_map(paths, history, &mut map, Some(limit));
    map
}

/// Export an image history item to `$XDG_PICTURES_DIR` (or `~/Pictures`).
pub fn export_item_png_to_pictures(paths: &StorePaths, item: &ClipboardItem) -> Result<PathBuf> {
    let png = load_image_bytes(paths, &item.content_hash)?;
    let base = std::env::var_os("XDG_PICTURES_DIR")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Pictures")))
        .unwrap_or_else(std::env::temp_dir);
    let dest = base.join(default_png_export_name(item));
    export_png_atomically(&png, &dest)?;
    Ok(dest)
}

/// Build compact IPC history summaries for `copyr list`.
pub fn summarize_history(history: &HistoryState, limit: usize) -> Vec<HistorySummary> {
    history
        .items
        .iter()
        .take(limit)
        .enumerate()
        .map(|(index, item)| match &item.content {
            ItemContent::Text { preview, .. } => HistorySummary {
                index,
                id: item.id,
                kind: String::from("text"),
                preview: preview.lines().next().unwrap_or("").to_string(),
                pinned: item.pinned,
                source: source_tag(item.source),
                width: None,
                height: None,
            },
            ItemContent::Image { meta } => HistorySummary {
                index,
                id: item.id,
                kind: String::from("image"),
                preview: format!("{}x{} ({} B)", meta.width, meta.height, meta.byte_len),
                pinned: item.pinned,
                source: source_tag(item.source),
                width: Some(meta.width),
                height: Some(meta.height),
            },
            ItemContent::Video { meta } => HistorySummary {
                index,
                id: item.id,
                kind: String::from("video"),
                preview: format!(
                    "{}x{} {:.1}s ({})",
                    meta.width,
                    meta.height,
                    (meta.duration_ms as f64) / 1000.0,
                    meta.file_path
                ),
                pinned: item.pinned,
                source: source_tag(item.source),
                width: Some(meta.width),
                height: Some(meta.height),
            },
        })
        .collect()
}

pub fn source_tag(src: ItemSource) -> String {
    match src {
        ItemSource::Clipboard => String::from("clipboard"),
        ItemSource::Screenshot => String::from("screenshot"),
        ItemSource::VideoCapture => String::from("video_capture"),
        ItemSource::Manual => String::from("manual"),
    }
}

pub fn item_to_payload(paths: &StorePaths, item: &ClipboardItem) -> Result<ClipboardPayload> {
    match &item.content {
        ItemContent::Text { body, .. } => Ok(make_text_payload(body.clone())),
        ItemContent::Image { meta } => {
            let png = load_image_bytes(paths, &item.content_hash)?;
            Ok(make_image_payload(png, meta.width, meta.height))
        }
        ItemContent::Video { meta } => Ok(make_file_uri_payload(
            meta.file_path.clone(),
            item.content_hash.clone(),
        )),
    }
}
