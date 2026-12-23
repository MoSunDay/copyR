//! Pluggable streaming H.264/MP4 encoder (FFmpeg libx264 / GStreamer x264enc / Pure-Rust Builtin).

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use copyr_core::hash_video_mp4;

use crate::encoder_proc::{
    atomic_commit_file, build_temp_paths, cleanup_temp_files, has_ffmpeg_libx264,
    has_gstreamer_x264_mp4, spawn_ffmpeg_pipe, spawn_gstreamer_pipe, write_file_synced,
    SubprocessPipe,
};
use crate::h264_builtin::{build_pps_nal, build_sps_nal, encode_i420_idr_nal, rgba_to_i420};
use crate::model::{encoder_backend_label, EncoderBackendKind, VideoError};
use crate::mp4_mux::{mux_h264_to_mp4, H264Sample};
use crate::mp4_probe::{inspect_mp4_file, Mp4Probe};

/// Completed, verified MP4 output produced by [`finish_video_encoder`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EncodedMp4Result {
    pub file_path: PathBuf,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub frame_count: u32,
    pub duration_ms: u64,
    pub byte_len: u64,
    pub content_hash: String,
    pub backend_used: EncoderBackendKind,
    pub probe: Mp4Probe,
}

/// Active streaming video encoder session (drive with `push_encoder_rgba_frame` and `finish`/`abort`).
pub struct VideoEncoderSession {
    output_path: PathBuf,
    tmp_path: PathBuf,
    faststart_tmp: Option<PathBuf>,
    width: u32,
    height: u32,
    fps: u32,
    frame_count: u32,
    backend_used: EncoderBackendKind,
    driver: EncoderDriver,
}

enum EncoderDriver {
    Subprocess(SubprocessPipe),
    Builtin {
        sps: Vec<u8>,
        pps: Vec<u8>,
        samples: Vec<H264Sample>,
    },
}

/// Probe host capabilities and select the active [`EncoderBackendKind`].
pub fn detect_available_encoder(preferred: EncoderBackendKind) -> EncoderBackendKind {
    match preferred {
        EncoderBackendKind::Builtin => EncoderBackendKind::Builtin,
        EncoderBackendKind::Ffmpeg => EncoderBackendKind::Ffmpeg,
        EncoderBackendKind::Gstreamer => EncoderBackendKind::Gstreamer,
        EncoderBackendKind::Auto => {
            if has_ffmpeg_libx264() {
                EncoderBackendKind::Ffmpeg
            } else if has_gstreamer_x264_mp4() {
                EncoderBackendKind::Gstreamer
            } else {
                EncoderBackendKind::Builtin
            }
        }
    }
}

/// Open a streaming MP4 encoder writing to a temporary file and atomically committing to `output_path`.
pub fn open_video_encoder(
    output_path: &Path,
    width: u32,
    height: u32,
    fps: u32,
    crf: u32,
    preferred: EncoderBackendKind,
) -> Result<VideoEncoderSession, VideoError> {
    if width < 2 || height < 2 || !width.is_multiple_of(2) || !height.is_multiple_of(2) {
        return Err(VideoError::InvalidGeometry(format!(
            "MP4 encoder requires even dimensions >= 2x2, got {width}x{height}"
        )));
    }
    let fps = fps.clamp(1, 120);
    let crf = crf.clamp(14, 35);
    if let Some(parent) = output_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }

    let backend_used = detect_available_encoder(preferred);
    let (tmp_path, faststart_tmp) = build_temp_paths(output_path, backend_used);

    let driver = match backend_used {
        EncoderBackendKind::Ffmpeg => {
            EncoderDriver::Subprocess(spawn_ffmpeg_pipe(&tmp_path, width, height, fps, crf)?)
        }
        EncoderBackendKind::Gstreamer => {
            let fs_path = faststart_tmp
                .as_ref()
                .expect("gstreamer always allocates faststart tmp");
            EncoderDriver::Subprocess(spawn_gstreamer_pipe(
                &tmp_path, fs_path, width, height, fps, crf,
            )?)
        }
        EncoderBackendKind::Builtin | EncoderBackendKind::Auto => EncoderDriver::Builtin {
            sps: build_sps_nal(width, height)?,
            pps: build_pps_nal(),
            samples: Vec::new(),
        },
    };

    Ok(VideoEncoderSession {
        output_path: output_path.to_path_buf(),
        tmp_path,
        faststart_tmp,
        width,
        height,
        fps,
        frame_count: 0,
        backend_used,
        driver,
    })
}

