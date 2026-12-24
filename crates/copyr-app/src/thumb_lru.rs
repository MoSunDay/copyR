//! Viewport-lazy shared thumbnail LRU and bounded 4-slot `F7` full-image LRU helpers.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};

use copyr_core::{ClipboardItem, HistoryState, ItemContent};
use copyr_store::{load_image_bytes, load_thumbnail_bytes, StorePaths};
use copyr_ui::{decode_png_thumb, DecodedThumb};

use crate::daemon_helpers::{
    get_or_decode_lru_thumb, insert_lru_thumb, thumb_lru_hit, MAX_DAEMON_THUMB_CACHE,
};
use crate::daemon_state::DaemonState;

const MAX_FULL_IMAGE_LRU: usize = 4;

/// Collect media hashes whose rows intersect the visible viewport (+ `prefetch_rows` margin).
pub fn visible_media_hashes(
    filtered: &[(usize, &ClipboardItem)],
    scroll_y: f32,
    viewport_h: f32,
    prefetch_rows: usize,
) -> Vec<String> {
    let margin = (prefetch_rows as f32) * 96.0;
    let lo = (scroll_y - margin).max(0.0);
    let hi = scroll_y + viewport_h.max(120.0) + margin;
    let mut y = 0.0f32;
    let mut hashes = Vec::new();
    for &(_, item) in filtered {
        let h = copyr_ui::row_height_for_item(item);
        if y + h >= lo && y <= hi {
            if matches!(
                item.content,
                ItemContent::Image { .. } | ItemContent::Video { .. }
            ) {
                hashes.push(item.content_hash.to_string());
            }
        } else if y > hi {
            break;
        }
        y += h + 6.0;
    }
    hashes
}

/// Populate `local_thumbs` ONLY for `needed_hashes`, hitting shared `DaemonState.thumb_cache`
/// under lock in nanoseconds and decoding misses strictly outside the mutex.
pub fn sync_visible_thumbs_via_lru(
    shared: &Arc<Mutex<DaemonState>>,
    paths: &StorePaths,
    needed_hashes: &[String],
    local_thumbs: &mut HashMap<String, DecodedThumb>,
) {
    let mut missing = Vec::new();
    if let Ok(mut st) = shared.lock() {
        for hash in needed_hashes {
            if local_thumbs.contains_key(hash.as_str()) {
                continue;
            }
            if let Some(hit) = thumb_lru_hit(&mut st.thumb_cache, hash) {
                local_thumbs.insert(hash.clone(), hit);
            } else {
                missing.push(hash.clone());
            }
        }
    }
    if missing.is_empty() {
        return;
    }
    let mut freshly_decoded = Vec::with_capacity(missing.len());
    for hash in missing {
        if let Ok(bytes) = load_thumbnail_bytes(paths, &hash) {
            if let Some(thumb) = decode_png_thumb(&bytes) {
                local_thumbs.insert(hash.clone(), thumb.clone());
                freshly_decoded.push((hash, thumb));
            }
        }
    }
    if !freshly_decoded.is_empty() {
        if let Ok(mut st) = shared.lock() {
            for (hash, thumb) in freshly_decoded {
                insert_lru_thumb(&mut st.thumb_cache, hash, thumb);
            }
        }
    }
    if local_thumbs.len() > MAX_DAEMON_THUMB_CACHE {
        let keep: HashSet<&str> = needed_hashes.iter().map(String::as_str).collect();
        local_thumbs.retain(|k, _| keep.contains(k.as_str()));
    }
}

/// Backfill thumbnails for `Alt+S` filtered items using the shared daemon LRU.
pub fn backfill_tray_thumbs_via_lru(
    shared: &Arc<Mutex<DaemonState>>,
    history: &HistoryState,
    indices: &[usize],
    limit: usize,
    thumbs: &mut HashMap<String, DecodedThumb>,
) {
    for &idx in indices.iter().take(limit) {
        let Some(item) = history.items.get(idx) else {
            continue;
        };
        if matches!(
            item.content,
            ItemContent::Image { .. } | ItemContent::Video { .. }
        ) && !thumbs.contains_key(item.content_hash.as_str())
        {
            if let Ok(mut st) = shared.lock() {
                let paths = st.store_paths.clone();
                if let Some(dec) =
                    get_or_decode_lru_thumb(&mut st.thumb_cache, &paths, &item.content_hash)
                {
                    thumbs.insert(item.content_hash.to_string(), dec);
                }
            }
        }
    }
}

