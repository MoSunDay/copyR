//! Pure-Rust ISO BMFF (`.mp4`) faststart muxer (`ftyp` + `moov` + `mdat`) with streaming hash.

use std::io::Write;

use copyr_core::{finish_video_mp4_hasher, new_video_mp4_hasher, update_video_mp4_hasher};

use crate::model::VideoError;

/// Single H.264 video frame encoded as raw NAL units (without Annex-B start codes).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct H264Sample {
    pub nal_units: Vec<Vec<u8>>,
    pub duration_ticks: u32,
    pub is_keyframe: bool,
}

/// Mux H.264 SPS, PPS, and sample frames into a faststart ISO BMFF `.mp4` byte buffer.
pub fn mux_h264_to_mp4(
    width: u32,
    height: u32,
    timescale: u32,
    sps: &[u8],
    pps: &[u8],
    samples: &[H264Sample],
) -> Result<Vec<u8>, VideoError> {
    let mut out = Vec::new();
    mux_h264_to_mp4_writer(&mut out, width, height, timescale, sps, pps, samples)?;
    Ok(out)
}

/// Stream a faststart ISO BMFF `.mp4` directly into `writer` with zero intermediate `avcc` copies.
pub fn mux_h264_to_mp4_writer<W: Write>(
    writer: &mut W,
    width: u32,
    height: u32,
    timescale: u32,
    sps: &[u8],
    pps: &[u8],
    samples: &[H264Sample],
) -> Result<u64, VideoError> {
    let (bytes, _) =
        mux_h264_to_mp4_writer_inner(writer, false, width, height, timescale, sps, pps, samples)?;
    Ok(bytes)
}

/// Stream a faststart ISO BMFF `.mp4` directly into `writer` while computing its SHA-256 hash inline.
pub fn mux_h264_to_mp4_writer_hashed<W: Write>(
    writer: &mut W,
    width: u32,
    height: u32,
    timescale: u32,
    sps: &[u8],
    pps: &[u8],
    samples: &[H264Sample],
) -> Result<(u64, String), VideoError> {
    mux_h264_to_mp4_writer_inner(writer, true, width, height, timescale, sps, pps, samples)
}

#[allow(clippy::too_many_arguments)]
fn mux_h264_to_mp4_writer_inner<W: Write>(
    writer: &mut W,
    compute_hash: bool,
    width: u32,
    height: u32,
    timescale: u32,
    sps: &[u8],
    pps: &[u8],
    samples: &[H264Sample],
) -> Result<(u64, String), VideoError> {
    if width == 0 || height == 0 || timescale == 0 || sps.len() < 4 || pps.is_empty() {
        return Err(VideoError::Mp4(String::from(
            "invalid MP4 mux parameters (dims, timescale, SPS, or PPS)",
        )));
    }
    if samples.is_empty() {
        return Err(VideoError::NoFramesCaptured);
    }

    let mut sample_sizes: Vec<u32> = Vec::with_capacity(samples.len());
    let mut total_mdat_payload = 0usize;
    for sample in samples {
        let mut sz = 0usize;
        for nal in &sample.nal_units {
            sz = sz.saturating_add(4 + nal.len());
        }
        sample_sizes.push(sz as u32);
        total_mdat_payload = total_mdat_payload.saturating_add(sz);
    }

    let total_ticks: u64 = samples
        .iter()
        .map(|s| u64::from(s.duration_ticks.max(1)))
        .sum();
    let ftyp = build_ftyp_box();
    let moov_placeholder = build_moov_box(
        width,
        height,
        timescale,
        total_ticks,
        sps,
        pps,
        samples,
        &sample_sizes,
        0,
    );
    let mdat_payload_offset = (ftyp.len() + moov_placeholder.len() + 8) as u64;
    let moov = build_moov_box(
        width,
        height,
        timescale,
        total_ticks,
        sps,
        pps,
        samples,
        &sample_sizes,
        mdat_payload_offset,
    );
    debug_assert_eq!(moov.len(), moov_placeholder.len());

    let mdat_size = 8usize.saturating_add(total_mdat_payload);
    if mdat_size > u32::MAX as usize {
        return Err(VideoError::Mp4(String::from("mdat exceeded 4 GiB limit")));
    }

    let mut hasher = compute_hash.then(new_video_mp4_hasher);
    let mut write_chunk = |bytes: &[u8]| -> Result<(), VideoError> {
        writer.write_all(bytes)?;
        if let Some(h) = hasher.as_mut() {
            update_video_mp4_hasher(h, bytes);
        }
        Ok(())
    };

    write_chunk(&ftyp)?;
    write_chunk(&moov)?;
    write_chunk(&(mdat_size as u32).to_be_bytes())?;
    write_chunk(b"mdat")?;
    for sample in samples {
        for nal in &sample.nal_units {
            write_chunk(&(nal.len() as u32).to_be_bytes())?;
            write_chunk(nal)?;
        }
    }
    let total_bytes = (ftyp.len() + moov.len() + mdat_size) as u64;
    let hash = hasher.map(finish_video_mp4_hasher).unwrap_or_default();
    Ok((total_bytes, hash))
}

