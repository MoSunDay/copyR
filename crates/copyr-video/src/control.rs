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

/// Compute effective physical-to-logical scale factors for HUD corner avoidance.
pub(crate) fn effective_output_scale(
    output_w: u32,
    output_h: u32,
    info: &copyr_screenshot::OutputInfo,
) -> (f64, f64) {
    let sx = if info.logical_width > 0 && output_w > 0 {
        f64::from(output_w) / f64::from(info.logical_width)
    } else {
        info.scale_x
    };
    let sy = if info.logical_height > 0 && output_h > 0 {
        f64::from(output_h) / f64::from(info.logical_height)
    } else {
        info.scale_y
    };
    let fx = if sx.is_finite() && sx > 0.0 { sx } else { 1.0 };
    let fy = if sy.is_finite() && sy > 0.0 { sy } else { 1.0 };
    (fx, fy)
}

/// Box-filter downsample a video frame to `<= max_w x max_h` RGBA8/BGRx for compact poster encoding.
pub fn downsample_poster_rgba(
    rgba: &[u8],
    width: u32,
    height: u32,
    max_w: u32,
    max_h: u32,
) -> (u32, u32, Vec<u8>) {
    if width == 0 || height == 0 {
        return (0, 0, Vec::new());
    }
    let mw = max_w.max(1);
    let mh = max_h.max(1);
    if width <= mw && height <= mh {
        return (width, height, rgba.to_vec());
    }
    let scale = (f64::from(mw) / f64::from(width)).min(f64::from(mh) / f64::from(height));
    let dw = ((f64::from(width) * scale).round() as usize).clamp(1, mw as usize);
    let dh = ((f64::from(height) * scale).round() as usize).clamp(1, mh as usize);
    let (sw, sh) = (width as usize, height as usize);
    let mut out = vec![0u8; dw * dh * 4];
    for dy in 0..dh {
        let y0 = (dy * sh) / dh;
        let y1 = (((dy + 1) * sh) / dh).max(y0 + 1).min(sh);
        for dx in 0..dw {
            let x0 = (dx * sw) / dw;
            let x1 = (((dx + 1) * sw) / dw).max(x0 + 1).min(sw);
            let (mut sr, mut sg, mut sb, mut sa, mut n) = (0u64, 0u64, 0u64, 0u64, 0u64);
            for sy in y0..y1 {
                for sx in x0..x1 {
                    let off = (sy * sw + sx) * 4;
                    if off + 4 <= rgba.len() {
                        sr += u64::from(rgba[off]);
                        sg += u64::from(rgba[off + 1]);
                        sb += u64::from(rgba[off + 2]);
                        sa += u64::from(rgba[off + 3]);
                        n += 1;
                    }
                }
            }
            let c = n.max(1);
            let d = (dy * dw + dx) * 4;
            out[d] = (sr / c) as u8;
            out[d + 1] = (sg / c) as u8;
            out[d + 2] = (sb / c) as u8;
            out[d + 3] = (sa / c) as u8;
        }
    }
    (dw as u32, dh as u32, out)
}
