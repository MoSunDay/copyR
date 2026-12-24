//! Core immutable clipboard models and pure functional history transitions.

pub mod filter;
pub mod filter_cache;
pub mod history;
pub mod model;
pub mod reorder;
pub mod shared_str;

#[cfg(test)]
mod tests;

/// Workspace crate identifier used by integration sanity checks.
pub const CRATE_NAME: &str = "copyr-core";

pub use filter::{filter_items, item_at_display_index, recent_items, step_index};
pub use filter_cache::{
    filter_items_cached, materialize_filtered_items, new_filter_cache, FilterCache,
};
pub use history::{
    activate_item, clear_unpinned, edit_text_item, empty_history, from_items, push_item,
    referenced_image_hashes, referenced_thumb_hashes, remove_items, toggle_pin,
};
pub use model::{
    default_history_policy, finish_video_mp4_hasher, hash_image_png, hash_text, hash_video_mp4,
    hash_video_mp4_reader, image_draft_from_png, image_draft_with_hash, make_text_preview,
    new_video_mp4_hasher, text_draft, text_metrics, update_video_mp4_hasher, video_draft_from_mp4,
    ClipboardDraft, ClipboardItem, HistoryPolicy, HistoryState, ImageMeta, ItemContent, ItemSource,
    PushEffect, PushOutcome, VideoMeta, VideoMp4Hasher, DEFAULT_MAX_ITEMS, DEFAULT_PREVIEW_CHARS,
    DEFAULT_PREVIEW_LINES,
};
pub use reorder::{move_down, move_to_bottom, move_to_top, move_up};
pub use shared_str::SharedStr;