fn build_ftyp_box() -> Vec<u8> {
    let mut payload = Vec::with_capacity(24);
    payload.extend_from_slice(b"isom");
    payload.extend_from_slice(&512u32.to_be_bytes());
    payload.extend_from_slice(b"isomiso2avc1mp41");
    wrap_box(*b"ftyp", &payload)
}

#[allow(clippy::too_many_arguments)]
fn build_moov_box(
    width: u32,
    height: u32,
    timescale: u32,
    total_ticks: u64,
    sps: &[u8],
    pps: &[u8],
    samples: &[H264Sample],
    sample_sizes: &[u32],
    mdat_payload_offset: u64,
) -> Vec<u8> {
    let mvhd = build_mvhd_box(timescale, total_ticks as u32);
    let tkhd = build_tkhd_box(total_ticks as u32, width, height);
    let mdhd = build_mdhd_box(timescale, total_ticks as u32);
    let hdlr = build_hdlr_box();
    let vmhd = wrap_full_box(*b"vmhd", 0, 1, &[0u8; 8]);
    let url = wrap_full_box(*b"url ", 0, 1, &[]);
    let mut dref_body = Vec::with_capacity(4 + url.len());
    dref_body.extend_from_slice(&1u32.to_be_bytes());
    dref_body.extend_from_slice(&url);
    let dinf = wrap_box(*b"dinf", &wrap_full_box(*b"dref", 0, 0, &dref_body));

    let stsd = build_stsd_box(width, height, sps, pps);
    let stts = build_stts_box(samples);
    let stss = build_stss_box(samples);
    let stsc = build_stsc_box(samples.len() as u32);
    let stsz = build_stsz_box(sample_sizes);
    let stco = build_co64_or_stco_box(mdat_payload_offset);

    let mut stbl_body = Vec::new();
    for b in [&stsd, &stts, &stss, &stsc, &stsz, &stco] {
        stbl_body.extend_from_slice(b);
    }
    let stbl = wrap_box(*b"stbl", &stbl_body);

    let mut minf_body = Vec::new();
    minf_body.extend_from_slice(&vmhd);
    minf_body.extend_from_slice(&dinf);
    minf_body.extend_from_slice(&stbl);
    let minf = wrap_box(*b"minf", &minf_body);

    let mut mdia_body = Vec::new();
    mdia_body.extend_from_slice(&mdhd);
    mdia_body.extend_from_slice(&hdlr);
    mdia_body.extend_from_slice(&minf);
    let mdia = wrap_box(*b"mdia", &mdia_body);

    let mut trak_body = Vec::new();
    trak_body.extend_from_slice(&tkhd);
    trak_body.extend_from_slice(&mdia);
    let trak = wrap_box(*b"trak", &trak_body);

    let mut moov_body = Vec::new();
    moov_body.extend_from_slice(&mvhd);
    moov_body.extend_from_slice(&trak);
    wrap_box(*b"moov", &moov_body)
}

fn build_mvhd_box(timescale: u32, duration: u32) -> Vec<u8> {
    let mut b = Vec::with_capacity(96);
    b.extend_from_slice(&0u32.to_be_bytes()); // creation_time
    b.extend_from_slice(&0u32.to_be_bytes()); // modification_time
    b.extend_from_slice(&timescale.to_be_bytes());
    b.extend_from_slice(&duration.to_be_bytes());
    b.extend_from_slice(&0x0001_0000u32.to_be_bytes()); // rate = 1.0
    b.extend_from_slice(&0x0100u16.to_be_bytes()); // volume = 1.0
    b.extend_from_slice(&[0u8; 10]); // reserved
    push_identity_matrix(&mut b);
    b.extend_from_slice(&[0u8; 24]); // pre_defined
    b.extend_from_slice(&2u32.to_be_bytes()); // next_track_ID
    wrap_full_box(*b"mvhd", 0, 0, &b)
}

