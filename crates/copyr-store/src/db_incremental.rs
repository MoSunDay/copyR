//! Persistent SQLite WAL connection with O(1) incremental diff persistence and targeted blob GC.

use std::collections::{HashMap, HashSet};

use copyr_core::{ClipboardItem, HistoryState, ItemContent};
use rusqlite::{params, Connection, Transaction};

use crate::blob::remove_unreferenced_blobs_for_hashes;
use crate::db::{encode_source, load_history_with_positions, open_db};
use crate::paths::{GcReport, StoreError, StorePaths};

const REBALANCE_FLOOR: i64 = i64::MIN / 2;

/// Persistent SQLite connection + sparse `i64` position index for O(1) incremental writes.
pub struct HistoryDb {
    conn: Connection,
    positions: HashMap<u64, i64>,
}

/// Open the persistent SQLite history database once, loading history and positions in 1 query.
pub fn open_history_db(paths: &StorePaths) -> Result<(HistoryDb, HistoryState), StoreError> {
    let conn = open_db(paths)?;
    let (history, positions) = load_history_with_positions(&conn)?;
    Ok((HistoryDb { conn, positions }, history))
}

/// Synchronize cached `id -> position` map after an external dense `0..N` `save_history` write.
pub fn refresh_db_positions(db: &mut HistoryDb, state: &HistoryState) {
    db.positions.clear();
    for (pos, item) in state.items.iter().enumerate() {
        db.positions.insert(item.id, pos as i64);
    }
}

/// Synchronize `prev -> next` incrementally on the persistent WAL connection, touching only
/// changed/added/deleted rows and reclaiming blobs strictly for removed media hashes.
pub fn sync_history_incremental(
    db: &mut HistoryDb,
    paths: &StorePaths,
    prev: &HistoryState,
    next: &HistoryState,
) -> Result<GcReport, StoreError> {
    let prev_map: HashMap<u64, &ClipboardItem> = prev.items.iter().map(|it| (it.id, it)).collect();
    let next_ids: HashSet<u64> = next.items.iter().map(|it| it.id).collect();

    let mut deleted_ids = Vec::new();
    let mut evicted_img_hashes = Vec::new();
    let mut evicted_thumb_hashes = Vec::new();
    for old in &prev.items {
        if !next_ids.contains(&old.id) {
            deleted_ids.push(old.id);
            match &old.content {
                ItemContent::Image { .. } => {
                    evicted_img_hashes.push(old.content_hash.to_string());
                    evicted_thumb_hashes.push(old.content_hash.to_string());
                }
                ItemContent::Video { .. } => {
                    evicted_thumb_hashes.push(old.content_hash.to_string());
                }
                ItemContent::Text { .. } => {}
            }
        }
    }

    let next_positions = compute_next_positions(&db.positions, &next.items);
    let tx = db.conn.transaction()?;
    {
        if !deleted_ids.is_empty() {
            let mut del_stmt = tx.prepare_cached("DELETE FROM history_items WHERE id = ?1")?;
            for id in &deleted_ids {
                del_stmt.execute(params![*id as i64])?;
            }
        }

        for (item, &new_pos) in next.items.iter().zip(next_positions.iter()) {
            let old_pos = db.positions.get(&item.id).copied();
            match prev_map.get(&item.id) {
                None => insert_or_replace_item(&tx, item, new_pos)?,
                Some(old_item) => {
                    if *old_item != item {
                        insert_or_replace_item(&tx, item, new_pos)?;
                    } else if old_pos != Some(new_pos) {
                        let mut upd = tx.prepare_cached(
                            "UPDATE history_items SET position = ?1 WHERE id = ?2",
                        )?;
                        upd.execute(params![new_pos, item.id as i64])?;
                    }
                }
            }
        }
    }
    tx.commit()?;

    for id in &deleted_ids {
        db.positions.remove(id);
    }
    for (item, &pos) in next.items.iter().zip(next_positions.iter()) {
        db.positions.insert(item.id, pos);
    }

    Ok(remove_unreferenced_blobs_for_hashes(
        paths,
        &evicted_img_hashes,
        &evicted_thumb_hashes,
        next,
    ))
}

fn compute_next_positions(existing: &HashMap<u64, i64>, items: &[ClipboardItem]) -> Vec<i64> {
    let n = items.len();
    if n == 0 {
        return Vec::new();
    }

    // Fast path A: all items already have strictly increasing positions (e.g. delete / edit / pin).
    let mut all_valid = true;
    let mut out = Vec::with_capacity(n);
    let mut prev_pos = i64::MIN;
    for item in items {
        if let Some(&p) = existing.get(&item.id) {
            if p > prev_pos {
                out.push(p);
                prev_pos = p;
                continue;
            }
        }
        all_valid = false;
        break;
    }
    if all_valid {
        return out;
    }

    // Fast path B: single head insert or promote-to-top while `items[1..]` stay strictly ordered.
    if n >= 2 {
        let mut rest_valid = true;
        let mut rest = Vec::with_capacity(n - 1);
        let mut p_prev = i64::MIN;
        for item in &items[1..] {
            if let Some(&p) = existing.get(&item.id) {
                if p > p_prev {
                    rest.push(p);
                    p_prev = p;
                    continue;
                }
            }
            rest_valid = false;
            break;
        }
        if rest_valid && rest[0] > REBALANCE_FLOOR {
            let mut full = Vec::with_capacity(n);
            full.push(rest[0] - 1);
            full.extend_from_slice(&rest);
            return full;
        }
    } else if n == 1 {
        let min_existing = existing.values().copied().min().unwrap_or(0);
        if min_existing > REBALANCE_FLOOR {
            return vec![min_existing - 1];
        }
    }

    // Fast path C: single tail move (move_to_bottom) while `items[..n-1]` stay strictly ordered.
    if n >= 2 {
        let mut head_valid = true;
        let mut head = Vec::with_capacity(n - 1);
        let mut p_prev = i64::MIN;
        for item in &items[..n - 1] {
            if let Some(&p) = existing.get(&item.id) {
                if p > p_prev {
                    head.push(p);
                    p_prev = p;
                    continue;
                }
            }
            head_valid = false;
            break;
        }
        if head_valid && head[n - 2] < i64::MAX / 2 {
            head.push(head[n - 2] + 1);
            return head;
        }
    }

    // Fallback: dense contiguous reindex `0..n` (still only updates rows whose position changed).
    (0..n as i64).collect()
}

