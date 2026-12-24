//! Immutable clipboard data models and domain-separated SHA-256 content fingerprints.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::shared_str::SharedStr;

/// Default CopyQ-aligned maximum number of stored history items.
pub const DEFAULT_MAX_ITEMS: usize = 200;

/// Default maximum characters kept in a compact text preview.
pub const DEFAULT_PREVIEW_CHARS: usize = 240;

/// Default maximum lines kept in a compact text preview.
pub const DEFAULT_PREVIEW_LINES: usize = 4;

/// Origin of a clipboard history entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemSource {
    /// Captured from Wayland system clipboard changes.
    Clipboard,
    /// Captured directly by copyR screenshot workflow.
    Screenshot,
    /// Recorded directly by copyR screen video capture workflow.
    VideoCapture,
    /// Created or edited manually inside copyR.
    Manual,
}

/// Metadata describing a normalized PNG image stored in history.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageMeta {
    pub width: u32,
    pub height: u32,
    pub byte_len: u64,
    pub mime: SharedStr,
}

/// Metadata describing a recorded MP4 video clip stored on disk and indexed in history.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VideoMeta {
    pub width: u32,
    pub height: u32,
    pub duration_ms: u64,
    pub frame_count: u32,
    pub fps: u32,
    pub byte_len: u64,
    pub mime: SharedStr,
    pub file_path: SharedStr,
}

/// Payload descriptor for a clipboard item (text inline, image/video by content hash).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ItemContent {
    Text {
        body: SharedStr,
        preview: SharedStr,
        char_count: usize,
        line_count: usize,
    },
    Image {
        meta: ImageMeta,
    },
    Video {
        meta: VideoMeta,
    },
}

/// Single immutable entry inside clipboard history.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipboardItem {
    pub id: u64,
    pub content_hash: SharedStr,
    pub content: ItemContent,
    pub pinned: bool,
    pub source: ItemSource,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
}

/// Input payload submitted to pure history state transitions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClipboardDraft {
    Text {
        body: String,
        source: ItemSource,
    },
    Image {
        content_hash: String,
        meta: ImageMeta,
        source: ItemSource,
    },
    Video {
        content_hash: String,
        meta: VideoMeta,
        source: ItemSource,
    },
}

/// Pure policy knobs governing deduplication, ordering, and capacity eviction.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryPolicy {
    pub max_items: usize,
    pub move_to_top: bool,
}

/// Default CopyQ-aligned history policy (`max_items = 200`, `move_to_top = true`).
pub fn default_history_policy() -> HistoryPolicy {
    HistoryPolicy {
        max_items: DEFAULT_MAX_ITEMS,
        move_to_top: true,
    }
}

/// Immutable snapshot of the clipboard history list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryState {
    pub items: Vec<ClipboardItem>,
    pub next_id: u64,
}

/// Outcome effect of pushing a new clipboard draft into history.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PushEffect {
    Ignored,
    Inserted { id: u64, evicted_ids: Vec<u64> },
    MovedToTop { id: u64 },
    UpdatedInPlace { id: u64 },
}

/// Result returned by [`crate::history::push_item`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PushOutcome {
    pub state: HistoryState,
    pub effect: PushEffect,
}

/// Compute a lowercase hex SHA-256 fingerprint for UTF-8 text (domain-separated).
pub fn hash_text(text: &str) -> String {
    hash_with_domain(b"copyr:text:v1:", text.as_bytes())
}

/// Compute a lowercase hex SHA-256 fingerprint for PNG image bytes (domain-separated).
pub fn hash_image_png(png_bytes: &[u8]) -> String {
    hash_with_domain(b"copyr:image/png:v1:", png_bytes)
}

const VIDEO_MP4_HASH_DOMAIN: &[u8] = b"copyr:video/mp4:v1:";

/// Compute a lowercase hex SHA-256 fingerprint for MP4 video bytes (domain-separated).
pub fn hash_video_mp4(mp4_bytes: &[u8]) -> String {
    hash_with_domain(VIDEO_MP4_HASH_DOMAIN, mp4_bytes)
}

