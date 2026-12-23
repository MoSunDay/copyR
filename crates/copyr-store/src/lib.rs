//! SQLite metadata index and content-addressed PNG blob/thumbnail persistence.

pub mod blob;
pub mod db;
pub mod paths;

#[cfg(test)]
mod tests;

pub const CRATE_NAME: &str = "copyr-store";

pub use blob::{
    atomic_write_bytes, gc_orphan_blobs, gc_orphan_blobs_and_thumbs, generate_thumbnail_png,
    load_image_bytes, load_thumbnail_bytes, store_image_blob, store_video_poster_thumb,
};
pub use db::{load_history, open_db, save_history, save_history_and_gc, store_disk_usage};
pub use paths::{
    blob_path, default_data_dir, ensure_store_dirs, store_paths, thumb_path, validate_content_hash,
    GcReport, StoreError, StorePaths, StoreUsage, DEFAULT_THUMB_MAX_HEIGHT,
    DEFAULT_THUMB_MAX_WIDTH,
};
