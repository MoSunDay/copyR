//! Pure-Rust ISO BMFF (`.mp4`) structural parser and metadata inspector (zero external tools).

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use crate::model::VideoError;

const MAX_MOOV_BYTES: u64 = 16 * 1024 * 1024;

/// Structural metadata extracted by [`inspect_mp4_bytes`] or [`inspect_mp4_file`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mp4Probe {
    pub major_brand: String,
    pub width: u32,
    pub height: u32,
    pub timescale: u32,
    pub duration_ms: u64,
    pub sample_count: u32,
    pub codec: String,
    pub has_avcc: bool,
    pub faststart: bool,
    pub byte_len: u64,
}

/// Inspect an `.mp4` file on disk via `Seek` (skipping `mdat` payload) without loading the video.
pub fn inspect_mp4_file(path: &Path) -> Result<Mp4Probe, VideoError> {
    let mut file = File::open(path)?;
    let file_len = file.metadata()?.len();
    if file_len < 16 {
        return Err(VideoError::Mp4(String::from("MP4 file too short")));
    }

    let mut major_brand = String::new();
    let mut moov_pos: Option<u64> = None;
    let mut mdat_pos: Option<u64> = None;
    let mut moov_bytes: Option<Vec<u8>> = None;

    let mut offset = 0u64;
    while offset + 8 <= file_len {
        file.seek(SeekFrom::Start(offset))?;
        let mut hdr = [0u8; 8];
        file.read_exact(&mut hdr)?;
        let size32 = u64::from(u32::from_be_bytes(hdr[0..4].try_into().unwrap()));
        let fourcc: [u8; 4] = hdr[4..8].try_into().unwrap();
        let (hdr_len, total_len) = if size32 == 0 {
            (8u64, file_len - offset)
        } else if size32 == 1 {
            if offset + 16 > file_len {
                return Err(VideoError::Mp4(String::from("truncated MP4 64-bit box")));
            }
            let mut ext = [0u8; 8];
            file.read_exact(&mut ext)?;
            (16u64, u64::from_be_bytes(ext))
        } else {
            (8u64, size32)
        };
        if total_len < hdr_len || offset.saturating_add(total_len) > file_len {
            return Err(VideoError::Mp4(format!(
                "invalid box {:?} size {total_len} at {offset}",
                String::from_utf8_lossy(&fourcc)
            )));
        }
        let payload_len = total_len - hdr_len;
        match &fourcc {
            b"ftyp" if payload_len >= 4 => {
                let mut brand = [0u8; 4];
                file.read_exact(&mut brand)?;
                major_brand = String::from_utf8_lossy(&brand).into_owned();
            }
            b"moov" => {
                if payload_len > MAX_MOOV_BYTES {
                    return Err(VideoError::Mp4(String::from("moov box exceeds safety cap")));
                }
                let mut buf = vec![0u8; payload_len as usize];
                file.read_exact(&mut buf)?;
                moov_pos = Some(offset);
                moov_bytes = Some(buf);
            }
            b"mdat" if mdat_pos.is_none() => {
                mdat_pos = Some(offset);
            }
            _ => {}
        }
        offset += total_len;
    }

    finalize_mp4_probe(
        major_brand,
        moov_pos,
        mdat_pos,
        moov_bytes.as_deref(),
        file_len,
    )
}

/// Parse an ISO BMFF `.mp4` buffer, verifying `ftyp`, `moov`, `mvhd`, `avc1`/`avcC`, `stsz`, `mdat`.
pub fn inspect_mp4_bytes(bytes: &[u8]) -> Result<Mp4Probe, VideoError> {
    if bytes.len() < 16 {
        return Err(VideoError::Mp4(String::from("MP4 buffer too short")));
    }
    let mut major_brand = String::new();
    let mut moov_pos: Option<u64> = None;
    let mut mdat_pos: Option<u64> = None;
    let mut moov_slice: Option<&[u8]> = None;

    let mut offset = 0usize;
    while offset + 8 <= bytes.len() {
        let (box_type, payload, next_off) = read_box(bytes, offset)?;
        match &box_type {
            b"ftyp" if payload.len() >= 4 => {
                major_brand = String::from_utf8_lossy(&payload[..4]).into_owned();
            }
            b"moov" => {
                moov_pos = Some(offset as u64);
                moov_slice = Some(payload);
            }
            b"mdat" if mdat_pos.is_none() => {
                mdat_pos = Some(offset as u64);
            }
            _ => {}
        }
        offset = next_off;
    }

    finalize_mp4_probe(
        major_brand,
        moov_pos,
        mdat_pos,
        moov_slice,
        bytes.len() as u64,
    )
}

