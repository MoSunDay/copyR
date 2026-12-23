//! Content-addressed PNG blob and thumbnail atomic storage with orphan garbage collection.

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{Cursor, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use image::{GenericImageView, ImageFormat};

use crate::paths::{
    blob_path, ensure_store_dirs, thumb_path, GcReport, StoreError, StorePaths,
    DEFAULT_THUMB_MAX_HEIGHT, DEFAULT_THUMB_MAX_WIDTH,
};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Atomically write bytes to `target` via same-directory temp file + `sync_all` + `rename`.
pub fn atomic_write_bytes(target: &Path, bytes: &[u8]) -> Result<(), StoreError> {
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|source| StoreError::Io {
        path: parent.to_path_buf(),
        source,
    })?;

    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("blob");
    let tmp_path = parent.join(format!(".{file_name}.{pid}.{seq}.tmp"));

    let write_res = (|| -> Result<(), StoreError> {
        let mut file = File::create(&tmp_path).map_err(|source| StoreError::Io {
            path: tmp_path.clone(),
            source,
        })?;
        file.write_all(bytes).map_err(|source| StoreError::Io {
            path: tmp_path.clone(),
            source,
        })?;
        file.sync_all().map_err(|source| StoreError::Io {
            path: tmp_path.clone(),
            source,
        })?;
        fs::rename(&tmp_path, target).map_err(|source| StoreError::Io {
            path: target.to_path_buf(),
            source,
        })?;
        Ok(())
    })();

    if write_res.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    write_res
}

/// Decode a PNG buffer, return `(thumbnail_png_bytes, original_width, original_height)`.
pub fn generate_thumbnail_png(
    png_bytes: &[u8],
    max_width: u32,
    max_height: u32,
) -> Result<(Vec<u8>, u32, u32), StoreError> {
    let img = image::load_from_memory_with_format(png_bytes, ImageFormat::Png)?;
    let (width, height) = img.dimensions();

    if width <= max_width && height <= max_height {
        return Ok((png_bytes.to_vec(), width, height));
    }

    let thumb = img.thumbnail(max_width.max(1), max_height.max(1));
    let mut out = Cursor::new(Vec::new());
    thumb.write_to(&mut out, ImageFormat::Png)?;
    Ok((out.into_inner(), width, height))
}

/// Store a PNG image blob and its thumbnail under content-addressed paths.
/// Skips redundant disk writes when both files already exist, while returning `(width, height)`.
pub fn store_image_blob(
    paths: &StorePaths,
    content_hash: &str,
    png_bytes: &[u8],
) -> Result<(u32, u32), StoreError> {
    ensure_store_dirs(paths)?;
    let full_path = blob_path(paths, content_hash)?;
    let preview_path = thumb_path(paths, content_hash)?;

    let (thumb_bytes, width, height) =
        generate_thumbnail_png(png_bytes, DEFAULT_THUMB_MAX_WIDTH, DEFAULT_THUMB_MAX_HEIGHT)?;

    if !full_path.exists() {
        atomic_write_bytes(&full_path, png_bytes)?;
    }
    if !preview_path.exists() {
        atomic_write_bytes(&preview_path, &thumb_bytes)?;
    }
    Ok((width, height))
}

/// Store a video poster frame thumbnail (`thumbs/<content_hash>.png`) without writing a PNG blob.
pub fn store_video_poster_thumb(
    paths: &StorePaths,
    content_hash: &str,
    poster_png_bytes: &[u8],
) -> Result<(u32, u32), StoreError> {
    ensure_store_dirs(paths)?;
    let preview_path = thumb_path(paths, content_hash)?;
    let (thumb_bytes, width, height) = generate_thumbnail_png(
        poster_png_bytes,
        DEFAULT_THUMB_MAX_WIDTH,
        DEFAULT_THUMB_MAX_HEIGHT,
    )?;
    if !preview_path.exists() {
        atomic_write_bytes(&preview_path, &thumb_bytes)?;
    }
    Ok((width, height))
}

/// Read the original PNG bytes for an image history item.
pub fn load_image_bytes(paths: &StorePaths, content_hash: &str) -> Result<Vec<u8>, StoreError> {
    let path = blob_path(paths, content_hash)?;
    fs::read(&path).map_err(|source| StoreError::Io { path, source })
}

/// Read the pre-generated thumbnail PNG bytes (falls back to full blob if thumb is missing).
pub fn load_thumbnail_bytes(paths: &StorePaths, content_hash: &str) -> Result<Vec<u8>, StoreError> {
    let preview_path = thumb_path(paths, content_hash)?;
    if preview_path.exists() {
        return fs::read(&preview_path).map_err(|source| StoreError::Io {
            path: preview_path,
            source,
        });
    }
    load_image_bytes(paths, content_hash)
}

/// Remove PNG blobs and thumbnails whose content hashes are not in `live_hashes`.
pub fn gc_orphan_blobs(
    paths: &StorePaths,
    live_hashes: &BTreeSet<String>,
) -> Result<GcReport, StoreError> {
    gc_orphan_blobs_and_thumbs(paths, live_hashes, live_hashes)
}

/// Remove unreferenced PNG blobs (`live_blob_hashes`) and thumbnails (`live_thumb_hashes`).
pub fn gc_orphan_blobs_and_thumbs(
    paths: &StorePaths,
    live_blob_hashes: &BTreeSet<String>,
    live_thumb_hashes: &BTreeSet<String>,
) -> Result<GcReport, StoreError> {
    let (removed_blobs, freed_blobs) = sweep_dir(&paths.blobs_dir, live_blob_hashes)?;
    let (removed_thumbs, freed_thumbs) = sweep_dir(&paths.thumbs_dir, live_thumb_hashes)?;
    Ok(GcReport {
        removed_blobs,
        removed_thumbs,
        freed_bytes: freed_blobs.saturating_add(freed_thumbs),
    })
}

fn sweep_dir(dir: &Path, live_hashes: &BTreeSet<String>) -> Result<(usize, u64), StoreError> {
    if !dir.exists() {
        return Ok((0, 0));
    }
    let mut removed = 0usize;
    let mut freed = 0u64;
    let entries = fs::read_dir(dir).map_err(|source| StoreError::Io {
        path: dir.to_path_buf(),
        source,
    })?;
    for entry in entries {
        let entry = entry.map_err(|source| StoreError::Io {
            path: dir.to_path_buf(),
            source,
        })?;
        let path = entry.path();
        let Some(stem) = png_hash_stem(&path) else {
            continue;
        };
        if !live_hashes.contains(stem) {
            let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
            if fs::remove_file(&path).is_ok() {
                removed += 1;
                freed = freed.saturating_add(size);
            }
        }
    }
    Ok((removed, freed))
}

fn png_hash_stem(path: &Path) -> Option<&str> {
    if path.extension().and_then(|e| e.to_str()) != Some("png") {
        return None;
    }
    let stem = path.file_stem().and_then(|s| s.to_str())?;
    if stem.len() == 64 && stem.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        Some(stem)
    } else {
        None
    }
}
