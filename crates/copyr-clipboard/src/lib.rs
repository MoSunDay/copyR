//! Pure Wayland clipboard monitoring, ownership serving, and virtual-keyboard paste.

pub mod mime;
pub mod pipe;
pub mod pipeline;
pub mod wayland_dispatch;
pub mod wayland_loop;
pub mod wayland_offer;
pub mod wayland_state;

#[cfg(test)]
mod pipeline_tests;
#[cfg(test)]
mod tests;

pub const CRATE_NAME: &str = "copyr-clipboard";

pub use mime::{
    advertised_mimes_for_payload, default_monitor_options, has_password_hint_mime,
    has_unconditional_secret_mime, is_internal_offer, is_secret_hint_bytes, make_image_payload,
    make_text_payload, normalize_image_to_png, payload_bytes_for_mime, select_candidate_mimes,
    select_preferred_mime, ClipboardError, ClipboardEvent, ClipboardPayload, DataControlProtocol,
    MimeChoice, MonitorOptions, DEFAULT_MAX_PAYLOAD_BYTES, INTERNAL_MARKER_MIME,
    KEEPASS_SECRET_MIME, PASSWORD_HINT_MIME,
};
pub use pipeline::{
    arm_self_suppression, default_pipeline_config, ingest_clipboard_event, ingest_screenshot_png,
    init_pipeline, set_storing_enabled, toggle_storing, IngestAction, IngestOutcome,
    PipelineConfig, PipelineState, PipelineStats, SkipReason, SuppressedHash, DEFAULT_DEBOUNCE_MS,
    DEFAULT_SELF_SUPPRESS_MS,
};
pub use wayland_loop::{
    active_protocol, read_current_payload, set_clipboard_payload, shutdown_clipboard,
    spawn_wayland_clipboard, ClipboardHandle,
};
