//! Pure functional anti-drop, anti-double-write clipboard ingestion pipeline.

use copyr_core::{
    hash_image_png, image_draft_from_png, push_item, text_draft, HistoryPolicy, HistoryState,
    ItemSource, PushEffect,
};

use crate::mime::{ClipboardEvent, ClipboardPayload};

/// Default CopyQ-aligned duplicate-burst debounce window (150 ms).
pub const DEFAULT_DEBOUNCE_MS: u64 = 150;

/// Default self-origin hash suppression window (1500 ms) guarding against external clipboard bridges
/// that re-publish our own write without preserving `application/x-copyr-internal`.
pub const DEFAULT_SELF_SUPPRESS_MS: u64 = 1_500;

/// Pure configuration knobs for the ingestion pipeline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PipelineConfig {
    pub debounce_ms: u64,
    pub self_suppress_ms: u64,
    pub record_screenshots_when_paused: bool,
}

/// Default pipeline policy aligned with CopyQ behavior.
pub fn default_pipeline_config() -> PipelineConfig {
    PipelineConfig {
        debounce_ms: DEFAULT_DEBOUNCE_MS,
        self_suppress_ms: DEFAULT_SELF_SUPPRESS_MS,
        record_screenshots_when_paused: true,
    }
}

/// Active hash suppression entry created whenever copyR writes to the system clipboard.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SuppressedHash {
    pub content_hash: String,
    pub expires_at_ms: u64,
}

/// Diagnostic counters tracked purely inside [`PipelineState`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PipelineStats {
    pub captured_text: u64,
    pub captured_images: u64,
    pub captured_screenshots: u64,
    pub captured_videos: u64,
    pub suppressed_duplicates: u64,
    pub skipped_paused: u64,
    pub skipped_sensitive: u64,
    pub ignored_transient: u64,
}

/// Immutable pipeline state threaded purely across clipboard events.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PipelineState {
    pub storing_enabled: bool,
    pub suppressed: Vec<SuppressedHash>,
    pub last_seen: Option<(String, u64)>,
    pub stats: PipelineStats,
}

/// Reason a clipboard event produced no history mutation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SkipReason {
    Paused,
    Sensitive,
    SelfSuppressed,
    Debounced,
    TransientCleared,
    Empty,
    Error(String),
}

/// Persistence side-effect requested by the pure pipeline transition.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IngestAction {
    StoreText {
        id: u64,
        evicted_ids: Vec<u64>,
    },
    StoreImage {
        id: u64,
        content_hash: String,
        png_bytes: Vec<u8>,
        width: u32,
        height: u32,
        evicted_ids: Vec<u64>,
    },
    StoreVideo {
        id: u64,
        content_hash: String,
        poster_png: Vec<u8>,
        evicted_ids: Vec<u64>,
    },
    Promoted {
        id: u64,
    },
    NoOp(SkipReason),
}

/// Output of pure clipboard or screenshot ingestion.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IngestOutcome {
    pub pipeline: PipelineState,
    pub history: HistoryState,
    pub action: IngestAction,
}

/// Create an initial [`PipelineState`].
pub fn init_pipeline(storing_enabled: bool) -> PipelineState {
    PipelineState {
        storing_enabled,
        suppressed: Vec::new(),
        last_seen: None,
        stats: PipelineStats::default(),
    }
}

/// Enable or disable automatic clipboard recording (`Ctrl+Shift+X`).
pub fn set_storing_enabled(state: &PipelineState, enabled: bool) -> PipelineState {
    PipelineState {
        storing_enabled: enabled,
        ..state.clone()
    }
}

/// Toggle automatic clipboard recording (`Ctrl+Shift+X`).
pub fn toggle_storing(state: &PipelineState) -> PipelineState {
    set_storing_enabled(state, !state.storing_enabled)
}

/// Arm hash suppression for a payload copyR is about to publish to the system clipboard.
pub fn arm_self_suppression(
    state: &PipelineState,
    content_hash: String,
    now_ms: u64,
    window_ms: u64,
) -> PipelineState {
    let mut suppressed: Vec<SuppressedHash> = state
        .suppressed
        .iter()
        .filter(|e| now_ms <= e.expires_at_ms && e.content_hash != content_hash)
        .cloned()
        .collect();
    suppressed.push(SuppressedHash {
        content_hash,
        expires_at_ms: now_ms.saturating_add(window_ms),
    });
    PipelineState {
        suppressed,
        ..state.clone()
    }
}

