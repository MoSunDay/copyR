//! Pure data models, even-dimension alignment, output naming, and HUD placement for video capture.

use std::env;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use copyr_screenshot::{OutputInfo, OverlayOptions, PixelRect, ScreenshotError};
use thiserror::Error;

use crate::hud_render::{HUD_LOGICAL_HEIGHT, HUD_LOGICAL_MARGIN, HUD_LOGICAL_WIDTH};

/// Minimum aligned recording dimension (H.264 / YUV420p friendly).
pub const MIN_VIDEO_DIM_PX: u32 = 16;
/// Extra logical pixel padding around the HUD when testing overlap with the capture region.
const HUD_AVOIDANCE_PADDING_LOGICAL: u32 = 8;

/// Output-logical region rectangle (compatible with `slurp` / `grim -g "X,Y WxH"`, supports negative multi-monitor coords).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LogicalRegion {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// Interactive region selection vs fixed region vs full-output screen video recording.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VideoCaptureMode {
    Region(OverlayOptions),
    FixedRegion(LogicalRegion),
    FullScreen,
}

/// Requested H.264/MP4 encoding backend preference.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EncoderBackendKind {
    #[default]
    Auto,
    Ffmpeg,
    Gstreamer,
    Builtin,
}

/// Pure options governing a single video recording session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VideoRecordOptions {
    pub output_path: PathBuf,
    pub output_name: Option<String>,
    pub fps: u32,
    pub crf: u32,
    pub max_duration_secs: u64,
    pub include_cursor: bool,
    pub show_hud: bool,
    pub encoder: EncoderBackendKind,
}

/// Preferred corner anchor for the non-intrusive floating recording control bar HUD.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HudAnchor {
    TopRight,
    BottomRight,
    TopLeft,
    BottomLeft,
}

/// Live status snapshot of an active or idle video recording session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordingStatus {
    pub active: bool,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub elapsed_ms: u64,
    pub frame_count: u32,
    pub output_path: Option<PathBuf>,
}

/// Completed MP4 video clip ready to commit into copyR history and Wayland clipboard.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordedVideo {
    pub file_path: PathBuf,
    pub width: u32,
    pub height: u32,
    pub duration_ms: u64,
    pub frame_count: u32,
    pub fps: u32,
    pub byte_len: u64,
    pub content_hash: String,
    pub poster_png: Vec<u8>,
    pub encoder_used: EncoderBackendKind,
}

/// Unified error type for `copyr-video`.
#[derive(Debug, Error)]
pub enum VideoError {
    #[error("screen capture error: {0}")]
    Screenshot(#[from] ScreenshotError),
    #[error("a video recording session is already active")]
    AlreadyRecording,
    #[error("no active video recording session")]
    NotRecording,
    #[error("invalid video geometry: {0}")]
    InvalidGeometry(String),
    #[error("video encoder error ({backend}): {message}")]
    Encoder { backend: String, message: String },
    #[error("MP4 container error: {0}")]
    Mp4(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("Wayland error: {0}")]
    Wayland(String),
    #[error("no frames were captured before stop")]
    NoFramesCaptured,
}

/// Parse an encoder config string (`auto` | `ffmpeg` | `gstreamer` | `builtin`).
pub fn parse_encoder_backend(raw: &str) -> EncoderBackendKind {
    match raw.trim().to_ascii_lowercase().as_str() {
        "ffmpeg" => EncoderBackendKind::Ffmpeg,
        "gstreamer" | "gst" => EncoderBackendKind::Gstreamer,
        "builtin" | "rust" => EncoderBackendKind::Builtin,
        _ => EncoderBackendKind::Auto,
    }
}

/// Human-readable name for [`EncoderBackendKind`].
pub fn encoder_backend_label(kind: EncoderBackendKind) -> &'static str {
    match kind {
        EncoderBackendKind::Auto => "auto",
        EncoderBackendKind::Ffmpeg => "ffmpeg",
        EncoderBackendKind::Gstreamer => "gstreamer",
        EncoderBackendKind::Builtin => "builtin",
    }
}

