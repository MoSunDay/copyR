//! Subprocess command builders (FFmpeg / GStreamer), plugin probing, and atomic MP4 commit helpers.

use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use std::thread::{self, JoinHandle};

use crate::model::{EncoderBackendKind, VideoError};
use crate::stream_damage::{ffmpeg_pixel_format, gstreamer_pixel_format, RawPixelLayout};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
static HAS_FFMPEG_X264: OnceLock<bool> = OnceLock::new();
static HAS_GST_X264: OnceLock<bool> = OnceLock::new();

/// Active child-process pipes for FFmpeg or GStreamer encoders.
pub(crate) struct SubprocessPipe {
    pub child: Child,
    pub stdin: Option<ChildStdin>,
    pub stderr_join: Option<JoinHandle<String>>,
}

/// Return true if `ffmpeg` is installed with `libx264` support (process-wide cached).
pub fn has_ffmpeg_libx264() -> bool {
    *HAS_FFMPEG_X264.get_or_init(|| {
        Command::new("ffmpeg")
            .args(["-hide_banner", "-encoders"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .output()
            .is_ok_and(|o| {
                o.status.success() && String::from_utf8_lossy(&o.stdout).contains("libx264")
            })
    })
}

/// Return true if `gst-launch-1.0` and all required H.264/MP4 plugins are installed (cached).
pub fn has_gstreamer_x264_mp4() -> bool {
    *HAS_GST_X264.get_or_init(|| {
        let required = [
            "fdsrc",
            "rawvideoparse",
            "videoconvert",
            "x264enc",
            "mp4mux",
        ];
        Command::new("gst-launch-1.0")
            .arg("--version")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
            && required.iter().all(|plugin| {
                Command::new("gst-inspect-1.0")
                    .arg(plugin)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .is_ok_and(|s| s.success())
            })
    })
}

pub(crate) fn spawn_ffmpeg_pipe(
    tmp_path: &Path,
    width: u32,
    height: u32,
    fps: u32,
    crf: u32,
    layout: RawPixelLayout,
) -> Result<SubprocessPipe, VideoError> {
    let mut cmd = Command::new("ffmpeg");
    cmd.args([
        "-y",
        "-loglevel",
        "error",
        "-f",
        "rawvideo",
        "-pixel_format",
        ffmpeg_pixel_format(layout),
        "-video_size",
        &format!("{width}x{height}"),
        "-framerate",
        &fps.to_string(),
        "-i",
        "pipe:0",
        "-c:v",
        "libx264",
        "-preset",
        "ultrafast",
        "-crf",
        &crf.to_string(),
        "-pix_fmt",
        "yuv420p",
        "-movflags",
        "+faststart",
        "-f",
        "mp4",
    ])
    .arg(tmp_path)
    .stdin(Stdio::piped())
    .stdout(Stdio::null())
    .stderr(Stdio::piped());

    spawn_pipe(cmd, "ffmpeg")
}

pub(crate) fn spawn_gstreamer_pipe(
    tmp_path: &Path,
    faststart_tmp: &Path,
    width: u32,
    height: u32,
    fps: u32,
    crf: u32,
    layout: RawPixelLayout,
) -> Result<SubprocessPipe, VideoError> {
    let fmt_arg = format!("format={}", gstreamer_pixel_format(layout));
    let mut cmd = Command::new("gst-launch-1.0");
    cmd.args([
        "-q",
        "fdsrc",
        "fd=0",
        "!",
        "rawvideoparse",
        &fmt_arg,
        &format!("width={width}"),
        &format!("height={height}"),
        &format!("framerate={fps}/1"),
        "!",
        "videoconvert",
        "!",
        "video/x-raw,format=I420",
        "!",
        "x264enc",
        "speed-preset=ultrafast",
        "tune=zerolatency",
        "pass=qual",
        &format!("quantizer={crf}"),
        "!",
        "video/x-h264,stream-format=avc,alignment=au",
        "!",
        "mp4mux",
        "faststart=true",
        &format!("faststart-file={}", faststart_tmp.display()),
        "!",
        "filesink",
        &format!("location={}", tmp_path.display()),
    ])
    .stdin(Stdio::piped())
    .stdout(Stdio::null())
    .stderr(Stdio::piped());

    spawn_pipe(cmd, "gstreamer")
}

pub(crate) fn build_temp_paths(
    output_path: &Path,
    backend: EncoderBackendKind,
) -> (PathBuf, Option<PathBuf>) {
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let parent = output_path.parent().unwrap_or_else(|| Path::new("."));
    let tmp_dir = if backend == EncoderBackendKind::Gstreamer && !is_gst_safe_path(parent) {
        std::env::temp_dir()
    } else {
        parent.to_path_buf()
    };
    let tmp_path = tmp_dir.join(format!(".copyr-rec-{pid}-{seq}.mp4.tmp"));
    let faststart_tmp = if backend == EncoderBackendKind::Gstreamer {
        Some(tmp_dir.join(format!(".copyr-rec-{pid}-{seq}.qtmux.tmp")))
    } else {
        None
    };
    (tmp_path, faststart_tmp)
}

pub(crate) fn atomic_commit_file(src_tmp: &Path, dest: &Path) -> Result<(), VideoError> {
    if fs::rename(src_tmp, dest).is_ok() {
        return Ok(());
    }
    let parent = dest.parent().unwrap_or_else(|| Path::new("."));
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let sibling = parent.join(format!(
        ".copyr-commit-{}-{seq}.mp4.tmp",
        std::process::id()
    ));
    let copy_res = (|| -> Result<(), VideoError> {
        fs::copy(src_tmp, &sibling)?;
        if let Ok(f) = File::open(&sibling) {
            let _ = f.sync_all();
        }
        fs::rename(&sibling, dest)?;
        Ok(())
    })();
    if copy_res.is_err() {
        let _ = fs::remove_file(&sibling);
    }
    let _ = fs::remove_file(src_tmp);
    copy_res
}

pub(crate) fn cleanup_temp_files(tmp_path: &Path, faststart_tmp: Option<&Path>) {
    let _ = fs::remove_file(tmp_path);
    if let Some(p) = faststart_tmp {
        let _ = fs::remove_file(p);
    }
}

fn spawn_pipe(mut cmd: Command, backend: &str) -> Result<SubprocessPipe, VideoError> {
    let mut child = cmd.spawn().map_err(|e| VideoError::Encoder {
        backend: backend.to_string(),
        message: format!("spawn failed: {e}"),
    })?;
    let stdin = child.stdin.take();
    let stderr_join = child.stderr.take().and_then(|mut err_pipe| {
        thread::Builder::new()
            .name(String::from("copyr-vid-stderr"))
            .spawn(move || {
                let mut buf = String::new();
                let _ = err_pipe.read_to_string(&mut buf);
                buf
            })
            .ok()
    });
    Ok(SubprocessPipe {
        child,
        stdin,
        stderr_join,
    })
}

fn is_gst_safe_path(path: &Path) -> bool {
    path.to_str().is_some_and(|s| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.'))
    })
}
