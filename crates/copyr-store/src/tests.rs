use std::fs;
use std::io::Cursor;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use copyr_core::{
    clear_unpinned, default_history_policy, empty_history, hash_image_png, image_draft_from_png,
    push_item, text_draft, toggle_pin, ItemContent, ItemSource,
};
use image::{GenericImageView, ImageFormat, Rgba, RgbaImage};

use super::*;

static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

fn temp_store_root(label: &str) -> PathBuf {
    let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let dir = std::env::temp_dir().join(format!("copyr-store-test-{label}-{pid}-{seq}"));
    let _ = fs::remove_dir_all(&dir);
    dir
}

fn make_png(width: u32, height: u32, seed: u8) -> Vec<u8> {
    let mut img = RgbaImage::new(width, height);
    for (x, y, px) in img.enumerate_pixels_mut() {
        *px = Rgba([
            ((x as u8).wrapping_add(seed)),
            ((y as u8).wrapping_add(seed.wrapping_mul(3))),
            seed,
            255,
        ]);
    }
    let mut buf = Cursor::new(Vec::new());
    img.write_to(&mut buf, ImageFormat::Png)
        .expect("encode test PNG");
    buf.into_inner()
}

#[test]
fn rejects_invalid_and_path_traversal_hashes() {
    assert!(validate_content_hash("../etc/passwd").is_err());
    assert!(validate_content_hash("deadbeef").is_err());
    assert!(validate_content_hash(&"A".repeat(64)).is_err());
    assert!(validate_content_hash(&"a".repeat(64)).is_ok());
}

