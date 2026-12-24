//! High-level CFR video recording session orchestrator (selection -> Wayland stream -> HUD -> MP4).

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{mpsc, Arc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use copyr_screenshot::{
    capture_output_frame, encode_rgba_to_png_fast, select_region_on_frame, PixelRect,
};

pub use crate::control::{cfr_frames_due, try_acquire_recording_slot, RecordingOutcome};
use crate::control::{effective_output_scale, RecordingController};
use crate::encoder::{
    abort_video_encoder, detect_available_encoder, finish_video_encoder,
    open_video_encoder_with_layout, push_encoder_duplicate_frame, push_encoder_rgba_frame,
};
use crate::hud::spawn_recording_hud;
use crate::model::{
    align_rect_even, choose_hud_anchor, downsample_poster_rgba, logical_region_to_physical,
    RecordedVideo, RecordingStatus, VideoCaptureMode, VideoError, VideoRecordOptions,
};
use crate::stream_capture::{
    capture_next_region_frame_layout, close_frame_stream, open_frame_stream,
    open_frame_stream_for_region, stream_shm_format, FrameGrab,
};
use crate::stream_damage::{normalize_poster_to_rgba, preferred_raw_layout};

/// Live control handle for an active background screen video recording session.
pub struct RecordingSessionHandle {
    width: u32,
    height: u32,
    fps: u32,
    output_path: PathBuf,
    stop_flag: Arc<AtomicBool>,
    cancel_flag: Arc<AtomicBool>,
    frame_count: Arc<AtomicU32>,
    elapsed_ms: Arc<AtomicU64>,
    result_rx: mpsc::Receiver<Result<RecordingOutcome, VideoError>>,
    join: Option<JoinHandle<()>>,
}

/// Start a region or full-screen pure-Wayland MP4 recording session.
/// Returns `Ok(None)` if the user cancels the interactive region selection overlay.
pub fn start_video_recording(
    mode: VideoCaptureMode,
    options: VideoRecordOptions,
) -> Result<Option<RecordingSessionHandle>, VideoError> {
    let slot_guard = try_acquire_recording_slot()?;
    let fps = options.fps.clamp(5, 60);
    let crf = options.crf.clamp(14, 35);

    let (resolved_output_name, region, output_w, output_h) = match mode {
        VideoCaptureMode::Region(overlay_opts) => {
            let frozen = capture_output_frame(options.output_name.as_deref(), false)?;
            let Some(raw_rect) = select_region_on_frame(&frozen, overlay_opts)? else {
                drop(slot_guard);
                return Ok(None);
            };
            let aligned = align_rect_even(raw_rect, frozen.width, frozen.height)?;
            (
                Some(frozen.output.name),
                aligned,
                frozen.width,
                frozen.height,
            )
        }
        VideoCaptureMode::FixedRegion(logical) => {
            let s = open_frame_stream_for_region(
                options.output_name.as_deref(),
                options.include_cursor,
                Some(logical),
            )?;
            let info = s.output_info.clone();
            close_frame_stream(s);
            let rect = logical_region_to_physical(logical, &info)?;
            (
                Some(info.name),
                rect,
                info.physical_width,
                info.physical_height,
            )
        }
        VideoCaptureMode::FullScreen => {
            let s = open_frame_stream(options.output_name.as_deref(), options.include_cursor)?;
            let info = s.output_info.clone();
            close_frame_stream(s);
            let rect = PixelRect {
                x: 0,
                y: 0,
                width: info.physical_width,
                height: info.physical_height,
            };
            (
                Some(info.name),
                align_rect_even(rect, info.physical_width, info.physical_height)?,
                info.physical_width,
                info.physical_height,
            )
        }
    };

    let stop_flag = Arc::new(AtomicBool::new(false));
    let cancel_flag = Arc::new(AtomicBool::new(false));
    let frame_count = Arc::new(AtomicU32::new(0));
    let elapsed_ms = Arc::new(AtomicU64::new(0));
    let (ready_tx, ready_rx) = mpsc::channel::<Result<(), VideoError>>();
    let (result_tx, result_rx) = mpsc::channel::<Result<RecordingOutcome, VideoError>>();

    let w_stop = Arc::clone(&stop_flag);
    let w_cancel = Arc::clone(&cancel_flag);
    let w_frames = Arc::clone(&frame_count);
    let w_elapsed = Arc::clone(&elapsed_ms);
    let out_path = options.output_path.clone();
    let max_secs = options.max_duration_secs.clamp(1, 3600);
    let include_cursor = options.include_cursor;
    let show_hud = options.show_hud;
    let encoder_pref = options.encoder;

    let join = thread::Builder::new()
        .name(String::from("copyr-vid-rec"))
        .spawn(move || {
            let _slot = slot_guard;
            run_recording_worker(
                resolved_output_name,
                region,
                output_w,
                output_h,
                out_path,
                fps,
                crf,
                max_secs,
                include_cursor,
                show_hud,
                encoder_pref,
                w_stop,
                w_cancel,
                w_frames,
                w_elapsed,
                ready_tx,
                result_tx,
            );
        })
        .map_err(|e| VideoError::Io(std::io::Error::other(e)))?;

    match ready_rx.recv() {
        Ok(Ok(())) => Ok(Some(RecordingSessionHandle {
            width: region.width,
            height: region.height,
            fps,
            output_path: options.output_path,
            stop_flag,
            cancel_flag,
            frame_count,
            elapsed_ms,
            result_rx,
            join: Some(join),
        })),
        Ok(Err(err)) => {
            let _ = join.join();
            Err(err)
        }
        Err(_) => {
            let _ = join.join();
            Err(VideoError::Wayland(String::from(
                "recording worker exited during startup",
            )))
        }
    }
}

/// Extract a cloneable [`RecordingController`] before moving `handle` to a watcher thread.
pub fn recording_controller(handle: &RecordingSessionHandle) -> RecordingController {
    RecordingController {
        width: handle.width,
        height: handle.height,
        fps: handle.fps,
        output_path: handle.output_path.clone(),
        stop_flag: Arc::clone(&handle.stop_flag),
        cancel_flag: Arc::clone(&handle.cancel_flag),
        frame_count: Arc::clone(&handle.frame_count),
        elapsed_ms: Arc::clone(&handle.elapsed_ms),
    }
}

/// Snapshot the live recording progress without blocking.
pub fn recording_status(handle: &RecordingSessionHandle) -> RecordingStatus {
    crate::control::controller_status(&recording_controller(handle))
}

/// Request a clean stop so the active recording finalizes and commits its `.mp4`.
pub fn stop_video_recording(handle: &RecordingSessionHandle) {
    handle.stop_flag.store(true, Ordering::Release);
}

/// Request immediate cancellation so the active recording discards all temp data.
pub fn cancel_video_recording(handle: &RecordingSessionHandle) {
    handle.cancel_flag.store(true, Ordering::Release);
    handle.stop_flag.store(true, Ordering::Release);
}

/// Wait for a recording session to finish (after stop, cancel, HUD click, or max duration).
pub fn wait_video_recording(
    mut handle: RecordingSessionHandle,
) -> Result<RecordingOutcome, VideoError> {
    let outcome = handle
        .result_rx
        .recv()
        .unwrap_or_else(|_| Err(VideoError::Wayland(String::from("recorder channel closed"))));
    if let Some(j) = handle.join.take() {
        let _ = j.join();
    }
    outcome
}

#[allow(clippy::too_many_arguments)]
fn run_recording_worker(
    output_name: Option<String>,
    region: PixelRect,
    output_w: u32,
    output_h: u32,
    output_path: PathBuf,
    fps: u32,
    crf: u32,
    max_secs: u64,
    include_cursor: bool,
    show_hud: bool,
    encoder_pref: crate::model::EncoderBackendKind,
    stop_flag: Arc<AtomicBool>,
    cancel_flag: Arc<AtomicBool>,
    frame_count: Arc<AtomicU32>,
    elapsed_ms: Arc<AtomicU64>,
    ready_tx: mpsc::Sender<Result<(), VideoError>>,
    result_tx: mpsc::Sender<Result<RecordingOutcome, VideoError>>,
) {
    let mut stream = match open_frame_stream(output_name.as_deref(), include_cursor) {
        Ok(s) => s,
        Err(err) => {
            let _ = ready_tx.send(Err(err));
            return;
        }
    };
    let raw_layout = preferred_raw_layout(
        stream_shm_format(&stream),
        detect_available_encoder(encoder_pref),
        stream.output_info.transform,
    );
    let mut encoder = match open_video_encoder_with_layout(
        &output_path,
        region.width,
        region.height,
        fps,
        crf,
        encoder_pref,
        raw_layout,
    ) {
        Ok(enc) => enc,
        Err(err) => {
            close_frame_stream(stream);
            let _ = ready_tx.send(Err(err));
            return;
        }
    };

    let started = Instant::now();
    let hud_done = Arc::new(AtomicBool::new(false));
    let (scale_x, scale_y) = effective_output_scale(output_w, output_h, &stream.output_info);
    let hud_join = if show_hud {
        choose_hud_anchor(region, output_w, output_h, scale_x, scale_y).and_then(|anchor| {
            spawn_recording_hud(
                stream.output_info.name.clone(),
                anchor,
                region.width,
                region.height,
                started,
                Arc::clone(&stop_flag),
                Arc::clone(&cancel_flag),
                Arc::clone(&hud_done),
            )
        })
    } else {
        None
    };

    let _ = ready_tx.send(Ok(()));

    let frame_period = Duration::from_nanos(1_000_000_000 / u64::from(fps.max(1)));
    let max_dur = Duration::from_secs(max_secs);
    let mut rgba_buf = Vec::new();
    let mut poster_png: Option<Vec<u8>> = None;
    let mut emitted = 0u32;
    let mut fatal_err: Option<VideoError> = None;

    while !stop_flag.load(Ordering::Acquire) {
        let now_elapsed = started.elapsed();
        elapsed_ms.store(now_elapsed.as_millis() as u64, Ordering::Relaxed);
        if now_elapsed >= max_dur {
            break;
        }

        let next_tick = frame_period.saturating_mul(emitted + 1);
        let grab_budget = if emitted == 0 {
            Duration::from_millis(250)
        } else {
            next_tick
                .saturating_sub(now_elapsed)
                .clamp(Duration::from_millis(5), frame_period)
        };

        let mut fresh_frame = false;
        match capture_next_region_frame_layout(
            &mut stream,
            region,
            &stop_flag,
            grab_budget,
            raw_layout,
            &mut rgba_buf,
        ) {
            Ok(FrameGrab::Captured) => {
                fresh_frame = true;
                if poster_png.is_none() {
                    let (pw, ph, mut small) =
                        downsample_poster_rgba(&rgba_buf, region.width, region.height, 320, 200);
                    normalize_poster_to_rgba(&mut small, raw_layout);
                    poster_png = Some(encode_rgba_to_png_fast(&small, pw, ph).unwrap_or_default());
                }
            }
            Ok(FrameGrab::Unchanged) => {}
            Ok(FrameGrab::Stopped) => break,
            Err(err) => {
                fatal_err = Some(err);
                break;
            }
        }

        if rgba_buf.is_empty() {
            continue;
        }
        let after_elapsed = started.elapsed();
        elapsed_ms.store(after_elapsed.as_millis() as u64, Ordering::Relaxed);
        let due = cfr_frames_due(after_elapsed.as_nanos(), emitted, fps);
        for slot in 0..due {
            let push_res = if slot == 0 && fresh_frame {
                push_encoder_rgba_frame(&mut encoder, &rgba_buf)
            } else {
                push_encoder_duplicate_frame(&mut encoder, &rgba_buf)
            };
            if let Err(err) = push_res {
                fatal_err = Some(err);
                break;
            }
            emitted = emitted.saturating_add(1);
            frame_count.store(emitted, Ordering::Relaxed);
        }
        if fatal_err.is_some() {
            break;
        }
        let next_target = frame_period.saturating_mul(emitted);
        let cur = started.elapsed();
        if next_target > cur && !stop_flag.load(Ordering::Acquire) {
            thread::sleep((next_target - cur).min(Duration::from_millis(12)));
        }
    }

    hud_done.store(true, Ordering::Release);
    if let Some(j) = hud_join {
        let _ = j.join();
    }
    close_frame_stream(stream);

    if cancel_flag.load(Ordering::Acquire) {
        abort_video_encoder(encoder);
        let _ = result_tx.send(Ok(RecordingOutcome::Cancelled));
        return;
    }
    if let Some(err) = fatal_err {
        abort_video_encoder(encoder);
        let _ = result_tx.send(Err(err));
        return;
    }

    let poster_png = poster_png.unwrap_or_default();

    let final_res = finish_video_encoder(encoder).map(|enc| {
        RecordingOutcome::Finished(RecordedVideo {
            file_path: enc.file_path,
            width: enc.width,
            height: enc.height,
            duration_ms: enc.duration_ms,
            frame_count: enc.frame_count,
            fps: enc.fps,
            byte_len: enc.byte_len,
            content_hash: enc.content_hash,
            poster_png,
            encoder_used: enc.backend_used,
        })
    });
    let _ = result_tx.send(final_res);
}
