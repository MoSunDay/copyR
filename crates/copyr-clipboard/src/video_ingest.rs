//! Pure functional video MP4 ingestion with multi-hash anti-echo suppression.

use copyr_core::{
    hash_text, push_item, video_draft_from_mp4, HistoryPolicy, HistoryState, ItemSource,
    PushEffect, VideoMeta,
};

use crate::mime::path_to_file_uri;
use crate::pipeline::{
    arm_self_suppression, noop, prune_expired_suppression, IngestAction, IngestOutcome,
    PipelineConfig, PipelineState, SkipReason,
};

/// Ingest a recorded MP4 video into history and arm multi-hash self-suppression against
/// clipboard bridge echoes (`video_hash`, plain `file_path` text, and `file://` URI text).
#[allow(clippy::too_many_arguments)]
pub fn ingest_video_mp4(
    pipeline: &PipelineState,
    history: &HistoryState,
    content_hash: String,
    meta: VideoMeta,
    poster_png: Vec<u8>,
    policy: &HistoryPolicy,
    config: &PipelineConfig,
    now_ms: u64,
) -> IngestOutcome {
    let mut next_pipeline = prune_expired_suppression(pipeline, now_ms);
    if !next_pipeline.storing_enabled && !config.record_screenshots_when_paused {
        next_pipeline.stats.skipped_paused += 1;
        return noop(next_pipeline, history, SkipReason::Paused);
    }
    if content_hash.is_empty()
        || meta.width == 0
        || meta.height == 0
        || meta.byte_len == 0
        || meta.file_path.trim().is_empty()
    {
        return noop(next_pipeline, history, SkipReason::Empty);
    }

    // Suppress echo for the video content hash, its plain file path, and its file:// URI.
    let path_hash = hash_text(&meta.file_path);
    let uri = path_to_file_uri(&meta.file_path);
    let uri_hash = hash_text(&uri);
    let uri_crlf_hash = hash_text(&format!("{uri}\r\n"));
    for h in [content_hash.clone(), path_hash, uri_hash, uri_crlf_hash] {
        next_pipeline = arm_self_suppression(&next_pipeline, h, now_ms, config.self_suppress_ms);
    }
    next_pipeline.last_seen = Some((content_hash.clone(), now_ms));

    let draft = video_draft_from_mp4(content_hash.clone(), meta, ItemSource::VideoCapture);
    let outcome = push_item(history, draft, policy, now_ms);
    match outcome.effect {
        PushEffect::Ignored => noop(next_pipeline, history, SkipReason::Empty),
        PushEffect::Inserted { id, evicted_ids } => {
            next_pipeline.stats.captured_videos += 1;
            IngestOutcome {
                pipeline: next_pipeline,
                history: outcome.state,
                action: IngestAction::StoreVideo {
                    id,
                    content_hash,
                    poster_png,
                    evicted_ids,
                },
            }
        }
        PushEffect::MovedToTop { id } | PushEffect::UpdatedInPlace { id } => {
            next_pipeline.stats.captured_videos += 1;
            IngestOutcome {
                pipeline: next_pipeline,
                history: outcome.state,
                action: IngestAction::Promoted { id },
            }
        }
    }
}