fn build_tkhd_box(duration: u32, width: u32, height: u32) -> Vec<u8> {
    let mut b = Vec::with_capacity(80);
    b.extend_from_slice(&0u32.to_be_bytes()); // creation
    b.extend_from_slice(&0u32.to_be_bytes()); // modification
    b.extend_from_slice(&1u32.to_be_bytes()); // track_ID
    b.extend_from_slice(&0u32.to_be_bytes()); // reserved
    b.extend_from_slice(&duration.to_be_bytes());
    b.extend_from_slice(&[0u8; 8]); // reserved
    b.extend_from_slice(&0u16.to_be_bytes()); // layer
    b.extend_from_slice(&0u16.to_be_bytes()); // alternate_group
    b.extend_from_slice(&0u16.to_be_bytes()); // volume (video = 0)
    b.extend_from_slice(&0u16.to_be_bytes()); // reserved
    push_identity_matrix(&mut b);
    b.extend_from_slice(&(width << 16).to_be_bytes());
    b.extend_from_slice(&(height << 16).to_be_bytes());
    wrap_full_box(*b"tkhd", 0, 3, &b)
}

fn build_mdhd_box(timescale: u32, duration: u32) -> Vec<u8> {
    let mut b = Vec::with_capacity(20);
    b.extend_from_slice(&0u32.to_be_bytes());
    b.extend_from_slice(&0u32.to_be_bytes());
    b.extend_from_slice(&timescale.to_be_bytes());
    b.extend_from_slice(&duration.to_be_bytes());
    b.extend_from_slice(&0x55C4u16.to_be_bytes()); // und
    b.extend_from_slice(&0u16.to_be_bytes());
    wrap_full_box(*b"mdhd", 0, 0, &b)
}

fn build_hdlr_box() -> Vec<u8> {
    let mut b = Vec::with_capacity(34);
    b.extend_from_slice(&0u32.to_be_bytes()); // pre_defined
    b.extend_from_slice(b"vide");
    b.extend_from_slice(&[0u8; 12]);
    b.extend_from_slice(b"VideoHandler\0");
    wrap_full_box(*b"hdlr", 0, 0, &b)
}

fn build_stsd_box(width: u32, height: u32, sps: &[u8], pps: &[u8]) -> Vec<u8> {
    let mut avcc = Vec::with_capacity(11 + sps.len() + pps.len());
    avcc.push(1); // configurationVersion
    avcc.push(sps[1]); // AVCProfileIndication
    avcc.push(sps[2]); // profile_compatibility
    avcc.push(sps[3]); // AVCLevelIndication
    avcc.push(0xFF); // 4-byte lengthSizeMinusOne
    avcc.push(0xE1); // 1 SPS
    avcc.extend_from_slice(&(sps.len() as u16).to_be_bytes());
    avcc.extend_from_slice(sps);
    avcc.push(1); // 1 PPS
    avcc.extend_from_slice(&(pps.len() as u16).to_be_bytes());
    avcc.extend_from_slice(pps);
    let avcc_box = wrap_box(*b"avcC", &avcc);

    let mut avc1 = Vec::with_capacity(78 + avcc_box.len());
    avc1.extend_from_slice(&[0u8; 6]); // reserved
    avc1.extend_from_slice(&1u16.to_be_bytes()); // data_reference_index
    avc1.extend_from_slice(&[0u8; 16]); // pre_defined + reserved
    avc1.extend_from_slice(&(width as u16).to_be_bytes());
    avc1.extend_from_slice(&(height as u16).to_be_bytes());
    avc1.extend_from_slice(&0x0048_0000u32.to_be_bytes()); // 72 dpi
    avc1.extend_from_slice(&0x0048_0000u32.to_be_bytes()); // 72 dpi
    avc1.extend_from_slice(&0u32.to_be_bytes()); // reserved
    avc1.extend_from_slice(&1u16.to_be_bytes()); // frame_count
    avc1.extend_from_slice(&[0u8; 32]); // compressorname
    avc1.extend_from_slice(&0x0018u16.to_be_bytes()); // depth = 24
    avc1.extend_from_slice(&0xFFFFu16.to_be_bytes()); // pre_defined = -1
    avc1.extend_from_slice(&avcc_box);
    let avc1_box = wrap_box(*b"avc1", &avc1);

    let mut stsd_body = Vec::with_capacity(4 + avc1_box.len());
    stsd_body.extend_from_slice(&1u32.to_be_bytes());
    stsd_body.extend_from_slice(&avc1_box);
    wrap_full_box(*b"stsd", 0, 0, &stsd_body)
}