/// Maintain a bounded 4-slot LRU of full-resolution `F7` preview images (zero re-decode on toggle).
pub fn ensure_full_image_lru(
    full_images: &mut HashMap<String, DecodedThumb>,
    order: &mut VecDeque<String>,
    paths: &StorePaths,
    content_hash: &str,
) {
    if full_images.contains_key(content_hash) {
        if let Some(pos) = order.iter().position(|k| k == content_hash) {
            if let Some(k) = order.remove(pos) {
                order.push_back(k);
            }
        }
        return;
    }
    if let Ok(png) = load_image_bytes(paths, content_hash) {
        if let Some(dec) = decode_png_thumb(&png) {
            while full_images.len() >= MAX_FULL_IMAGE_LRU {
                if let Some(evicted) = order.pop_front() {
                    full_images.remove(&evicted);
                } else {
                    break;
                }
            }
            let key = content_hash.to_string();
            order.push_back(key.clone());
            full_images.insert(key, dec);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use copyr_config::default_config;
    use copyr_core::{
        default_history_policy, empty_history, image_draft_from_png, push_item, text_draft,
        ItemSource,
    };
    use copyr_screenshot::encode_rgba_to_png_fast;
    use copyr_store::{store_image_blob, store_paths};
    use copyr_ui::{create_window_close_pair, window_redraw_pending};

    use super::*;
    use crate::daemon_ops::apply_reloaded_config;
    use crate::daemon_state::{init_daemon_state, persist_daemon_history};

    static SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(label: &str) -> PathBuf {
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("copyr-r3-lru-{label}-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn viewport_lazy_thumb_lru_and_4slot_full_image_lru_and_redraw_wakeup_work() {
        let root = temp_dir("viewport");
        let paths = store_paths(root.clone());
        let st = init_daemon_state(root.join("config.toml"), paths.clone(), None).expect("init");
        let policy = default_history_policy();
        let mut h = empty_history();
        let mut hashes = Vec::new();
        for i in 0..20u8 {
            let rgba = [i.wrapping_mul(11), 80, 160, 255].repeat(32 * 24);
            let png = encode_rgba_to_png_fast(&rgba, 32, 24).expect("png");
            let draft = image_draft_from_png(&png, 32, 24, ItemSource::Screenshot);
            let hash = match &draft {
                copyr_core::ClipboardDraft::Image { content_hash, .. } => content_hash.clone(),
                _ => unreachable!(),
            };
            store_image_blob(&paths, &hash, &png).expect("store");
            hashes.push(hash);
            h = push_item(&h, draft, &policy, 1000 + u64::from(i)).state;
        }

        let shared = Arc::new(Mutex::new(st));
        let filtered: Vec<_> = h.items.iter().enumerate().collect();
        let needed = visible_media_hashes(&filtered, 0.0, 400.0, 1);
        assert!(
            needed.len() < 12,
            "viewport-only should not load all 20 items: {}",
            needed.len()
        );

        let mut local1 = HashMap::new();
        sync_visible_thumbs_via_lru(&shared, &paths, &needed, &mut local1);
        assert_eq!(local1.len(), needed.len());

        // Second window open hits shared DaemonState.thumb_cache with Arc::ptr_eq (zero re-decode).
        let mut local2 = HashMap::new();
        sync_visible_thumbs_via_lru(&shared, &paths, &needed, &mut local2);
        for hash in &needed {
            assert!(Arc::ptr_eq(&local1[hash].rgba, &local2[hash].rgba));
        }

        // 4-slot F7 full-image LRU bounds memory to 4 and preserves hits on toggling.
        let mut full_map = HashMap::new();
        let mut full_order = VecDeque::new();
        for hash in hashes.iter().take(5) {
            ensure_full_image_lru(&mut full_map, &mut full_order, &paths, hash);
        }
        assert_eq!(full_map.len(), 4);
        assert!(!full_map.contains_key(&hashes[0]));
        assert!(full_map.contains_key(&hashes[4]));

        // Bug #2 & #14: background history/config changes bump revs and wake open Main Window.
        let (handle, rx) = create_window_close_pair().expect("close pair");
        {
            let mut st = shared.lock().unwrap();
            st.main_close = Some(handle);
            let prev_cfg_rev = st.config_rev;
            let mut cfg = default_config();
            cfg.tray.enabled = false;
            apply_reloaded_config(&mut st, cfg);
            assert_eq!(st.config_rev, prev_cfg_rev + 1);
            let next_h = push_item(
                &st.history,
                text_draft("bg copy", ItemSource::Clipboard),
                &policy,
                5000,
            )
            .state;
            persist_daemon_history(&mut st, next_h).expect("persist");
        }
        assert!(window_redraw_pending(&rx));

        let _ = fs::remove_dir_all(&root);
    }
}
