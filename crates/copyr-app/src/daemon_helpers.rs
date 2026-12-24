//! Pure-ish store/summary/thumbnail helpers split out of `daemon_state.rs` to stay <= 400 lines.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;

use anyhow::Result;
use copyr_clipboard::{
    arm_self_suppression, make_file_uri_payload, make_image_payload_with_hash, make_text_payload,
    path_to_file_uri, ClipboardPayload, PipelineState,
};
use copyr_core::{hash_text, ClipboardItem, HistoryState, ItemContent, ItemSource};
use copyr_ipc::HistorySummary;
use copyr_store::{load_image_bytes, load_thumbnail_bytes, StorePaths};
use copyr_ui::{
    decode_png_thumb, default_png_export_name, export_png_atomically, ClipboardSnapshotView,
    DecodedThumb,
};

pub(crate) const MAX_DAEMON_THUMB_CACHE: usize = 64;

/// Bounded daemon-side LRU cache of decoded PNG thumbnails (keeps `Alt+S` and main UI zero-I/O).
#[derive(Default)]
pub struct ThumbLruCache {
    entries: HashMap<String, DecodedThumb>,
    order: VecDeque<String>,
}

/// Look up `content_hash` in `lru` and move it to the MRU tail on hit.
pub(crate) fn thumb_lru_hit(lru: &mut ThumbLruCache, content_hash: &str) -> Option<DecodedThumb> {
    let hit = lru.entries.get(content_hash).cloned()?;
    if let Some(pos) = lru.order.iter().position(|k| k == content_hash) {
        if let Some(key) = lru.order.remove(pos) {
            lru.order.push_back(key);
        }
    }
    Some(hit)
}

/// Populate a target map for up to `limit` leading media items using the bounded daemon LRU cache.
pub fn load_thumbs_from_lru_cache(
    lru: &mut ThumbLruCache,
    paths: &StorePaths,
    history: &HistoryState,
    limit: Option<usize>,
) -> HashMap<String, DecodedThumb> {
    let mut out = HashMap::new();
    let count = limit.unwrap_or(history.items.len());
    for item in history.items.iter().take(count) {
        if matches!(
            item.content,
            ItemContent::Image { .. } | ItemContent::Video { .. }
        ) {
            if let Some(thumb) = get_or_decode_lru_thumb(lru, paths, &item.content_hash) {
                out.insert(item.content_hash.to_string(), thumb);
            }
        }
    }
    out
}

/// Fetch one thumbnail from `lru` (decoding from disk only on miss) with true LRU eviction.
pub fn get_or_decode_lru_thumb(
    lru: &mut ThumbLruCache,
    paths: &StorePaths,
    content_hash: &str,
) -> Option<DecodedThumb> {
    if let Some(hit) = lru.entries.get(content_hash).cloned() {
        if let Some(pos) = lru.order.iter().position(|k| k == content_hash) {
            if let Some(key) = lru.order.remove(pos) {
                lru.order.push_back(key);
            }
        }
        return Some(hit);
    }
    let bytes = load_thumbnail_bytes(paths, content_hash).ok()?;
    let decoded = decode_png_thumb(&bytes)?;
    while lru.entries.len() >= MAX_DAEMON_THUMB_CACHE {
        if let Some(evicted) = lru.order.pop_front() {
            lru.entries.remove(&evicted);
        } else {
            break;
        }
    }
    lru.order.push_back(content_hash.to_string());
    lru.entries
        .insert(content_hash.to_string(), decoded.clone());
    Some(decoded)
}

