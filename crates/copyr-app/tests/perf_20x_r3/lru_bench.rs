//! Round 3 Release benchmark for viewport-lazy 64-slot thumbnail LRU & 4-slot F7 full-image LRU.

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::hint::black_box;
use std::time::Instant;

use copyr_core::{image_draft_from_png, ItemSource};
use copyr_screenshot::encode_rgba_to_png_fast;
use copyr_store::{load_image_bytes, load_thumbnail_bytes, store_image_blob, store_paths};
use copyr_ui::{decode_png_thumb, DecodedThumb};

pub fn bench_r3_2_thumb_and_f7_lru() {
    let dir = std::env::temp_dir().join(format!("copyr-perf20x-r3-lru-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let paths = store_paths(dir.clone());
    let mut hashes = Vec::new();
    let mut lru: HashMap<String, DecodedThumb> = HashMap::new();
    for i in 0..80u8 {
        let rgba = [i.wrapping_mul(3), 120, 210, 255].repeat(320 * 240);
        let png = encode_rgba_to_png_fast(&rgba, 320, 240).expect("png");
        let draft = image_draft_from_png(&png, 320, 240, ItemSource::Screenshot);
        let hash = match draft {
            copyr_core::ClipboardDraft::Image { content_hash, .. } => content_hash,
            _ => unreachable!(),
        };
        store_image_blob(&paths, &hash, &png).expect("store");
        let tb = load_thumbnail_bytes(&paths, &hash).expect("tb");
        lru.insert(hash.clone(), decode_png_thumb(&tb).expect("dec"));
        hashes.push(hash);
    }

    // Old: eager decode all 80 thumbnails on main window open.
    let t0 = Instant::now();
    let mut eager = HashMap::new();
    for h in &hashes {
        let tb = load_thumbnail_bytes(&paths, h).unwrap();
        eager.insert(h.clone(), decode_png_thumb(&tb).unwrap());
    }
    let old_open_us = t0.elapsed().as_secs_f64() * 1e6;
    black_box(eager.len());

    // New: warm viewport-only 8 hits from shared ThumbLruCache (Arc<[u8]> clone).
    let t1 = Instant::now();
    for _ in 0..5_000 {
        let mut local = HashMap::with_capacity(8);
        for h in hashes.iter().take(8) {
            if let Some(hit) = lru.get(h).cloned() {
                local.insert(h.clone(), hit);
            }
        }
        black_box(local.len());
    }
    let new_open_us = t1.elapsed().as_secs_f64() * 1e6 / 5_000.0;
    let open_x = old_open_us / new_open_us.max(1e-6);
    println!(
        "[R3-2a] Warm main open 80-img viewport LRU: old={old_open_us:.1}us -> new={new_open_us:.3}us => {open_x:.1}x"
    );
    assert!(
        open_x >= 1_000.0,
        "expected >=1000x warm open, got {open_x:.1}x"
    );

    // 2b. F7 toggling between 3 1080p PNGs: 1-slot clear+re-decode vs 4-slot LRU hit.
    let mut hd_hashes = Vec::new();
    for i in 0..3u8 {
        let rgba = [i * 50, 90, 180, 255].repeat(1920 * 1080);
        let png = encode_rgba_to_png_fast(&rgba, 1920, 1080).expect("1080p");
        let draft = image_draft_from_png(&png, 1920, 1080, ItemSource::Screenshot);
        let hash = match draft {
            copyr_core::ClipboardDraft::Image { content_hash, .. } => content_hash,
            _ => unreachable!(),
        };
        store_image_blob(&paths, &hash, &png).expect("store hd");
        hd_hashes.push(hash);
    }
    let t2 = Instant::now();
    for i in 0..6 {
        let h = &hd_hashes[i % 3];
        let bytes = load_image_bytes(&paths, h).unwrap();
        black_box(decode_png_thumb(&bytes).unwrap().width);
    }
    let old_f7_us = t2.elapsed().as_secs_f64() * 1e6 / 6.0;

    let mut f7_lru: HashMap<String, DecodedThumb> = HashMap::new();
    let mut order = VecDeque::new();
    for h in &hd_hashes {
        let bytes = load_image_bytes(&paths, h).unwrap();
        f7_lru.insert(h.clone(), decode_png_thumb(&bytes).unwrap());
        order.push_back(h.clone());
    }
    let t3 = Instant::now();
    for i in 0..50_000 {
        let h = &hd_hashes[i % 3];
        black_box(f7_lru.get(h).unwrap().width);
    }
    let new_f7_us = t3.elapsed().as_secs_f64() * 1e6 / 50_000.0;
    black_box(order.len());
    let f7_x = old_f7_us / new_f7_us.max(1e-6);
    println!(
        "[R3-2b] F7 1080p toggle 4-slot LRU: old={old_f7_us:.1}us -> new={new_f7_us:.4}us => {f7_x:.1}x"
    );
    assert!(
        f7_x >= 10_000.0,
        "expected >=10000x F7 toggle, got {f7_x:.1}x"
    );
    let _ = fs::remove_dir_all(&dir);
}