/// Ingest an external Wayland [`ClipboardEvent`] into history with pause, sensitivity,
/// self-suppression, and duplicate-burst debouncing.
pub fn ingest_clipboard_event(
    pipeline: &PipelineState,
    history: &HistoryState,
    event: ClipboardEvent,
    policy: &HistoryPolicy,
    config: &PipelineConfig,
    now_ms: u64,
) -> IngestOutcome {
    let mut next_pipeline = prune_expired_suppression(pipeline, now_ms);

    match event {
        ClipboardEvent::Cleared => {
            next_pipeline.stats.ignored_transient += 1;
            noop(next_pipeline, history, SkipReason::TransientCleared)
        }
        ClipboardEvent::SkippedSensitive => {
            next_pipeline.stats.skipped_sensitive += 1;
            noop(next_pipeline, history, SkipReason::Sensitive)
        }
        ClipboardEvent::Error(msg) => noop(next_pipeline, history, SkipReason::Error(msg)),
        ClipboardEvent::Captured(payload) => {
            if !next_pipeline.storing_enabled {
                next_pipeline.stats.skipped_paused += 1;
                return noop(next_pipeline, history, SkipReason::Paused);
            }
            let hash = payload_hash(&payload);
            if is_suppressed(&next_pipeline, hash, now_ms) {
                next_pipeline.stats.suppressed_duplicates += 1;
                return noop(next_pipeline, history, SkipReason::SelfSuppressed);
            }
            if is_debounced(&next_pipeline, hash, now_ms, config.debounce_ms) {
                next_pipeline.stats.suppressed_duplicates += 1;
                return noop(next_pipeline, history, SkipReason::Debounced);
            }
            next_pipeline.last_seen = Some((hash.to_string(), now_ms));
            commit_payload(
                next_pipeline,
                history,
                payload,
                ItemSource::Clipboard,
                policy,
                now_ms,
            )
        }
    }
}

/// Ingest a PNG captured directly by `copyR screenshot`, bypassing automatic-monitor pause when
/// configured and automatically arming self-suppression against subsequent clipboard echo.
#[allow(clippy::too_many_arguments)]
pub fn ingest_screenshot_png(
    pipeline: &PipelineState,
    history: &HistoryState,
    png_bytes: Vec<u8>,
    width: u32,
    height: u32,
    policy: &HistoryPolicy,
    config: &PipelineConfig,
    now_ms: u64,
) -> IngestOutcome {
    let mut next_pipeline = prune_expired_suppression(pipeline, now_ms);
    if !next_pipeline.storing_enabled && !config.record_screenshots_when_paused {
        next_pipeline.stats.skipped_paused += 1;
        return noop(next_pipeline, history, SkipReason::Paused);
    }
    if png_bytes.is_empty() || width == 0 || height == 0 {
        return noop(next_pipeline, history, SkipReason::Empty);
    }

    let content_hash = hash_image_png(&png_bytes);
    next_pipeline = arm_self_suppression(
        &next_pipeline,
        content_hash.clone(),
        now_ms,
        config.self_suppress_ms,
    );
    next_pipeline.last_seen = Some((content_hash.clone(), now_ms));

    let payload = ClipboardPayload::ImagePng {
        png_bytes,
        width,
        height,
        content_hash,
    };
    commit_payload(
        next_pipeline,
        history,
        payload,
        ItemSource::Screenshot,
        policy,
        now_ms,
    )
}