/// Insert an already-decoded thumbnail into `lru` with bounded 64-slot true LRU eviction.
pub fn insert_lru_thumb(lru: &mut ThumbLruCache, content_hash: String, decoded: DecodedThumb) {
    if let Some(pos) = lru.order.iter().position(|k| k == &content_hash) {
        lru.order.remove(pos);
    }
    while lru.entries.len() >= MAX_DAEMON_THUMB_CACHE {
        if let Some(evicted) = lru.order.pop_front() {
            lru.entries.remove(&evicted);
        } else {
            break;
        }
    }
    lru.order.push_back(content_hash.clone());
    lru.entries.insert(content_hash, decoded);
}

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
            if !cache.contains_key(item.content_hash.as_str()) {
                if let Ok(bytes) = load_thumbnail_bytes(paths, &item.content_hash) {
                    if let Some(thumb) = decode_png_thumb(&bytes) {
                        cache.insert(item.content_hash.to_string(), thumb);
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

/// Arm self-suppression for all 4 hashes a Wayland/XWayland bridge can echo for a video clip:
/// binary MP4 hash, raw path, `file://` URI, and `text/uri-list` (`file://...\r\n`).
pub fn arm_video_self_suppression(
    pipeline: &PipelineState,
    content_hash: &str,
    file_path: &str,
    now_ms: u64,
    suppress_ms: u64,
) -> PipelineState {
    let uri = path_to_file_uri(file_path);
    let uri_crlf = format!("{uri}\r\n");
    let p1 = arm_self_suppression(pipeline, content_hash.to_string(), now_ms, suppress_ms);
    let p2 = arm_self_suppression(&p1, hash_text(file_path), now_ms, suppress_ms);
    let p3 = arm_self_suppression(&p2, hash_text(&uri), now_ms, suppress_ms);
    arm_self_suppression(&p3, hash_text(&uri_crlf), now_ms, suppress_ms)
}

/// Map a live [`ClipboardPayload`] into a [`ClipboardSnapshotView`] for `Ctrl+Shift+C`.
pub fn payload_to_snapshot_view(payload: Option<ClipboardPayload>) -> ClipboardSnapshotView {
    match payload {
        None => ClipboardSnapshotView::Empty,
        Some(ClipboardPayload::Text { text, content_hash }) => ClipboardSnapshotView::Text {
            digest: content_hash,
            byte_len: text.len(),
            text,
            mime: String::from("text/plain; charset=utf-8"),
        },
        Some(ClipboardPayload::ImagePng {
            png_bytes,
            width,
            height,
            content_hash,
        }) => ClipboardSnapshotView::Image {
            digest: content_hash,
            byte_len: png_bytes.len() as u64,
            thumb: decode_png_thumb(&png_bytes),
            width,
            height,
            mime: String::from("image/png"),
        },
        Some(ClipboardPayload::FileUri { path, content_hash }) => ClipboardSnapshotView::Text {
            digest: content_hash,
            byte_len: path.len(),
            text: path,
            mime: String::from("text/uri-list"),
        },
    }
}

/// Format store disk usage summary for the Preferences dialog.
pub fn format_disk_usage_label(paths: &StorePaths) -> String {
    match copyr_store::store_disk_usage(paths).ok() {
        Some(u) => format!(
            "{}（{} 个图片 Blob）",
            copyr_ui::format_byte_size(u.db_bytes + u.blob_bytes + u.thumb_bytes),
            u.blob_files
        ),
        None => String::from("未知"),
    }
}

pub fn item_to_payload(paths: &StorePaths, item: &ClipboardItem) -> Result<ClipboardPayload> {
    match &item.content {
        ItemContent::Text { body, .. } => Ok(make_text_payload(body.to_string())),
        ItemContent::Image { meta } => {
            let png = load_image_bytes(paths, &item.content_hash)?;
            Ok(make_image_payload_with_hash(
                png,
                meta.width,
                meta.height,
                item.content_hash.to_string(),
            ))
        }
        ItemContent::Video { meta } => Ok(make_file_uri_payload(
            meta.file_path.to_string(),
            item.content_hash.to_string(),
        )),
    }
}

/// Read the live Wayland clipboard outside `DaemonState` lock and map into a [`ClipboardSnapshotView`].
pub fn build_live_clipboard_snapshot(
    shared: &std::sync::Arc<std::sync::Mutex<crate::daemon_state::DaemonState>>,
) -> ClipboardSnapshotView {
    let client = shared.lock().ok().and_then(|st| {
        st.clip_handle
            .as_ref()
            .map(copyr_clipboard::clipboard_client)
    });
    let payload = client.and_then(|c| copyr_clipboard::read_current_payload_via(&c).ok().flatten());
    payload_to_snapshot_view(payload)
}