fn finalize_mp4_probe(
    major_brand: String,
    moov_pos: Option<u64>,
    mdat_pos: Option<u64>,
    moov_slice: Option<&[u8]>,
    byte_len: u64,
) -> Result<Mp4Probe, VideoError> {
    if major_brand.is_empty() {
        return Err(VideoError::Mp4(String::from("missing ftyp box")));
    }
    let moov = moov_slice.ok_or_else(|| VideoError::Mp4(String::from("missing moov box")))?;
    let mdat_off = mdat_pos.ok_or_else(|| VideoError::Mp4(String::from("missing mdat box")))?;

    let mut parsed = ParsedMoov::default();
    walk_moov_boxes(moov, &mut parsed)?;
    if parsed.timescale == 0 || parsed.width == 0 || parsed.height == 0 {
        return Err(VideoError::Mp4(format!(
            "incomplete MP4 metadata (timescale={}, dims={}x{})",
            parsed.timescale, parsed.width, parsed.height
        )));
    }
    let duration_ms = parsed
        .duration_ticks
        .saturating_mul(1000)
        .checked_div(u64::from(parsed.timescale))
        .unwrap_or(0);

    Ok(Mp4Probe {
        major_brand,
        width: parsed.width,
        height: parsed.height,
        timescale: parsed.timescale,
        duration_ms,
        sample_count: parsed.sample_count,
        codec: parsed.codec,
        has_avcc: parsed.has_avcc,
        faststart: moov_pos.is_some_and(|m| m < mdat_off),
        byte_len,
    })
}

#[derive(Default)]
struct ParsedMoov {
    timescale: u32,
    duration_ticks: u64,
    width: u32,
    height: u32,
    sample_count: u32,
    codec: String,
    has_avcc: bool,
}

fn read_box(buf: &[u8], offset: usize) -> Result<([u8; 4], &[u8], usize), VideoError> {
    if offset + 8 > buf.len() {
        return Err(VideoError::Mp4(String::from("truncated MP4 box header")));
    }
    let size32 = u32::from_be_bytes(buf[offset..offset + 4].try_into().unwrap()) as usize;
    let fourcc: [u8; 4] = buf[offset + 4..offset + 8].try_into().unwrap();
    let (hdr_len, total_len) = if size32 == 0 {
        (8, buf.len() - offset)
    } else if size32 == 1 {
        if offset + 16 > buf.len() {
            return Err(VideoError::Mp4(String::from("truncated MP4 64-bit box")));
        }
        let size64 = u64::from_be_bytes(buf[offset + 8..offset + 16].try_into().unwrap()) as usize;
        (16, size64)
    } else {
        (8, size32)
    };
    if total_len < hdr_len || offset.saturating_add(total_len) > buf.len() {
        return Err(VideoError::Mp4(format!(
            "invalid box {:?} size {total_len} at {offset}",
            String::from_utf8_lossy(&fourcc)
        )));
    }
    Ok((
        fourcc,
        &buf[offset + hdr_len..offset + total_len],
        offset + total_len,
    ))
}

fn walk_moov_boxes(buf: &[u8], out: &mut ParsedMoov) -> Result<(), VideoError> {
    let mut off = 0usize;
    while off + 8 <= buf.len() {
        let (fourcc, payload, next) = read_box(buf, off)?;
        match &fourcc {
            b"mvhd" if payload.len() >= 20 => {
                let ver = payload[0];
                if ver == 0 && payload.len() >= 20 {
                    out.timescale = u32::from_be_bytes(payload[12..16].try_into().unwrap());
                    out.duration_ticks =
                        u64::from(u32::from_be_bytes(payload[16..20].try_into().unwrap()));
                } else if ver == 1 && payload.len() >= 32 {
                    out.timescale = u32::from_be_bytes(payload[20..24].try_into().unwrap());
                    out.duration_ticks = u64::from_be_bytes(payload[24..32].try_into().unwrap());
                }
            }
            b"trak" | b"mdia" | b"minf" | b"stbl" => walk_moov_boxes(payload, out)?,
            b"stsz" if payload.len() >= 12 => {
                out.sample_count = u32::from_be_bytes(payload[8..12].try_into().unwrap());
            }
            b"stsd" if payload.len() >= 16 => {
                if let Ok((entry_cc, entry_body, _)) = read_box(payload, 8) {
                    if entry_body.len() >= 78 {
                        out.codec = String::from_utf8_lossy(&entry_cc).into_owned();
                        out.width =
                            u32::from(u16::from_be_bytes(entry_body[24..26].try_into().unwrap()));
                        out.height =
                            u32::from(u16::from_be_bytes(entry_body[26..28].try_into().unwrap()));
                        let mut child_off = 78usize;
                        while child_off + 8 <= entry_body.len() {
                            if let Ok((cc, _, next_c)) = read_box(entry_body, child_off) {
                                if &cc == b"avcC" {
                                    out.has_avcc = true;
                                }
                                child_off = next_c;
                            } else {
                                break;
                            }
                        }
                    }
                }
            }
            _ => {}
        }
        off = next;
    }
    Ok(())
}