/// Push one tightly packed `RGBA8` frame (`width * height * 4` bytes) into the active encoder.
pub fn push_encoder_rgba_frame(
    session: &mut VideoEncoderSession,
    rgba: &[u8],
) -> Result<(), VideoError> {
    let expected = (session.width as usize) * (session.height as usize) * 4;
    if rgba.len() != expected {
        return Err(VideoError::InvalidGeometry(format!(
            "expected {expected} RGBA bytes for {}x{}, got {}",
            session.width,
            session.height,
            rgba.len()
        )));
    }

    match &mut session.driver {
        EncoderDriver::Subprocess(proc) => {
            let Some(pipe) = proc.stdin.as_mut() else {
                return Err(VideoError::Encoder {
                    backend: encoder_backend_label(session.backend_used).to_string(),
                    message: String::from("encoder stdin already closed"),
                });
            };
            pipe.write_all(rgba).map_err(|e| VideoError::Encoder {
                backend: encoder_backend_label(session.backend_used).to_string(),
                message: format!("write frame failed: {e}"),
            })?;
        }
        EncoderDriver::Builtin { samples, .. } => {
            let i420 = rgba_to_i420(rgba, session.width, session.height)?;
            let idr =
                encode_i420_idr_nal(&i420, session.width, session.height, session.frame_count)?;
            let ticks = (1000 / session.fps).max(1);
            samples.push(H264Sample {
                nal_units: vec![idr],
                duration_ticks: ticks,
                is_keyframe: true,
            });
        }
    }
    session.frame_count = session.frame_count.saturating_add(1);
    Ok(())
}

/// Finalize the MP4 stream, structurally verify it via `inspect_mp4_file`, and atomically commit.
pub fn finish_video_encoder(
    mut session: VideoEncoderSession,
) -> Result<EncodedMp4Result, VideoError> {
    if session.frame_count == 0 {
        abort_video_encoder(session);
        return Err(VideoError::NoFramesCaptured);
    }

    let backend_name = encoder_backend_label(session.backend_used).to_string();
    match &mut session.driver {
        EncoderDriver::Subprocess(proc) => {
            drop(proc.stdin.take());
            let status = proc.child.wait().map_err(|e| VideoError::Encoder {
                backend: backend_name.clone(),
                message: format!("wait failed: {e}"),
            })?;
            let stderr_text = proc
                .stderr_join
                .take()
                .and_then(|j| j.join().ok())
                .unwrap_or_default();
            if !status.success() {
                cleanup_temp_files(&session.tmp_path, session.faststart_tmp.as_deref());
                return Err(VideoError::Encoder {
                    backend: backend_name,
                    message: format!(
                        "exited with {status}{}",
                        if stderr_text.trim().is_empty() {
                            String::new()
                        } else {
                            format!(": {}", stderr_text.trim())
                        }
                    ),
                });
            }
        }
        EncoderDriver::Builtin { sps, pps, samples } => {
            let mp4 = mux_h264_to_mp4(session.width, session.height, 1000, sps, pps, samples)?;
            write_file_synced(&session.tmp_path, &mp4)?;
        }
    }

    if let Some(fs_tmp) = session.faststart_tmp.as_deref() {
        let _ = fs::remove_file(fs_tmp);
    }

    let probe = match inspect_mp4_file(&session.tmp_path) {
        Ok(p) => p,
        Err(err) => {
            let _ = fs::remove_file(&session.tmp_path);
            return Err(err);
        }
    };
    let mp4_bytes = fs::read(&session.tmp_path)?;
    let content_hash = hash_video_mp4(&mp4_bytes);
    let byte_len = mp4_bytes.len() as u64;

    if let Err(err) = atomic_commit_file(&session.tmp_path, &session.output_path) {
        let _ = fs::remove_file(&session.tmp_path);
        return Err(err);
    }

    let duration_ms = if probe.duration_ms > 0 {
        probe.duration_ms
    } else {
        u64::from(session.frame_count) * 1000 / u64::from(session.fps.max(1))
    };

    Ok(EncodedMp4Result {
        file_path: session.output_path,
        width: session.width,
        height: session.height,
        fps: session.fps,
        frame_count: session.frame_count,
        duration_ms,
        byte_len,
        content_hash,
        backend_used: session.backend_used,
        probe,
    })
}

/// Immediately abort encoding, reap any child process, and remove all temporary files.
pub fn abort_video_encoder(mut session: VideoEncoderSession) {
    if let EncoderDriver::Subprocess(proc) = &mut session.driver {
        drop(proc.stdin.take());
        let _ = proc.child.kill();
        let _ = proc.child.wait();
        if let Some(j) = proc.stderr_join.take() {
            let _ = j.join();
        }
    }
    cleanup_temp_files(&session.tmp_path, session.faststart_tmp.as_deref());
}