/// Align a physical capture rectangle to even dimensions (`>= 16px`) clamped inside `frame_w × frame_h`.
pub fn align_rect_even(
    rect: PixelRect,
    frame_w: u32,
    frame_h: u32,
) -> Result<PixelRect, VideoError> {
    if frame_w < 2 || frame_h < 2 {
        return Err(VideoError::InvalidGeometry(format!(
            "output frame too small: {frame_w}x{frame_h}"
        )));
    }
    let max_w = frame_w & !1;
    let max_h = frame_h & !1;
    let min_w = MIN_VIDEO_DIM_PX.min(max_w);
    let min_h = MIN_VIDEO_DIM_PX.min(max_h);

    let x = rect.x.min(max_w.saturating_sub(min_w)) & !1;
    let y = rect.y.min(max_h.saturating_sub(min_h)) & !1;
    let avail_w = (max_w.saturating_sub(x)) & !1;
    let avail_h = (max_h.saturating_sub(y)) & !1;

    let raw_w = rect.width.clamp(min_w, avail_w);
    let raw_h = rect.height.clamp(min_h, avail_h);
    let width = (raw_w & !1).max(min_w).min(avail_w);
    let height = (raw_h & !1).max(min_h).min(avail_h);
    if width < 2 || height < 2 {
        return Err(VideoError::InvalidGeometry(format!(
            "aligned region too small: {width}x{height}"
        )));
    }
    Ok(PixelRect {
        x,
        y,
        width,
        height,
    })
}

/// Resolve the default output directory for recorded `.mp4` clips (`configured`, `$XDG_VIDEOS_DIR`, or `~/Videos`).
pub fn resolve_video_output_dir(configured_dir: &str) -> PathBuf {
    let trimmed = configured_dir.trim();
    if !trimmed.is_empty() {
        if let Some(rest) = trimmed.strip_prefix("~/") {
            if let Ok(home) = env::var("HOME") {
                return PathBuf::from(home).join(rest);
            }
        }
        return PathBuf::from(trimmed);
    }
    if let Ok(xdg) = env::var("XDG_VIDEOS_DIR") {
        let t = xdg.trim();
        if !t.is_empty() {
            return PathBuf::from(t);
        }
    }
    if let Ok(home) = env::var("HOME") {
        let t = home.trim();
        if !t.is_empty() {
            return PathBuf::from(t).join("Videos");
        }
    }
    env::temp_dir()
}

/// Build a timestamped `.mp4` destination path inside `dir` (e.g. `copyr-video-20261223-221501.mp4`).
pub fn default_video_output_path(dir: &Path) -> PathBuf {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as libc::time_t)
        .unwrap_or(0);
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: stack locals passed to thread-safe `localtime_r`.
    let ptr = unsafe { libc::localtime_r(&secs, &mut tm) };
    let stamp = if ptr.is_null() {
        format!("{secs}")
    } else {
        format!(
            "{:04}{:02}{:02}-{:02}{:02}{:02}",
            tm.tm_year + 1900,
            tm.tm_mon + 1,
            tm.tm_mday,
            tm.tm_hour,
            tm.tm_min,
            tm.tm_sec
        )
    };
    let candidate = dir.join(format!("copyr-video-{stamp}.mp4"));
    if !candidate.exists() {
        return candidate;
    }
    for n in 1..1000u32 {
        let alt = dir.join(format!("copyr-video-{stamp}-{n}.mp4"));
        if !alt.exists() {
            return alt;
        }
    }
    dir.join(format!("copyr-video-{stamp}-{}.mp4", std::process::id()))
}

/// Physical pixel footprint `(width, height)` reserved at a corner for the floating HUD.
pub fn hud_corner_footprint_px(scale_x: f64, scale_y: f64) -> (u32, u32) {
    let sx = if scale_x.is_finite() && scale_x > 0.0 {
        scale_x
    } else {
        1.0
    };
    let sy = if scale_y.is_finite() && scale_y > 0.0 {
        scale_y
    } else {
        1.0
    };
    let logical_w =
        f64::from(HUD_LOGICAL_WIDTH + HUD_LOGICAL_MARGIN + HUD_AVOIDANCE_PADDING_LOGICAL);
    let logical_h =
        f64::from(HUD_LOGICAL_HEIGHT + HUD_LOGICAL_MARGIN + HUD_AVOIDANCE_PADDING_LOGICAL);
    (
        (logical_w * sx).ceil() as u32,
        (logical_h * sy).ceil() as u32,
    )
}