fn build_stts_box(samples: &[H264Sample]) -> Vec<u8> {
    let mut runs: Vec<(u32, u32)> = Vec::new();
    for s in samples {
        let dur = s.duration_ticks.max(1);
        if let Some(last) = runs.last_mut() {
            if last.1 == dur {
                last.0 += 1;
                continue;
            }
        }
        runs.push((1, dur));
    }
    let mut b = Vec::with_capacity(4 + runs.len() * 8);
    b.extend_from_slice(&(runs.len() as u32).to_be_bytes());
    for (count, delta) in runs {
        b.extend_from_slice(&count.to_be_bytes());
        b.extend_from_slice(&delta.to_be_bytes());
    }
    wrap_full_box(*b"stts", 0, 0, &b)
}

fn build_stss_box(samples: &[H264Sample]) -> Vec<u8> {
    let syncs: Vec<u32> = samples
        .iter()
        .enumerate()
        .filter(|(_, s)| s.is_keyframe)
        .map(|(i, _)| (i + 1) as u32)
        .collect();
    let mut b = Vec::with_capacity(4 + syncs.len() * 4);
    b.extend_from_slice(&(syncs.len() as u32).to_be_bytes());
    for idx in syncs {
        b.extend_from_slice(&idx.to_be_bytes());
    }
    wrap_full_box(*b"stss", 0, 0, &b)
}

fn build_stsc_box(sample_count: u32) -> Vec<u8> {
    let mut b = Vec::with_capacity(16);
    b.extend_from_slice(&1u32.to_be_bytes()); // entry_count
    b.extend_from_slice(&1u32.to_be_bytes()); // first_chunk
    b.extend_from_slice(&sample_count.to_be_bytes());
    b.extend_from_slice(&1u32.to_be_bytes()); // sample_description_index
    wrap_full_box(*b"stsc", 0, 0, &b)
}

fn build_stsz_box(sizes: &[u32]) -> Vec<u8> {
    let mut b = Vec::with_capacity(8 + sizes.len() * 4);
    b.extend_from_slice(&0u32.to_be_bytes()); // variable sizes
    b.extend_from_slice(&(sizes.len() as u32).to_be_bytes());
    for &sz in sizes {
        b.extend_from_slice(&sz.to_be_bytes());
    }
    wrap_full_box(*b"stsz", 0, 0, &b)
}

fn build_co64_or_stco_box(offset: u64) -> Vec<u8> {
    let mut b = Vec::with_capacity(8);
    b.extend_from_slice(&1u32.to_be_bytes());
    b.extend_from_slice(&(offset as u32).to_be_bytes());
    wrap_full_box(*b"stco", 0, 0, &b)
}

fn push_identity_matrix(out: &mut Vec<u8>) {
    for v in [0x0001_0000u32, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000] {
        out.extend_from_slice(&v.to_be_bytes());
    }
}

fn wrap_box(fourcc: [u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + payload.len());
    out.extend_from_slice(&((8 + payload.len()) as u32).to_be_bytes());
    out.extend_from_slice(&fourcc);
    out.extend_from_slice(payload);
    out
}

fn wrap_full_box(fourcc: [u8; 4], version: u8, flags: u32, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(12 + payload.len());
    out.extend_from_slice(&((12 + payload.len()) as u32).to_be_bytes());
    out.extend_from_slice(&fourcc);
    let vf = (u32::from(version) << 24) | (flags & 0x00FF_FFFF);
    out.extend_from_slice(&vf.to_be_bytes());
    out.extend_from_slice(payload);
    out
}