fn insert_or_replace_item(
    tx: &Transaction<'_>,
    item: &ClipboardItem,
    pos: i64,
) -> Result<(), StoreError> {
    let mut stmt = tx.prepare_cached(
        "INSERT OR REPLACE INTO history_items (
            id, position, content_hash, kind, text_body,
            img_width, img_height, img_byte_len, img_mime,
            video_duration_ms, video_fps, video_frames, video_path,
            pinned, source, created_at_ms, updated_at_ms
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
    )?;
    let (kind, text_body, w, h, len, mime, v_dur, v_fps, v_frames, v_path) = match &item.content {
        ItemContent::Text { body, .. } => (
            "text",
            Some(body.as_str()),
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        ),
        ItemContent::Image { meta } => (
            "image",
            None,
            Some(i64::from(meta.width)),
            Some(i64::from(meta.height)),
            Some(meta.byte_len as i64),
            Some(meta.mime.as_str()),
            None,
            None,
            None,
            None,
        ),
        ItemContent::Video { meta } => (
            "video",
            None,
            Some(i64::from(meta.width)),
            Some(i64::from(meta.height)),
            Some(meta.byte_len as i64),
            Some(meta.mime.as_str()),
            Some(meta.duration_ms as i64),
            Some(i64::from(meta.fps)),
            Some(i64::from(meta.frame_count)),
            Some(meta.file_path.as_str()),
        ),
    };
    stmt.execute(params![
        item.id as i64,
        pos,
        item.content_hash.as_str(),
        kind,
        text_body,
        w,
        h,
        len,
        mime,
        v_dur,
        v_fps,
        v_frames,
        v_path,
        i64::from(item.pinned),
        encode_source(item.source),
        item.created_at_ms as i64,
        item.updated_at_ms as i64,
    ])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use copyr_core::{
        default_history_policy, move_down, move_to_bottom, move_to_top, move_up, push_item,
        remove_items, text_draft, toggle_pin, ItemSource,
    };

    use super::*;
    use crate::db::load_history;
    use crate::paths::store_paths;

    static SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_store(label: &str) -> PathBuf {
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("copyr-inc-db-{label}-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn incremental_sync_matches_full_reload_across_inserts_promotes_reorders_and_deletes() {
        let root = temp_store("equiv");
        let paths = store_paths(root.clone());
        let (mut db, mut hist) = open_history_db(&paths).expect("open db");
        let mut policy = default_history_policy();
        policy.max_items = 8;

        for i in 1..=12u64 {
            let next = push_item(
                &hist,
                text_draft(format!("entry-{i}"), ItemSource::Clipboard),
                &policy,
                i * 100,
            )
            .state;
            sync_history_incremental(&mut db, &paths, &hist, &next).expect("insert");
            hist = next;
        }
        assert_eq!(load_history(&paths).expect("reload 1"), hist);

        // Promote existing item to top
        let promoted = push_item(
            &hist,
            text_draft("entry-6", ItemSource::Clipboard),
            &policy,
            9_000,
        )
        .state;
        sync_history_incremental(&mut db, &paths, &hist, &promoted).expect("promote");
        hist = promoted;
        assert_eq!(load_history(&paths).expect("reload 2"), hist);

        // Toggle pin, move up/down/bottom/top, and delete
        let id2 = hist.items[2].id;
        let pinned = toggle_pin(&hist, id2);
        sync_history_incremental(&mut db, &paths, &hist, &pinned).expect("pin");
        hist = pinned;

        let moved_down = move_down(&hist, id2);
        sync_history_incremental(&mut db, &paths, &hist, &moved_down).expect("down");
        hist = moved_down;

        let moved_up = move_up(&hist, id2);
        sync_history_incremental(&mut db, &paths, &hist, &moved_up).expect("up");
        hist = moved_up;

        let moved_bot = move_to_bottom(&hist, id2);
        sync_history_incremental(&mut db, &paths, &hist, &moved_bot).expect("bot");
        hist = moved_bot;

        let moved_top = move_to_top(&hist, id2);
        sync_history_incremental(&mut db, &paths, &hist, &moved_top).expect("top");
        hist = moved_top;

        let (removed, _) = remove_items(&hist, &[hist.items[4].id], false);
        sync_history_incremental(&mut db, &paths, &hist, &removed).expect("del");
        hist = removed;

        assert_eq!(load_history(&paths).expect("reload final"), hist);
        let _ = fs::remove_dir_all(&root);
    }
}
