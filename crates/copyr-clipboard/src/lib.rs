//! Pure Wayland clipboard monitoring, ownership serving, and virtual-keyboard paste.

pub mod mime;
pub mod mime_cache;
pub mod paste_policy;
pub mod pipe;
pub mod pipeline;
pub mod video_ingest;
pub mod wayland_dispatch;
pub mod wayland_loop;
pub mod wayland_offer;
pub mod wayland_paste;
pub mod wayland_state;

#[cfg(test)]
mod paste_tests;
#[cfg(test)]
mod pipeline_tests;
#[cfg(test)]
mod tests;

pub const CRATE_NAME: &str = "copyr-clipboard";

pub use mime::{
    advertised_mimes_for_payload, default_monitor_options, encode_payload_for_mime,
    has_password_hint_mime, has_unconditional_secret_mime, is_internal_offer, is_secret_hint_bytes,
    make_file_uri_payload, make_image_payload, make_image_payload_with_hash, make_text_payload,
    normalize_image_to_png, parse_png_ihdr, path_to_file_uri, payload_bytes_for_mime,
    select_candidate_mimes, select_preferred_mime, ClipboardError, ClipboardEvent,
    ClipboardPayload, DataControlProtocol, MimeChoice, MonitorOptions, DEFAULT_MAX_PAYLOAD_BYTES,
    INTERNAL_MARKER_MIME, KEEPASS_SECRET_MIME, PASSWORD_HINT_MIME,
};
pub use mime_cache::{encode_payload_for_mime_cached, EncodedMimeBytes};
pub use paste_policy::{
    choose_paste_shortcut, default_paste_plan, key_sequence_for_shortcut, minimal_paste_xkb_keymap,
    PasteOutcome, PastePlan, PasteShortcut, ToplevelInfo, EVDEV_KEY_LEFTCTRL, EVDEV_KEY_LEFTSHIFT,
    EVDEV_KEY_V, WL_KEYMAP_FORMAT_XKB_V1, XKB_MOD_CTRL, XKB_MOD_SHIFT,
};
pub use pipeline::{
    arm_self_suppression, default_pipeline_config, ingest_clipboard_event, ingest_screenshot_png,
    ingest_screenshot_png_with_hash, init_pipeline, set_storing_enabled, toggle_storing,
    IngestAction, IngestOutcome, PipelineConfig, PipelineState, PipelineStats, SkipReason,
    SuppressedHash, DEFAULT_DEBOUNCE_MS, DEFAULT_SELF_SUPPRESS_MS,
};
pub use video_ingest::ingest_video_mp4;
pub use wayland_loop::{
    active_protocol, clipboard_client, read_current_payload, read_current_payload_via,
    set_clipboard_payload, set_clipboard_payload_via, shutdown_clipboard, spawn_wayland_clipboard,
    ClipboardClient, ClipboardHandle,
};
pub use wayland_paste::{
    execute_wayland_paste, probe_virtual_keyboard_keymap, query_active_toplevel, send_virtual_paste,
};