fn commit_payload(
    mut pipeline: PipelineState,
    history: &HistoryState,
    payload: ClipboardPayload,
    source: ItemSource,
    policy: &HistoryPolicy,
    now_ms: u64,
) -> IngestOutcome {
    match payload {
        ClipboardPayload::Text { text, .. } => {
            let outcome = push_item(history, text_draft(text, source), policy, now_ms);
            match outcome.effect {
                PushEffect::Ignored => noop(pipeline, history, SkipReason::Empty),
                PushEffect::Inserted { id, evicted_ids } => {
                    pipeline.stats.captured_text += 1;
                    IngestOutcome {
                        pipeline,
                        history: outcome.state,
                        action: IngestAction::StoreText { id, evicted_ids },
                    }
                }
                PushEffect::MovedToTop { id } | PushEffect::UpdatedInPlace { id } => {
                    pipeline.stats.captured_text += 1;
                    IngestOutcome {
                        pipeline,
                        history: outcome.state,
                        action: IngestAction::Promoted { id },
                    }
                }
            }
        }
        ClipboardPayload::ImagePng {
            png_bytes,
            width,
            height,
            content_hash,
        } => {
            let draft = image_draft_from_png(&png_bytes, width, height, source);
            let outcome = push_item(history, draft, policy, now_ms);
            match outcome.effect {
                PushEffect::Ignored => noop(pipeline, history, SkipReason::Empty),
                PushEffect::Inserted { id, evicted_ids } => {
                    if source == ItemSource::Screenshot {
                        pipeline.stats.captured_screenshots += 1;
                    } else {
                        pipeline.stats.captured_images += 1;
                    }
                    IngestOutcome {
                        pipeline,
                        history: outcome.state,
                        action: IngestAction::StoreImage {
                            id,
                            content_hash,
                            png_bytes,
                            width,
                            height,
                            evicted_ids,
                        },
                    }
                }
                PushEffect::MovedToTop { id } | PushEffect::UpdatedInPlace { id } => {
                    if source == ItemSource::Screenshot {
                        pipeline.stats.captured_screenshots += 1;
                    } else {
                        pipeline.stats.captured_images += 1;
                    }
                    IngestOutcome {
                        pipeline,
                        history: outcome.state,
                        action: IngestAction::Promoted { id },
                    }
                }
            }
        }
        ClipboardPayload::FileUri { path, .. } => {
            let outcome = push_item(history, text_draft(path, source), policy, now_ms);
            match outcome.effect {
                PushEffect::Ignored => noop(pipeline, history, SkipReason::Empty),
                PushEffect::Inserted { id, evicted_ids } => {
                    pipeline.stats.captured_text += 1;
                    IngestOutcome {
                        pipeline,
                        history: outcome.state,
                        action: IngestAction::StoreText { id, evicted_ids },
                    }
                }
                PushEffect::MovedToTop { id } | PushEffect::UpdatedInPlace { id } => {
                    pipeline.stats.captured_text += 1;
                    IngestOutcome {
                        pipeline,
                        history: outcome.state,
                        action: IngestAction::Promoted { id },
                    }
                }
            }
        }
    }
}

fn payload_hash(payload: &ClipboardPayload) -> &str {
    match payload {
        ClipboardPayload::Text { content_hash, .. } => content_hash,
        ClipboardPayload::ImagePng { content_hash, .. } => content_hash,
        ClipboardPayload::FileUri { content_hash, .. } => content_hash,
    }
}

pub(crate) fn prune_expired_suppression(state: &PipelineState, now_ms: u64) -> PipelineState {
    let suppressed = state
        .suppressed
        .iter()
        .filter(|entry| now_ms <= entry.expires_at_ms)
        .cloned()
        .collect();
    PipelineState {
        suppressed,
        ..state.clone()
    }
}

fn is_suppressed(state: &PipelineState, hash: &str, now_ms: u64) -> bool {
    state
        .suppressed
        .iter()
        .any(|entry| entry.content_hash == hash && now_ms <= entry.expires_at_ms)
}

fn is_debounced(state: &PipelineState, hash: &str, now_ms: u64, window_ms: u64) -> bool {
    state
        .last_seen
        .as_ref()
        .is_some_and(|(prev_hash, ts)| prev_hash == hash && now_ms.saturating_sub(*ts) < window_ms)
}

pub(crate) fn noop(
    pipeline: PipelineState,
    history: &HistoryState,
    reason: SkipReason,
) -> IngestOutcome {
    IngestOutcome {
        pipeline,
        history: history.clone(),
        action: IngestAction::NoOp(reason),
    }
}
