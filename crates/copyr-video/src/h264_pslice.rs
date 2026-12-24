//! H.264 Constrained Baseline P-Slice delta encoder (`mb_skip_run` + `I_PCM` macroblocks).
//!
//! Unchanged 16x16 macroblocks emit zero pixels (`mb_skip_run`) and completely skip RGBA->I420
//! conversion; only changed macroblocks compute studio-swing BT.601 YUV and emit 384-byte `I_PCM`.

use crate::h264_builtin::{
    align_zero_bits, finish_rbsp, push_bit, push_bits, push_epb_slice, push_epb_slice_fast,
    push_se, push_ue, BitBuf,
};
use crate::model::VideoError;

/// Encode a P-slice NAL unit comparing `curr_rgba` against `prev_rgba` per 16x16 macroblock.
/// Returns `(nal_bytes, changed_mb_count)`. When `changed_mb_count == 0`, the caller may extend
/// the previous sample duration in O(1) instead of emitting a redundant P-slice.
pub fn encode_rgba_p_delta_nal(
    prev_rgba: &[u8],
    curr_rgba: &[u8],
    width: u32,
    height: u32,
    frame_num: u32,
) -> Result<(Vec<u8>, usize), VideoError> {
    let w = width as usize;
    let h = height as usize;
    if w < 2 || h < 2 || !w.is_multiple_of(2) || !h.is_multiple_of(2) {
        return Err(VideoError::InvalidGeometry(format!(
            "P-slice requires even dimensions >= 2x2, got {width}x{height}"
        )));
    }
    let expected = w.saturating_mul(h).saturating_mul(4);
    if prev_rgba.len() != expected || curr_rgba.len() != expected {
        return Err(VideoError::InvalidGeometry(format!(
            "expected {expected} RGBA bytes for {width}x{height}"
        )));
    }

    let mb_w = w.div_ceil(16);
    let mb_h = h.div_ceil(16);
    let row_bytes = w * 4;

    let mut bw = build_p_slice_header(frame_num);
    let mut out = Vec::with_capacity(1024);
    out.push(0x41); // nal_ref_idc = 2, nal_unit_type = 1 (coded slice of non-IDR picture)
    let mut zero_run = 0u8;

    let mut skip_run = 0u32;
    let mut changed_mbs = 0usize;
    let mut y_blk = [0u8; 256];
    let mut u_blk = [0u8; 64];
    let mut v_blk = [0u8; 64];

    for my in 0..mb_h {
        let y_base = my * 16;
        let rows_in_mb = (h - y_base).min(16);
        for mx in 0..mb_w {
            let x_base = mx * 16;
            let cols_in_mb = (w - x_base).min(16);
            let mb_row_bytes = cols_in_mb * 4;
            let x_byte = x_base * 4;

            let mut same = true;
            for dy in 0..rows_in_mb {
                let off = (y_base + dy) * row_bytes + x_byte;
                if prev_rgba[off..off + mb_row_bytes] != curr_rgba[off..off + mb_row_bytes] {
                    same = false;
                    break;
                }
            }
            if same {
                skip_run += 1;
                continue;
            }

            changed_mbs += 1;
            push_ue(&mut bw, skip_run);
            skip_run = 0;
            // In P-slice: mb_type = 5 + 25 = 30 selects I_PCM.
            push_ue(&mut bw, 30);
            align_zero_bits(&mut bw);
            push_epb_slice(&mut out, &mut zero_run, &bw.bytes);
            bw.bytes.clear();

            convert_mb_rgba_to_i420(
                curr_rgba, w, h, x_base, y_base, &mut y_blk, &mut u_blk, &mut v_blk,
            );
            push_epb_slice_fast(&mut out, &mut zero_run, &y_blk);
            push_epb_slice_fast(&mut out, &mut zero_run, &u_blk);
            push_epb_slice_fast(&mut out, &mut zero_run, &v_blk);
        }
    }

    if skip_run > 0 {
        push_ue(&mut bw, skip_run);
    }
    finish_rbsp(&mut bw);
    push_epb_slice(&mut out, &mut zero_run, &bw.bytes);
    Ok((out, changed_mbs))
}

fn build_p_slice_header(frame_num: u32) -> BitBuf {
    let mut bw = BitBuf::default();
    push_ue(&mut bw, 0); // first_mb_in_slice
    push_ue(&mut bw, 5); // slice_type = 5 (all-P)
    push_ue(&mut bw, 0); // pic_parameter_set_id
    push_bits(&mut bw, frame_num & 0x0F, 4); // frame_num (log2_max_frame_num_minus4 = 0)
    push_bit(&mut bw, 0); // num_ref_idx_active_override_flag = 0
    push_bit(&mut bw, 0); // ref_pic_list_modification_flag_l0 = 0
    push_bit(&mut bw, 0); // adaptive_ref_pic_marking_mode_flag = 0 (sliding window)
    push_se(&mut bw, 0); // slice_qp_delta = 0
    bw
}

