//! Core immutable clipboard models and pure functional history transitions.

pub mod filter;
pub mod history;
pub mod model;
pub mod reorder;

#[cfg(test)]
mod tests;

/// Workspace crate identifier used by integration sanity checks.
pub const CRATE_NAME: &str = "copyr-core";

pub use filter::{filter_items, item_at_display_index, recent_items, step_index};
pub use history::{
    activate_item, clear_unpinned, edit_text_item, empty_history, from_items, push_item,
    referenced_image_hashes, referenced_thumb_hashes, remove_items, toggle_pin,
};
pub use model::{
    default_history_policy, hash_image_png, hash_text, hash_video_mp4, image_draft_from_png,
    make_text_preview, text_draft, text_metrics, video_draft_from_mp4, ClipboardDraft,
    ClipboardItem, HistoryPolicy, HistoryState, ImageMeta, ItemContent, ItemSource, PushEffect,
    PushOutcome, VideoMeta, DEFAULT_MAX_ITEMS, DEFAULT_PREVIEW_CHARS, DEFAULT_PREVIEW_LINES,
};
pub use reorder::{move_down, move_to_bottom, move_to_top, move_up};
