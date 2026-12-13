//! Data directory layout, safe content-hash path resolution, and storage errors.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use thiserror::Error;

/// Default maximum thumbnail width matching CopyQ (`itemimage\max_image_width`).
pub const DEFAULT_THUMB_MAX_WIDTH: u32 = 320;

/// Default maximum thumbnail height matching CopyQ (`itemimage\max_image_height`).
pub const DEFAULT_THUMB_MAX_HEIGHT: u32 = 240;

/// Immutable file-system layout for copyR persistent history storage.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StorePaths {
    pub root: PathBuf,
    pub db_path: PathBuf,
    pub blobs_dir: PathBuf,
    pub thumbs_dir: PathBuf,
}

/// Summary of reclaimed orphan blob/thumbnail files.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GcReport {
    pub removed_blobs: usize,
    pub removed_thumbs: usize,
    pub freed_bytes: u64,
}

/// Disk footprint snapshot of SQLite + image blobs + thumbnails.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StoreUsage {
    pub db_bytes: u64,
    pub blob_bytes: u64,
    pub thumb_bytes: u64,
    pub blob_files: usize,
    pub thumb_files: usize,
}

/// Unified error type for `copyr-store`.
#[derive(Debug, Error)]
pub enum StoreError {
    #[error("invalid content hash '{0}': expected 64 lowercase hex characters")]
    InvalidHash(String),
    #[error("unable to determine XDG data directory")]
    MissingDataDir,
    #[error("I/O error at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("PNG image decode/encode error: {0}")]
    Image(#[from] image::ImageError),
    #[error("corrupted history row: {0}")]
    CorruptRow(String),
}

/// Resolve the default XDG data directory (`$XDG_DATA_HOME/copyr` or `~/.local/share/copyr`).
pub fn default_data_dir() -> Result<PathBuf, StoreError> {
    if let Ok(xdg) = env::var("XDG_DATA_HOME") {
        let trimmed = xdg.trim();
        if !trimmed.is_empty() {
            return Ok(PathBuf::from(trimmed).join("copyr"));
        }
    }
    let home = env::var("HOME").map_err(|_| StoreError::MissingDataDir)?;
    let trimmed = home.trim();
    if trimmed.is_empty() {
        return Err(StoreError::MissingDataDir);
    }
    Ok(PathBuf::from(trimmed)
        .join(".local")
        .join("share")
        .join("copyr"))
}

/// Construct [`StorePaths`] rooted at `root`.
pub fn store_paths(root: PathBuf) -> StorePaths {
    let db_path = root.join("history.db");
    let blobs_dir = root.join("blobs");
    let thumbs_dir = root.join("thumbs");
    StorePaths {
        root,
        db_path,
        blobs_dir,
        thumbs_dir,
    }
}

/// Ensure root, `blobs/`, and `thumbs/` directories exist on disk.
pub fn ensure_store_dirs(paths: &StorePaths) -> Result<(), StoreError> {
    for dir in [&paths.root, &paths.blobs_dir, &paths.thumbs_dir] {
        fs::create_dir_all(dir).map_err(|source| StoreError::Io {
            path: dir.clone(),
            source,
        })?;
    }
    Ok(())
}

/// Validate that a content hash is strictly 64 lowercase hex characters (prevents path traversal).
pub fn validate_content_hash(hash: &str) -> Result<(), StoreError> {
    let valid = hash.len() == 64 && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    if valid {
        Ok(())
    } else {
        Err(StoreError::InvalidHash(hash.to_string()))
    }
}

/// Resolve the full PNG blob path for a validated content hash.
pub fn blob_path(paths: &StorePaths, content_hash: &str) -> Result<PathBuf, StoreError> {
    validate_content_hash(content_hash)?;
    Ok(paths.blobs_dir.join(format!("{content_hash}.png")))
}

/// Resolve the thumbnail PNG path for a validated content hash.
pub fn thumb_path(paths: &StorePaths, content_hash: &str) -> Result<PathBuf, StoreError> {
    validate_content_hash(content_hash)?;
    Ok(paths.thumbs_dir.join(format!("{content_hash}.png")))
}

/// Compute total size and file count for a directory (non-recursive).
pub fn dir_usage(dir: &Path) -> Result<(u64, usize), StoreError> {
    if !dir.exists() {
        return Ok((0, 0));
    }
    let mut bytes = 0u64;
    let mut count = 0usize;
    let entries = fs::read_dir(dir).map_err(|source| StoreError::Io {
        path: dir.to_path_buf(),
        source,
    })?;
    for entry in entries {
        let entry = entry.map_err(|source| StoreError::Io {
            path: dir.to_path_buf(),
            source,
        })?;
        let meta = entry.metadata().map_err(|source| StoreError::Io {
            path: entry.path(),
            source,
        })?;
        if meta.is_file() {
            bytes = bytes.saturating_add(meta.len());
            count += 1;
        }
    }
    Ok((bytes, count))
}
