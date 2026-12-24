//! Pure Wayland continuous screen video capture, floating HUD, and MP4 encoding.

pub mod control;
pub mod encoder;
pub mod encoder_proc;
pub mod h264_builtin;
pub mod h264_pslice;
pub mod hud;
pub mod hud_render;
pub mod hud_template;
pub mod model;
pub mod mp4_mux;
pub mod mp4_probe;
pub mod recorder;
pub mod stream_capture;
pub mod stream_crop;
pub mod stream_damage;
pub mod stream_dispatch;
mod stream_ext;
mod stream_state;

#[cfg(test)]
mod tests;

pub const CRATE_NAME: &str = "copyr-video";

pub use control::{cancel_controller, controller_status, stop_controller, RecordingController};
pub use encoder::{
    abort_video_encoder, detect_available_encoder, finish_video_encoder, open_video_encoder,
    open_video_encoder_with_layout, push_encoder_duplicate_frame, push_encoder_rgba_frame,
    EncodedMp4Result, VideoEncoderSession,
};
pub use encoder_proc::{has_ffmpeg_libx264, has_gstreamer_x264_mp4};
pub use h264_builtin::{build_pps_nal, build_sps_nal, encode_i420_idr_nal, rgba_to_i420};
pub use h264_pslice::encode_rgba_p_delta_nal;
pub use hud::spawn_recording_hud;
pub use hud_render::{
    hit_test_hud, render_hud_rgba, write_hud_argb8888, HudHitAction, HUD_BUFFER_SCALE,
    HUD_LOGICAL_HEIGHT, HUD_LOGICAL_MARGIN, HUD_LOGICAL_WIDTH,
};
pub use hud_template::{
    build_hud_template, hud_dynamic_damage_rect, render_hud_tick_argb8888, HudTemplate,
};
pub use model::{
    align_rect_even, choose_hud_anchor, default_video_output_path, encoder_backend_label,
    format_duration_mmss, hud_corner_footprint_px, logical_region_to_physical,
    parse_encoder_backend, parse_region_spec, resolve_video_output_dir, EncoderBackendKind,
    HudAnchor, LogicalRegion, RecordedVideo, RecordingStatus, VideoCaptureMode, VideoError,
    VideoRecordOptions, MIN_VIDEO_DIM_PX,
};
pub use mp4_mux::{
    mux_h264_to_mp4, mux_h264_to_mp4_writer, mux_h264_to_mp4_writer_hashed, H264Sample,
};
pub use mp4_probe::{inspect_mp4_bytes, inspect_mp4_file, Mp4Probe};
pub use recorder::{
    cancel_video_recording, cfr_frames_due, recording_controller, recording_status,
    start_video_recording, stop_video_recording, try_acquire_recording_slot, wait_video_recording,
    RecordingOutcome, RecordingSessionHandle,
};
pub use stream_capture::{
    capture_next_region_frame, capture_next_region_frame_layout, close_frame_stream,
    open_frame_stream, open_frame_stream_for_region, stream_shm_format, FrameGrab,
    WaylandFrameStream,
};
pub use stream_crop::{copy_shm_region_to_rgba, copy_shm_region_to_rgba_checked};
pub use stream_damage::{
    copy_shm_region_damage_checked, copy_shm_region_layout_checked, find_output_containing_region,
    normalize_poster_to_rgba, preferred_raw_layout, RawPixelLayout,
};
