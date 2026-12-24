//! Pure-Rust H.264 Constrained Baseline (`I_PCM`) encoder for zero-dependency MP4 fallback.

use crate::model::VideoError;

/// Convert tightly packed `RGBA8` (`width * height * 4`) to planar `I420` (BT.601 studio swing).
pub fn rgba_to_i420(rgba: &[u8], width: u32, height: u32) -> Result<Vec<u8>, VideoError> {
    let w = width as usize;
    let h = height as usize;
    if w < 2 || h < 2 || !w.is_multiple_of(2) || !h.is_multiple_of(2) {
        return Err(VideoError::InvalidGeometry(format!(
            "I420 requires even dimensions >= 2x2, got {width}x{height}"
        )));
    }
    let expected = w.saturating_mul(h).saturating_mul(4);
    if rgba.len() != expected {
        return Err(VideoError::InvalidGeometry(format!(
            "expected {expected} RGBA bytes for {width}x{height}, got {}",
            rgba.len()
        )));
    }

    let y_len = w * h;
    let cw = w / 2;
    let ch = h / 2;
    let uv_len = cw * ch;
    let mut out = vec![0u8; y_len + uv_len * 2];
    let (y_plane, uv_planes) = out.split_at_mut(y_len);
    let (u_plane, v_plane) = uv_planes.split_at_mut(uv_len);
    let row_bytes = w * 4;

    // Fused single-pass 2x2 RGBA->I420: computes 4 Y samples + averaged U/V in one memory read.
    for cy in 0..ch {
        let sy = cy * 2;
        let r0_rgba = &rgba[sy * row_bytes..(sy + 1) * row_bytes];
        let r1_rgba = &rgba[(sy + 1) * row_bytes..(sy + 2) * row_bytes];
        let (r0_y, r1_y) = y_plane[sy * w..(sy + 2) * w].split_at_mut(w);
        let u_row = &mut u_plane[cy * cw..(cy + 1) * cw];
        let v_row = &mut v_plane[cy * cw..(cy + 1) * cw];

        for cx in 0..cw {
            let sx = cx * 2;
            let o0 = sx * 4;
            let o1 = o0 + 4;
            let (r00, g00, b00) = (
                i32::from(r0_rgba[o0]),
                i32::from(r0_rgba[o0 + 1]),
                i32::from(r0_rgba[o0 + 2]),
            );
            let (r01, g01, b01) = (
                i32::from(r0_rgba[o1]),
                i32::from(r0_rgba[o1 + 1]),
                i32::from(r0_rgba[o1 + 2]),
            );
            let (r10, g10, b10) = (
                i32::from(r1_rgba[o0]),
                i32::from(r1_rgba[o0 + 1]),
                i32::from(r1_rgba[o0 + 2]),
            );
            let (r11, g11, b11) = (
                i32::from(r1_rgba[o1]),
                i32::from(r1_rgba[o1 + 1]),
                i32::from(r1_rgba[o1 + 2]),
            );

            r0_y[sx] = (((66 * r00 + 129 * g00 + 25 * b00 + 128) >> 8) + 16).clamp(16, 235) as u8;
            r0_y[sx + 1] =
                (((66 * r01 + 129 * g01 + 25 * b01 + 128) >> 8) + 16).clamp(16, 235) as u8;
            r1_y[sx] = (((66 * r10 + 129 * g10 + 25 * b10 + 128) >> 8) + 16).clamp(16, 235) as u8;
            r1_y[sx + 1] =
                (((66 * r11 + 129 * g11 + 25 * b11 + 128) >> 8) + 16).clamp(16, 235) as u8;

            let r = (r00 + r01 + r10 + r11 + 2) >> 2;
            let g = (g00 + g01 + g10 + g11 + 2) >> 2;
            let b = (b00 + b01 + b10 + b11 + 2) >> 2;
            u_row[cx] = (((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128).clamp(16, 240) as u8;
            v_row[cx] = (((112 * r - 94 * g - 18 * b + 128) >> 8) + 128).clamp(16, 240) as u8;
        }
    }

    Ok(out)
}

/// Build an H.264 Constrained Baseline SPS NAL unit (without Annex-B start code).
pub fn build_sps_nal(width: u32, height: u32) -> Result<Vec<u8>, VideoError> {
    if width < 2 || height < 2 || !width.is_multiple_of(2) || !height.is_multiple_of(2) {
        return Err(VideoError::InvalidGeometry(format!(
            "SPS requires even dimensions >= 2x2, got {width}x{height}"
        )));
    }
    let mb_w = width.div_ceil(16);
    let mb_h = height.div_ceil(16);
    let crop_right = (mb_w * 16 - width) / 2;
    let crop_bottom = (mb_h * 16 - height) / 2;

    let mut bw = BitBuf::default();
    push_bits(&mut bw, 66, 8); // profile_idc = Baseline (66)
    push_bits(&mut bw, 0xC0, 8); // constraint_set0_flag=1, constraint_set1_flag=1
    push_bits(&mut bw, 51, 8); // level_idc = 5.1
    push_ue(&mut bw, 0); // seq_parameter_set_id
    push_ue(&mut bw, 0); // log2_max_frame_num_minus4 (frame_num = 4 bits)
    push_ue(&mut bw, 2); // pic_order_cnt_type = 2
    push_ue(&mut bw, 1); // max_num_ref_frames = 1 (supports IDR + P-slice macroblock skip)
    push_bit(&mut bw, 0); // gaps_in_frame_num_value_allowed_flag
    push_ue(&mut bw, mb_w - 1); // pic_width_in_mbs_minus1
    push_ue(&mut bw, mb_h - 1); // pic_height_in_map_units_minus1
    push_bit(&mut bw, 1); // frame_mbs_only_flag = 1
    push_bit(&mut bw, 0); // direct_8x8_inference_flag
    if crop_right > 0 || crop_bottom > 0 {
        push_bit(&mut bw, 1); // frame_cropping_flag
        push_ue(&mut bw, 0); // left
        push_ue(&mut bw, crop_right);
        push_ue(&mut bw, 0); // top
        push_ue(&mut bw, crop_bottom);
    } else {
        push_bit(&mut bw, 0);
    }
    push_bit(&mut bw, 0); // vui_parameters_present_flag
    finish_rbsp(&mut bw);

    Ok(wrap_nal_with_epb(0x67, &bw.bytes))
}

/// Build an H.264 Constrained Baseline PPS NAL unit (without Annex-B start code).
pub fn build_pps_nal() -> Vec<u8> {
    let mut bw = BitBuf::default();
    push_ue(&mut bw, 0); // pic_parameter_set_id
    push_ue(&mut bw, 0); // seq_parameter_set_id
    push_bit(&mut bw, 0); // entropy_coding_mode_flag = CAVLC
    push_bit(&mut bw, 0); // bottom_field_pic_order_in_frame_present_flag
    push_ue(&mut bw, 0); // num_slice_groups_minus1
    push_ue(&mut bw, 0); // num_ref_idx_l0_default_active_minus1
    push_ue(&mut bw, 0); // num_ref_idx_l1_default_active_minus1
    push_bit(&mut bw, 0); // weighted_pred_flag
    push_bits(&mut bw, 0, 2); // weighted_bipred_idc
    push_se(&mut bw, 0); // pic_init_qp_minus26
    push_se(&mut bw, 0); // pic_init_qs_minus26
    push_se(&mut bw, 0); // chroma_qp_index_offset
    push_bit(&mut bw, 0); // deblocking_filter_control_present_flag
    push_bit(&mut bw, 0); // constrained_intra_pred_flag
    push_bit(&mut bw, 0); // redundant_pic_cnt_present_flag
    finish_rbsp(&mut bw);

    wrap_nal_with_epb(0x68, &bw.bytes)
}

/// Encode a single planar `I420` frame into a valid H.264 IDR slice NAL (`I_PCM` macroblocks).
pub fn encode_i420_idr_nal(
    i420: &[u8],
    width: u32,
    height: u32,
    idr_pic_id: u32,
) -> Result<Vec<u8>, VideoError> {
    let w = width as usize;
    let h = height as usize;
    let y_len = w * h;
    let cw = w / 2;
    let ch = h / 2;
    let uv_len = cw * ch;
    if i420.len() != y_len + uv_len * 2 {
        return Err(VideoError::InvalidGeometry(format!(
            "unexpected I420 buffer size {} for {width}x{height}",
            i420.len()
        )));
    }
    let y_plane = &i420[..y_len];
    let u_plane = &i420[y_len..y_len + uv_len];
    let v_plane = &i420[y_len + uv_len..];

    let mb_w = w.div_ceil(16);
    let mb_h = h.div_ceil(16);
    // Stream directly into a single NAL Vec with inline EPB (eliminates 2nd full-frame allocation).
    let mut hdr = BitBuf::default();
    push_ue(&mut hdr, 0); // first_mb_in_slice
    push_ue(&mut hdr, 7); // slice_type = 7 (all-I)
    push_ue(&mut hdr, 0); // pic_parameter_set_id
    push_bits(&mut hdr, 0, 4); // frame_num (4 bits, always 0 for IDR)
    push_ue(&mut hdr, idr_pic_id & 0xFFFF); // idr_pic_id
    push_bit(&mut hdr, 0); // no_output_of_prior_pics_flag
    push_bit(&mut hdr, 0); // long_term_reference_flag
    push_se(&mut hdr, 0); // slice_qp_delta
    push_ue(&mut hdr, 25); // first macroblock mb_type = I_PCM (25)
    align_zero_bits(&mut hdr);

    let mut out = Vec::with_capacity(mb_w * mb_h * 386 + 64);
    out.push(0x65);
    let mut zero_run = 0u8;
    push_epb_slice(&mut out, &mut zero_run, &hdr.bytes);

    let mut first_mb = true;
    for my in 0..mb_h {
        let y_base = my * 16;
        let c_y_base = my * 8;
        for mx in 0..mb_w {
            if first_mb {
                first_mb = false;
            } else {
                // Byte-aligned ue(25) + 7 zero align bits is always exact constant [0x0D, 0x00].
                push_epb_byte(&mut out, &mut zero_run, 0x0D);
                push_epb_byte(&mut out, &mut zero_run, 0x00);
            }

            let x_base = mx * 16;
            let full_x = x_base + 16 <= w;
            for dy in 0..16 {
                let sy = (y_base + dy).min(h - 1);
                let row = &y_plane[sy * w..(sy + 1) * w];
                if full_x {
                    push_epb_slice_fast(&mut out, &mut zero_run, &row[x_base..x_base + 16]);
                } else {
                    for dx in 0..16 {
                        push_epb_byte(&mut out, &mut zero_run, row[(x_base + dx).min(w - 1)]);
                    }
                }
            }
            let cx_base = mx * 8;
            let full_cx = cx_base + 8 <= cw;
            for dy in 0..8 {
                let sy = (c_y_base + dy).min(ch - 1);
                let row = &u_plane[sy * cw..(sy + 1) * cw];
                if full_cx {
                    push_epb_slice_fast(&mut out, &mut zero_run, &row[cx_base..cx_base + 8]);
                } else {
                    for dx in 0..8 {
                        push_epb_byte(&mut out, &mut zero_run, row[(cx_base + dx).min(cw - 1)]);
                    }
                }
            }
            for dy in 0..8 {
                let sy = (c_y_base + dy).min(ch - 1);
                let row = &v_plane[sy * cw..(sy + 1) * cw];
                if full_cx {
                    push_epb_slice_fast(&mut out, &mut zero_run, &row[cx_base..cx_base + 8]);
                } else {
                    for dx in 0..8 {
                        push_epb_byte(&mut out, &mut zero_run, row[(cx_base + dx).min(cw - 1)]);
                    }
                }
            }
        }
    }

    // RBSP trailing bits on byte boundary is always 0x80.
    push_epb_byte(&mut out, &mut zero_run, 0x80);
    Ok(out)
}

#[derive(Default)]
pub(crate) struct BitBuf {
    pub(crate) bytes: Vec<u8>,
    pub(crate) cur: u8,
    pub(crate) bits: u8,
}

pub(crate) fn push_bit(buf: &mut BitBuf, bit: u32) {
    buf.cur = (buf.cur << 1) | ((bit & 1) as u8);
    buf.bits += 1;
    if buf.bits == 8 {
        buf.bytes.push(buf.cur);
        buf.cur = 0;
        buf.bits = 0;
    }
}

pub(crate) fn push_bits(buf: &mut BitBuf, val: u32, count: u8) {
    for shift in (0..count).rev() {
        push_bit(buf, (val >> shift) & 1);
    }
}

pub(crate) fn push_ue(buf: &mut BitBuf, val: u32) {
    let code_num = val + 1;
    let bit_len = 32 - code_num.leading_zeros() as u8;
    let leading_zeros = bit_len - 1;
    for _ in 0..leading_zeros {
        push_bit(buf, 0);
    }
    push_bits(buf, code_num, bit_len);
}

pub(crate) fn push_se(buf: &mut BitBuf, val: i32) {
    let mapped = if val <= 0 {
        ((-val) as u32) * 2
    } else {
        (val as u32) * 2 - 1
    };
    push_ue(buf, mapped);
}

pub(crate) fn align_zero_bits(buf: &mut BitBuf) {
    if buf.bits > 0 {
        let shift = 8 - buf.bits;
        buf.bytes.push(buf.cur << shift);
        buf.cur = 0;
        buf.bits = 0;
    }
}

pub(crate) fn finish_rbsp(buf: &mut BitBuf) {
    push_bit(buf, 1);
    align_zero_bits(buf);
}

#[inline]
pub(crate) fn push_epb_byte(out: &mut Vec<u8>, zero_run: &mut u8, b: u8) {
    if *zero_run == 2 && b <= 0x03 {
        out.push(0x03);
        *zero_run = 0;
    }
    out.push(b);
    *zero_run = if b == 0x00 { (*zero_run + 1).min(2) } else { 0 };
}

pub(crate) fn push_epb_slice(out: &mut Vec<u8>, zero_run: &mut u8, bytes: &[u8]) {
    for &b in bytes {
        push_epb_byte(out, zero_run, b);
    }
}

#[inline]
pub(crate) fn push_epb_slice_fast(out: &mut Vec<u8>, zero_run: &mut u8, bytes: &[u8]) {
    // Studio-swing Y/U/V samples are in 16..=240 (never <= 3), so bulk memcpy is EPB-safe.
    if bytes.iter().all(|&b| b > 0x03) {
        out.extend_from_slice(bytes);
        *zero_run = 0;
    } else {
        push_epb_slice(out, zero_run, bytes);
    }
}

/// Prefix NAL header and insert H.264 emulation-prevention bytes (`0x00 0x00 0x03`).
fn wrap_nal_with_epb(nal_header: u8, rbsp: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(rbsp.len() + rbsp.len() / 32 + 4);
    out.push(nal_header);
    let mut zero_run = 0u8;
    push_epb_slice(&mut out, &mut zero_run, rbsp);
    out
}