#[test]
fn stores_png_blob_generates_bounded_thumbnail_and_reloads() {
    let root = temp_store_root("thumb");
    let paths = store_paths(root.clone());

    let png = make_png(800, 600, 42);
    let hash = hash_image_png(&png);
    let (w, h) = store_image_blob(&paths, &hash, &png).expect("store image blob");
    assert_eq!((w, h), (800, 600));

    let loaded_full = load_image_bytes(&paths, &hash).expect("load full image");
    assert_eq!(loaded_full, png);

    let loaded_thumb = load_thumbnail_bytes(&paths, &hash).expect("load thumb");
    let thumb_img =
        image::load_from_memory_with_format(&loaded_thumb, ImageFormat::Png).expect("decode thumb");
    let (tw, th) = thumb_img.dimensions();
    assert!(tw <= DEFAULT_THUMB_MAX_WIDTH);
    assert!(th <= DEFAULT_THUMB_MAX_HEIGHT);
    assert!(tw > 0 && th > 0);

    // Storing same hash again succeeds idempotently.
    let (w2, h2) = store_image_blob(&paths, &hash, &png).expect("idempotent store");
    assert_eq!((w2, h2), (800, 600));

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn persists_mixed_history_roundtrip_and_gc_reclaims_orphans() {
    let root = temp_store_root("roundtrip");
    let paths = store_paths(root.clone());
    let policy = default_history_policy();

    let shot1 = make_png(400, 250, 11);
    let hash1 = hash_image_png(&shot1);
    store_image_blob(&paths, &hash1, &shot1).expect("store shot1");

    let shot2 = make_png(320, 200, 22);
    let hash2 = hash_image_png(&shot2);
    store_image_blob(&paths, &hash2, &shot2).expect("store shot2");

    let s = empty_history();
    let s = push_item(
        &s,
        text_draft("hello copyR\n中文", ItemSource::Clipboard),
        &policy,
        100,
    )
    .state;
    let s = push_item(
        &s,
        image_draft_from_png(&shot1, 400, 250, ItemSource::Screenshot),
        &policy,
        200,
    )
    .state;
    let s = toggle_pin(&s, 2);
    let s = push_item(
        &s,
        image_draft_from_png(&shot2, 320, 200, ItemSource::Screenshot),
        &policy,
        300,
    )
    .state;

    save_history(&paths, &s).expect("save history");
    let reloaded = load_history(&paths).expect("load history");
    assert_eq!(reloaded, s);
    assert!(matches!(
        reloaded.items[0].content,
        ItemContent::Image { .. }
    ));
    assert!(reloaded.items[1].pinned);

    // Clear unpinned removes item 3 (shot2) and item 1 (text); GC reclaims shot2 blob & thumb.
    let (cleared, removed_ids) = clear_unpinned(&reloaded);
    assert_eq!(removed_ids, vec![3, 1]);
    let gc = save_history_and_gc(&paths, &cleared).expect("save and gc");
    assert_eq!(gc.removed_blobs, 1);
    assert_eq!(gc.removed_thumbs, 1);
    assert!(gc.freed_bytes > 0);

    let usage = store_disk_usage(&paths).expect("disk usage");
    assert_eq!(usage.blob_files, 1);
    assert_eq!(usage.thumb_files, 1);
    assert!(usage.db_bytes > 0);

    // Pinned shot1 remains intact on disk.
    assert_eq!(
        load_image_bytes(&paths, &hash1).expect("shot1 intact"),
        shot1
    );
    assert!(load_image_bytes(&paths, &hash2).is_err());

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn loads_200_items_with_50_screenshots_fast() {
    let root = temp_store_root("perf");
    let paths = store_paths(root.clone());
    let policy = default_history_policy();

    let mut state = empty_history();
    for i in 0..150u64 {
        state = push_item(
            &state,
            text_draft(
                format!("clipboard text item #{i} — Wayland copyR"),
                ItemSource::Clipboard,
            ),
            &policy,
            1_000 + i,
        )
        .state;
    }
    for i in 0..50u8 {
        let png = make_png(64, 48, i);
        let hash = hash_image_png(&png);
        let (w, h) = store_image_blob(&paths, &hash, &png).expect("store shot");
        state = push_item(
            &state,
            image_draft_from_png(&png, w, h, ItemSource::Screenshot),
            &policy,
            2_000 + u64::from(i),
        )
        .state;
    }
    assert_eq!(state.items.len(), 200);
    save_history(&paths, &state).expect("save 200 items");

    let t0 = Instant::now();
    let loaded = load_history(&paths).expect("reload 200 items");
    let elapsed_ms = t0.elapsed().as_millis();
    assert_eq!(loaded.items.len(), 200);
    assert!(
        elapsed_ms < 250,
        "expected fast reload of 200 items, took {elapsed_ms}ms"
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn migrates_legacy_v1_db_and_persists_video_with_poster_thumb_gc() {
    let root = temp_store_root("video_migrate");
    let paths = store_paths(root.clone());
    ensure_store_dirs(&paths).expect("mkdir");

    // Seed an exact legacy v1 schema DB (without video_* columns) containing one text item.
    {
        let conn = rusqlite::Connection::open(&paths.db_path).expect("open raw db");
        conn.execute_batch(
            "CREATE TABLE schema_meta (version INTEGER PRIMARY KEY);
             INSERT INTO schema_meta(version) VALUES (1);
             CREATE TABLE history_items (
                 id INTEGER PRIMARY KEY, position INTEGER NOT NULL,
                 content_hash TEXT NOT NULL UNIQUE, kind TEXT NOT NULL,
                 text_body TEXT, img_width INTEGER, img_height INTEGER,
                 img_byte_len INTEGER, img_mime TEXT,
                 pinned INTEGER NOT NULL DEFAULT 0, source TEXT NOT NULL,
                 created_at_ms INTEGER NOT NULL, updated_at_ms INTEGER NOT NULL
             );
             INSERT INTO history_items VALUES
               (1, 0, '0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef',
                'text', 'legacy text', NULL, NULL, NULL, NULL, 1, 'clipboard', 10, 10);",
        )
        .expect("seed v1");
    }

    let loaded = load_history(&paths).expect("migrate + load legacy v1");
    assert_eq!(loaded.items.len(), 1);

    let poster = make_png(640, 360, 77);
    let vhash = copyr_core::hash_video_mp4(b"mp4-demo-payload");
    store_video_poster_thumb(&paths, &vhash, &poster).expect("store poster thumb");
    let meta = copyr_core::VideoMeta {
        width: 640,
        height: 360,
        duration_ms: 2_500,
        frame_count: 75,
        fps: 30,
        byte_len: 123_456,
        mime: copyr_core::SharedStr::from("video/mp4"),
        file_path: copyr_core::SharedStr::from("/tmp/demo-video.mp4"),
    };
    let next = push_item(
        &loaded,
        copyr_core::video_draft_from_mp4(vhash.clone(), meta, ItemSource::VideoCapture),
        &default_history_policy(),
        500,
    )
    .state;
    let gc = save_history_and_gc(&paths, &next).expect("save video + gc");
    assert_eq!(gc.removed_thumbs, 0);
    assert!(!load_thumbnail_bytes(&paths, &vhash)
        .expect("video poster thumb retained")
        .is_empty());

    let reloaded = load_history(&paths).expect("reload migrated + video");
    assert_eq!(reloaded, next);
    assert!(matches!(
        reloaded.items[0].content,
        ItemContent::Video { .. }
    ));

    // Verify single-connection open_history_db + store_image_blob_with_thumb
    let (mut db, opened) = crate::open_history_db(&paths).expect("single-conn open");
    assert_eq!(opened, next);
    let thumb_hash = copyr_core::hash_image_png(&poster);
    let dims = crate::store_image_blob_with_thumb(&paths, &thumb_hash, &poster, &poster, 16, 16)
        .expect("store prebuilt thumb");
    assert_eq!(dims, (16, 16));
    assert_eq!(
        load_thumbnail_bytes(&paths, &thumb_hash).expect("load prebuilt thumb"),
        poster
    );
    let synced = push_item(
        &opened,
        text_draft("after-single-conn", ItemSource::Clipboard),
        &default_history_policy(),
        600,
    )
    .state;
    crate::sync_history_incremental(&mut db, &paths, &opened, &synced).expect("inc sync");
    assert_eq!(load_history(&paths).expect("reload after sync"), synced);

    let _ = fs::remove_dir_all(&root);
}