#[allow(clippy::too_many_arguments)]
fn convert_mb_rgba_to_i420(
    rgba: &[u8],
    w: usize,
    h: usize,
    x_base: usize,
    y_base: usize,
    y_blk: &mut [u8; 256],
    u_blk: &mut [u8; 64],
    v_blk: &mut [u8; 64],
) {
    let row_bytes = w * 4;
    for cy in 0..8usize {
        let sy0 = (y_base + cy * 2).min(h - 1);
        let sy1 = (y_base + cy * 2 + 1).min(h - 1);
        let r0 = &rgba[sy0 * row_bytes..(sy0 + 1) * row_bytes];
        let r1 = &rgba[sy1 * row_bytes..(sy1 + 1) * row_bytes];
        let y_row0 = cy * 2 * 16;
        let y_row1 = (cy * 2 + 1) * 16;
        let uv_row = cy * 8;
        for cx in 0..8usize {
            let sx0 = (x_base + cx * 2).min(w - 1) * 4;
            let sx1 = (x_base + cx * 2 + 1).min(w - 1) * 4;
            let (r00, g00, b00) = (
                i32::from(r0[sx0]),
                i32::from(r0[sx0 + 1]),
                i32::from(r0[sx0 + 2]),
            );
            let (r01, g01, b01) = (
                i32::from(r0[sx1]),
                i32::from(r0[sx1 + 1]),
                i32::from(r0[sx1 + 2]),
            );
            let (r10, g10, b10) = (
                i32::from(r1[sx0]),
                i32::from(r1[sx0 + 1]),
                i32::from(r1[sx0 + 2]),
            );
            let (r11, g11, b11) = (
                i32::from(r1[sx1]),
                i32::from(r1[sx1 + 1]),
                i32::from(r1[sx1 + 2]),
            );

            y_blk[y_row0 + cx * 2] =
                (((66 * r00 + 129 * g00 + 25 * b00 + 128) >> 8) + 16).clamp(16, 235) as u8;
            y_blk[y_row0 + cx * 2 + 1] =
                (((66 * r01 + 129 * g01 + 25 * b01 + 128) >> 8) + 16).clamp(16, 235) as u8;
            y_blk[y_row1 + cx * 2] =
                (((66 * r10 + 129 * g10 + 25 * b10 + 128) >> 8) + 16).clamp(16, 235) as u8;
            y_blk[y_row1 + cx * 2 + 1] =
                (((66 * r11 + 129 * g11 + 25 * b11 + 128) >> 8) + 16).clamp(16, 235) as u8;

            let r = (r00 + r01 + r10 + r11 + 2) >> 2;
            let g = (g00 + g01 + g10 + g11 + 2) >> 2;
            let b = (b00 + b01 + b10 + b11 + 2) >> 2;
            u_blk[uv_row + cx] =
                (((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128).clamp(16, 240) as u8;
            v_blk[uv_row + cx] =
                (((112 * r - 94 * g - 18 * b + 128) >> 8) + 128).clamp(16, 240) as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs::{self, File};
    use std::io::BufReader;
    use std::process::{Command, Stdio};

    use copyr_core::hash_video_mp4_reader;

    use crate::encoder::{finish_video_encoder, open_video_encoder, push_encoder_rgba_frame};
    use crate::model::EncoderBackendKind;

    #[test]
    fn builtin_pslice_delta_encodes_compacts_hashes_and_decodes_cleanly() {
        let dir = std::env::temp_dir().join(format!("copyr-pslice-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir");
        let out_path = dir.join("pslice.mp4");

        let (w, h) = (320u32, 240u32);
        let mut frame = vec![0u8; (w * h * 4) as usize];
        for (idx, px) in frame.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let x = (idx % w as usize) as u8;
            let y = (idx / w as usize) as u8;
            *px = [x, y, 0x60, 0xFF];
        }

        let mut enc = open_video_encoder(&out_path, w, h, 30, 23, EncoderBackendKind::Builtin)
            .expect("open builtin");
        // Push 22 frames with a small moving 16x16 cursor box (exercises frame_num wraparound > 15).
        for step in 0..22u32 {
            let mut cur = frame.clone();
            let bx = ((step * 8) % (w - 16)) as usize;
            let by = 32usize;
            for dy in 0..16 {
                for dx in 0..16 {
                    let off = ((by + dy) * w as usize + (bx + dx)) * 4;
                    cur[off] = 240;
                    cur[off + 1] = 40;
                    cur[off + 2] = 20;
                    cur[off + 3] = 255;
                }
            }
            push_encoder_rgba_frame(&mut enc, &cur).expect("push");
            frame = cur;
        }
        let res = finish_video_encoder(enc).expect("finish");
        assert_eq!(res.frame_count, 22);
        assert!(res.probe.has_avcc && res.probe.faststart);
        // 22 uncompressed 320x240 I_PCM frames would be ~2.53 MB; P-slice delta should be < 260 KiB.
        assert!(
            res.byte_len < 260 * 1024,
            "expected compact P-slice MP4, got {} bytes",
            res.byte_len
        );
        // Verify streaming inline hash matches full disk reader hash.
        let disk_hash =
            hash_video_mp4_reader(&mut BufReader::new(File::open(&out_path).unwrap())).unwrap();
        assert_eq!(res.content_hash, disk_hash);

        // Verify real H.264 decoder accepts the P-slice bitstream with zero errors.
        if Command::new("gst-launch-1.0")
            .arg("--version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
        {
            let status = Command::new("gst-launch-1.0")
                .args([
                    "-q",
                    "filesrc",
                    &format!("location={}", out_path.display()),
                    "!",
                    "qtdemux",
                    "!",
                    "avdec_h264",
                    "!",
                    "fakesink",
                ])
                .status()
                .expect("run gst");
            assert!(status.success(), "avdec_h264 failed to decode P-slice MP4");
        }
        let _ = fs::remove_dir_all(&dir);
    }
}
