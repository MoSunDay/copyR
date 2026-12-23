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
    let uv_len = (w / 2) * (h / 2);
    let mut out = vec![0u8; y_len + uv_len * 2];
    let (y_plane, uv_planes) = out.split_at_mut(y_len);
    let (u_plane, v_plane) = uv_planes.split_at_mut(uv_len);

    for py in 0..h {
        let row_off = py * w;
        for px in 0..w {
            let off = (row_off + px) * 4;
            let r = i32::from(rgba[off]);
            let g = i32::from(rgba[off + 1]);
            let b = i32::from(rgba[off + 2]);
            let y = ((66 * r + 129 * g + 25 * b + 128) >> 8) + 16;
            y_plane[row_off + px] = y.clamp(16, 235) as u8;
        }
    }

    let cw = w / 2;
    let ch = h / 2;
    for cy in 0..ch {
        let sy = cy * 2;
        for cx in 0..cw {
            let sx = cx * 2;
            let mut r_sum = 0i32;
            let mut g_sum = 0i32;
            let mut b_sum = 0i32;
            for dy in 0..2 {
                for dx in 0..2 {
                    let off = ((sy + dy) * w + (sx + dx)) * 4;
                    r_sum += i32::from(rgba[off]);
                    g_sum += i32::from(rgba[off + 1]);
                    b_sum += i32::from(rgba[off + 2]);
                }
            }
            let r = (r_sum + 2) >> 2;
            let g = (g_sum + 2) >> 2;
            let b = (b_sum + 2) >> 2;
            let u = ((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128;
            let v = ((112 * r - 94 * g - 18 * b + 128) >> 8) + 128;
            let idx = cy * cw + cx;
            u_plane[idx] = u.clamp(16, 240) as u8;
            v_plane[idx] = v.clamp(16, 240) as u8;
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
    push_ue(&mut bw, 0); // max_num_ref_frames = 0 (all-IDR)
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
    let mut bw = BitBuf {
        bytes: Vec::with_capacity(mb_w * mb_h * 386 + 32),
        cur: 0,
        bits: 0,
    };

    // Slice header for IDR I-slice
    push_ue(&mut bw, 0); // first_mb_in_slice
    push_ue(&mut bw, 7); // slice_type = 7 (all-I)
    push_ue(&mut bw, 0); // pic_parameter_set_id
    push_bits(&mut bw, 0, 4); // frame_num (4 bits, always 0 for IDR)
    push_ue(&mut bw, idr_pic_id & 0xFFFF); // idr_pic_id
    push_bit(&mut bw, 0); // no_output_of_prior_pics_flag
    push_bit(&mut bw, 0); // long_term_reference_flag
    push_se(&mut bw, 0); // slice_qp_delta

    for my in 0..mb_h {
        for mx in 0..mb_w {
            push_ue(&mut bw, 25); // mb_type = I_PCM (25)
            align_zero_bits(&mut bw);

            for dy in 0..16 {
                let sy = (my * 16 + dy).min(h - 1);
                let row = &y_plane[sy * w..(sy + 1) * w];
                for dx in 0..16 {
                    let sx = (mx * 16 + dx).min(w - 1);
                    bw.bytes.push(row[sx]);
                }
            }
            for dy in 0..8 {
                let sy = (my * 8 + dy).min(ch - 1);
                let row = &u_plane[sy * cw..(sy + 1) * cw];
                for dx in 0..8 {
                    let sx = (mx * 8 + dx).min(cw - 1);
                    bw.bytes.push(row[sx]);
                }
            }
            for dy in 0..8 {
                let sy = (my * 8 + dy).min(ch - 1);
                let row = &v_plane[sy * cw..(sy + 1) * cw];
                for dx in 0..8 {
                    let sx = (mx * 8 + dx).min(cw - 1);
                    bw.bytes.push(row[sx]);
                }
            }
        }
    }

    finish_rbsp(&mut bw);
    Ok(wrap_nal_with_epb(0x65, &bw.bytes))
}

#[derive(Default)]
struct BitBuf {
    bytes: Vec<u8>,
    cur: u8,
    bits: u8,
}

fn push_bit(buf: &mut BitBuf, bit: u32) {
    buf.cur = (buf.cur << 1) | ((bit & 1) as u8);
    buf.bits += 1;
    if buf.bits == 8 {
        buf.bytes.push(buf.cur);
        buf.cur = 0;
        buf.bits = 0;
    }
}

fn push_bits(buf: &mut BitBuf, val: u32, count: u8) {
    for shift in (0..count).rev() {
        push_bit(buf, (val >> shift) & 1);
    }
}

fn push_ue(buf: &mut BitBuf, val: u32) {
    let code_num = val + 1;
    let bit_len = 32 - code_num.leading_zeros() as u8;
    let leading_zeros = bit_len - 1;
    for _ in 0..leading_zeros {
        push_bit(buf, 0);
    }
    push_bits(buf, code_num, bit_len);
}

fn push_se(buf: &mut BitBuf, val: i32) {
    let mapped = if val <= 0 {
        ((-val) as u32) * 2
    } else {
        (val as u32) * 2 - 1
    };
    push_ue(buf, mapped);
}

fn align_zero_bits(buf: &mut BitBuf) {
    if buf.bits > 0 {
        let shift = 8 - buf.bits;
        buf.bytes.push(buf.cur << shift);
        buf.cur = 0;
        buf.bits = 0;
    }
}

fn finish_rbsp(buf: &mut BitBuf) {
    push_bit(buf, 1);
    align_zero_bits(buf);
}

/// Prefix NAL header and insert H.264 emulation-prevention bytes (`0x00 0x00 0x03`).
fn wrap_nal_with_epb(nal_header: u8, rbsp: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(rbsp.len() + rbsp.len() / 32 + 4);
    out.push(nal_header);
    let mut zero_run = 0u8;
    for &b in rbsp {
        if zero_run == 2 && b <= 0x03 {
            out.push(0x03);
            zero_run = 0;
        }
        out.push(b);
        if b == 0x00 {
            zero_run = (zero_run + 1).min(2);
        } else {
            zero_run = 0;
        }
    }
    out
}