/// Compute a lowercase hex SHA-256 fingerprint for an MP4 stream using a 64 KiB stack buffer.
pub fn hash_video_mp4_reader<R: std::io::Read>(reader: &mut R) -> std::io::Result<String> {
    let mut hasher = new_video_mp4_hasher();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        update_video_mp4_hasher(&mut hasher, &buf[..n]);
    }
    Ok(finish_video_mp4_hasher(hasher))
}

/// Streaming domain-separated SHA-256 hasher for MP4 bytes (matches [`hash_video_mp4_reader`]).
pub struct VideoMp4Hasher(Sha256);

/// Create a streaming MP4 content hasher with the `copyr:video/mp4:v1:` domain prefix.
pub fn new_video_mp4_hasher() -> VideoMp4Hasher {
    let mut h = Sha256::new();
    h.update(VIDEO_MP4_HASH_DOMAIN);
    VideoMp4Hasher(h)
}

/// Feed a chunk of MP4 bytes into `hasher`.
pub fn update_video_mp4_hasher(hasher: &mut VideoMp4Hasher, bytes: &[u8]) {
    hasher.0.update(bytes);
}

/// Finalize `hasher` into a lowercase hex SHA-256 digest.
pub fn finish_video_mp4_hasher(hasher: VideoMp4Hasher) -> String {
    encode_hex_lower(&hasher.0.finalize())
}

/// Build a video [`ClipboardDraft`] directly from a content hash and [`VideoMeta`].
pub fn video_draft_from_mp4(
    content_hash: impl Into<String>,
    meta: VideoMeta,
    source: ItemSource,
) -> ClipboardDraft {
    ClipboardDraft::Video {
        content_hash: content_hash.into(),
        meta,
        source,
    }
}

/// Build an image [`ClipboardDraft`] from a precomputed hash and PNG metadata (zero re-hashing).
pub fn image_draft_with_hash(
    content_hash: impl Into<String>,
    byte_len: u64,
    width: u32,
    height: u32,
    source: ItemSource,
) -> ClipboardDraft {
    ClipboardDraft::Image {
        content_hash: content_hash.into(),
        meta: ImageMeta {
            width,
            height,
            byte_len,
            mime: SharedStr::from("image/png"),
        },
        source,
    }
}

/// Build an image [`ClipboardDraft`] directly from raw PNG bytes and dimensions.
pub fn image_draft_from_png(
    png_bytes: &[u8],
    width: u32,
    height: u32,
    source: ItemSource,
) -> ClipboardDraft {
    image_draft_with_hash(
        hash_image_png(png_bytes),
        png_bytes.len() as u64,
        width,
        height,
        source,
    )
}

/// Build a text [`ClipboardDraft`] from UTF-8 text and source.
pub fn text_draft(body: impl Into<String>, source: ItemSource) -> ClipboardDraft {
    ClipboardDraft::Text {
        body: body.into(),
        source,
    }
}

/// Compute a compact multi-line preview for list rendering.
pub fn make_text_preview(text: &str, max_chars: usize, max_lines: usize) -> String {
    if max_chars == 0 || max_lines == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut chars_used = 0usize;
    let mut truncated = false;

    for (line_idx, raw_line) in text.lines().enumerate() {
        if line_idx >= max_lines {
            truncated = true;
            break;
        }
        if line_idx > 0 {
            if chars_used + 1 > max_chars {
                truncated = true;
                break;
            }
            out.push('\n');
            chars_used += 1;
        }
        for ch in raw_line.chars() {
            if chars_used >= max_chars {
                truncated = true;
                break;
            }
            out.push(ch);
            chars_used += 1;
        }
        if truncated {
            break;
        }
    }

    if truncated {
        out.push('…');
    }
    out
}

/// Count UTF-8 characters and display lines of a text body.
pub fn text_metrics(text: &str) -> (usize, usize) {
    let char_count = text.chars().count();
    let line_count = if text.is_empty() {
        0
    } else {
        text.lines().count().max(1)
    };
    (char_count, line_count)
}

fn hash_with_domain(domain: &[u8], bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(domain);
    hasher.update(bytes);
    let digest = hasher.finalize();
    encode_hex_lower(&digest)
}

fn encode_hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}
