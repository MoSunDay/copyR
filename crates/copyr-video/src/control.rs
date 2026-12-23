//! Cloneable, lock-free recording controller handle for cross-thread stop/cancel/status.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;

use crate::model::{RecordedVideo, RecordingStatus, VideoError};

static RECORDING_ACTIVE: AtomicBool = AtomicBool::new(false);

pub(crate) struct RecordingSlotGuard;

impl Drop for RecordingSlotGuard {
    fn drop(&mut self) {
        RECORDING_ACTIVE.store(false, Ordering::Release);
    }
}

/// Acquire the global non-reentrant recording lock (prevents stacked recordings).
pub fn try_acquire_recording_slot() -> Result<impl Drop, VideoError> {
    if RECORDING_ACTIVE
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return Err(VideoError::AlreadyRecording);
    }
    Ok(RecordingSlotGuard)
}

/// Terminal result of a completed or cancelled recording session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecordingOutcome {
    Finished(RecordedVideo),
    Cancelled,
}

/// Pure CFR pacer: compute how many frames (1..=`fps`) should be emitted at `elapsed_ns`
/// given `emitted_frames` already written at `fps`.
pub fn cfr_frames_due(elapsed_ns: u128, emitted_frames: u32, fps: u32) -> u32 {
    let fps_u128 = u128::from(fps.max(1));
    let target_total = ((elapsed_ns * fps_u128) / 1_000_000_000u128) + 1;
    let due = target_total.saturating_sub(u128::from(emitted_frames));
    (due as u32).min(fps.max(1))
}

/// Lightweight cloneable handle controlling an active recording without owning its join handle.
#[derive(Clone)]
pub struct RecordingController {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) fps: u32,
    pub(crate) output_path: PathBuf,
    pub(crate) stop_flag: Arc<AtomicBool>,
    pub(crate) cancel_flag: Arc<AtomicBool>,
    pub(crate) frame_count: Arc<AtomicU32>,
    pub(crate) elapsed_ms: Arc<AtomicU64>,
}

/// Snapshot live recording progress from a [`RecordingController`].
pub fn controller_status(ctrl: &RecordingController) -> RecordingStatus {
    RecordingStatus {
        active: !ctrl.stop_flag.load(Ordering::Acquire),
        width: ctrl.width,
        height: ctrl.height,
        fps: ctrl.fps,
        elapsed_ms: ctrl.elapsed_ms.load(Ordering::Relaxed),
        frame_count: ctrl.frame_count.load(Ordering::Relaxed),
        output_path: Some(ctrl.output_path.clone()),
    }
}

/// Request clean stop (finalize and commit `.mp4`) via a [`RecordingController`].
pub fn stop_controller(ctrl: &RecordingController) {
    ctrl.stop_flag.store(true, Ordering::Release);
}

/// Request immediate cancellation (discard temp files) via a [`RecordingController`].
pub fn cancel_controller(ctrl: &RecordingController) {
    ctrl.cancel_flag.store(true, Ordering::Release);
    ctrl.stop_flag.store(true, Ordering::Release);
}