/// Choose a HUD anchor corner strictly outside `region`, or `None` if every corner overlaps.
///
/// Never falls back to an overlapping corner so the floating HUD is never captured into the video.
pub fn choose_hud_anchor(
    region: PixelRect,
    frame_w: u32,
    frame_h: u32,
    scale_x: f64,
    scale_y: f64,
) -> Option<HudAnchor> {
    let (hud_w, hud_h) = hud_corner_footprint_px(scale_x, scale_y);
    if frame_w < hud_w || frame_h < hud_h {
        return None;
    }
    let candidates = [
        (HudAnchor::TopRight, frame_w - hud_w, 0),
        (HudAnchor::BottomRight, frame_w - hud_w, frame_h - hud_h),
        (HudAnchor::TopLeft, 0, 0),
        (HudAnchor::BottomLeft, 0, frame_h - hud_h),
    ];
    for (anchor, ax, ay) in candidates {
        let overlap_x =
            ax < region.x.saturating_add(region.width) && region.x < ax.saturating_add(hud_w);
        let overlap_y =
            ay < region.y.saturating_add(region.height) && region.y < ay.saturating_add(hud_h);
        if !(overlap_x && overlap_y) {
            return Some(anchor);
        }
    }
    None
}

/// Parse a region geometry string in either `slurp`/`grim` format (`"X,Y WxH"`) or CSV (`"X,Y,W,H"`).
pub fn parse_region_spec(raw: &str) -> Result<LogicalRegion, VideoError> {
    let s = raw.trim();
    let (x, y, width, height) = if let Some((pos, dims)) = s.split_once(char::is_whitespace) {
        let (xs, ys) = pos.trim().split_once(',').ok_or_else(|| {
            VideoError::InvalidGeometry(format!("invalid region '{raw}' (expected 'X,Y WxH')"))
        })?;
        let (ws, hs) = dims
            .trim()
            .split_once(['x', 'X'])
            .ok_or_else(|| VideoError::InvalidGeometry(format!("invalid size in '{raw}'")))?;
        (xs.trim(), ys.trim(), ws.trim(), hs.trim())
    } else {
        let parts: Vec<&str> = s.split(',').map(str::trim).collect();
        if parts.len() != 4 {
            return Err(VideoError::InvalidGeometry(format!(
                "invalid region '{raw}' (expected 'X,Y WxH' or 'X,Y,W,H')"
            )));
        }
        (parts[0], parts[1], parts[2], parts[3])
    };
    let parse_i = |val: &str| -> Result<i32, VideoError> {
        val.parse::<i32>()
            .map_err(|_| VideoError::InvalidGeometry(format!("invalid integer '{val}' in '{raw}'")))
    };
    let parse_u = |val: &str| -> Result<u32, VideoError> {
        val.parse::<u32>()
            .map_err(|_| VideoError::InvalidGeometry(format!("invalid integer '{val}' in '{raw}'")))
    };
    let reg = LogicalRegion {
        x: parse_i(x)?,
        y: parse_i(y)?,
        width: parse_u(width)?,
        height: parse_u(height)?,
    };
    if reg.width == 0 || reg.height == 0 {
        return Err(VideoError::InvalidGeometry(format!(
            "region width/height must be > 0: '{raw}'"
        )));
    }
    Ok(reg)
}

/// Convert a global/output-logical [`LogicalRegion`] into an even-aligned physical [`PixelRect`].
pub fn logical_region_to_physical(
    region: LogicalRegion,
    output: &OutputInfo,
) -> Result<PixelRect, VideoError> {
    let sx = if output.scale_x.is_finite() && output.scale_x > 0.0 {
        output.scale_x
    } else {
        1.0
    };
    let sy = if output.scale_y.is_finite() && output.scale_y > 0.0 {
        output.scale_y
    } else {
        1.0
    };
    let rel_x = region.x.saturating_sub(output.logical_x).max(0) as u32;
    let rel_y = region.y.saturating_sub(output.logical_y).max(0) as u32;
    let phys = PixelRect {
        x: (f64::from(rel_x) * sx).round() as u32,
        y: (f64::from(rel_y) * sy).round() as u32,
        width: (f64::from(region.width) * sx).round() as u32,
        height: (f64::from(region.height) * sy).round() as u32,
    };
    align_rect_even(phys, output.physical_width, output.physical_height)
}

/// Format milliseconds as `MM:SS` (e.g. `00:05`, `01:42`).
pub fn format_duration_mmss(duration_ms: u64) -> String {
    let total_secs = duration_ms / 1000;
    format!("{:02}:{:02}", total_secs / 60, total_secs % 60)
}

pub use crate::control::downsample_poster_rgba;
