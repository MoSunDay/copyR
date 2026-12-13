//! Headless regression suite for `copyr-store`: SQLite WAL, blob dedup, GC, concurrency, recovery.

use std::fs;
use std::io::Cursor;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;

use copyr_core::{
    default_history_policy, empty_history, hash_image_png, image_draft_from_png, push_item,
    referenced_image_hashes, remove_items, text_draft, HistoryPolicy, ItemSource,
};
use copyr_store::{
    gc_orphan_blobs, load_history, load_image_bytes, load_thumbnail_bytes, open_db, save_history,
    save_history_and_gc, store_disk_usage, store_image_blob, store_paths, StoreError,
};
use image::{ImageFormat, Rgba, RgbaImage};

static SEQ: AtomicU64 = AtomicU64::new(0);

fn temp_store_dir(label: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "copyr-store-reg-{label}-{}-{n}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    dir
}

fn make_png(w: u32, h: u32, seed: u8) -> Vec<u8> {
    let mut img = RgbaImage::new(w, h);
    for (x, y, px) in img.enumerate_pixels_mut() {
        *px = Rgba([
            (x as u8).wrapping_add(seed),
            (y as u8).wrapping_add(seed),
            seed,
            255,
        ]);
    }
    let mut buf = Cursor::new(Vec::new());
    img.write_to(&mut buf, ImageFormat::Png)
        .expect("encode png");
    buf.into_inner()
}

#[test]
fn content_addressed_dedup_eviction_gc_and_usage_stats_are_exact() {
    let dir = temp_store_dir("dedup-gc");
    let paths = store_paths(dir.clone());
    let policy = HistoryPolicy {
        max_items: 2,
        move_to_top: true,
    };

    let png1 = make_png(400, 300, 10);
    let png2 = make_png(320, 200, 90);
    let h1 = hash_image_png(&png1);
    let h2 = hash_image_png(&png2);

    // Storing identical PNG twice keeps strictly 1 blob and 1 thumb file.
    store_image_blob(&paths, &h1, &png1).expect("store 1");
    store_image_blob(&paths, &h1, &png1).expect("store 1 again");
    store_image_blob(&paths, &h2, &png2).expect("store 2");

    let state = push_item(
        &empty_history(),
        image_draft_from_png(&png1, 400, 300, ItemSource::Screenshot),
        &policy,
        10,
    )
    .state;
    let state = push_item(
        &state,
        image_draft_from_png(&png2, 320, 200, ItemSource::Clipboard),
        &policy,
        20,
    )
    .state;
    save_history(&paths, &state).expect("save 2 images");
    let usage_before = store_disk_usage(&paths).expect("usage before");
    assert_eq!(usage_before.blob_files, 2);
    assert_eq!(usage_before.thumb_files, 2);

    // Push a 3rd text item -> evicts png1 (id=1); save_history_and_gc reclaims png1 blob & thumb.
    let state2 = push_item(
        &state,
        text_draft("evict oldest", ItemSource::Clipboard),
        &policy,
        30,
    )
    .state;
    let report = save_history_and_gc(&paths, &state2).expect("save+gc");
    assert_eq!(report.removed_blobs, 1);
    assert_eq!(report.removed_thumbs, 1);

    assert!(load_image_bytes(&paths, &h1).is_err());
    assert_eq!(load_image_bytes(&paths, &h2).expect("h2 kept"), png2);
    assert!(!load_thumbnail_bytes(&paths, &h2)
        .expect("thumb kept")
        .is_empty());

    // Delete remaining image and verify GC leaves 0 blobs/thumbs.
    let (state3, _) = remove_items(&state2, &[2], true);
    let report2 = save_history_and_gc(&paths, &state3).expect("save+gc 2");
    assert_eq!(report2.removed_blobs, 1);
    assert_eq!(report2.removed_thumbs, 1);
    let usage_after = store_disk_usage(&paths).expect("usage after");
    assert_eq!(usage_after.blob_files, 0);
    assert_eq!(usage_after.thumb_files, 0);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn wal_concurrent_readers_and_writer_remain_consistent_without_busy_errors() {
    let dir = temp_store_dir("wal-concurrency");
    let paths = Arc::new(store_paths(dir.clone()));
    let policy = default_history_policy();

    let mut initial = empty_history();
    for i in 0..10u64 {
        initial = push_item(
            &initial,
            text_draft(format!("seed-{i}"), ItemSource::Clipboard),
            &policy,
            i,
        )
        .state;
    }
    save_history(&paths, &initial).expect("seed save");

    let mut handles = Vec::new();
    for _ in 0..6 {
        let p = Arc::clone(&paths);
        handles.push(thread::spawn(move || {
            for _ in 0..20 {
                let loaded = load_history(&p).expect("concurrent read");
                assert!(loaded.items.len() >= 10);
            }
        }));
    }

    // Writer commits 15 sequential updates while 6 reader threads query SQLite WAL concurrently.
    let mut state = initial;
    for step in 0..15u64 {
        state = push_item(
            &state,
            text_draft(format!("update-{step}"), ItemSource::Clipboard),
            &policy,
            100 + step,
        )
        .state;
        save_history(&paths, &state).expect("concurrent write");
    }

    for h in handles {
        h.join().expect("reader thread ok");
    }

    let final_loaded = load_history(&paths).expect("final load");
    assert_eq!(final_loaded.items.len(), 25);
    assert_eq!(final_loaded, state);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn stray_tmp_files_and_repeated_migrations_recover_cleanly() {
    let dir = temp_store_dir("recovery");
    let paths = store_paths(dir.clone());

    // Repeated DB opens should be idempotent.
    let _c1 = open_db(&paths).expect("open 1");
    let _c2 = open_db(&paths).expect("open 2");

    // Simulate interrupted crash leaving stray .tmp files in blobs/ and thumbs/.
    fs::write(paths.blobs_dir.join("deadbeef.png.tmp"), b"partial").expect("write stray tmp");
    fs::write(paths.thumbs_dir.join("deadbeef.png.tmp"), b"partial").expect("write stray thumb");

    let history = load_history(&paths).expect("load empty");
    let _ = gc_orphan_blobs(&paths, &referenced_image_hashes(&history))
        .expect("gc succeeds with stray tmp");

    // Non-existent valid hash returns clean Io error, invalid hash returns InvalidHash.
    let missing_hash = "0".repeat(64);
    assert!(load_image_bytes(&paths, &missing_hash).is_err());
    assert!(matches!(
        load_image_bytes(&paths, "../etc/passwd"),
        Err(StoreError::InvalidHash(_))
    ));

    let _ = fs::remove_dir_all(&dir);
}
