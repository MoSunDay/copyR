//! SQLite WAL metadata index for clipboard history items.

use std::collections::HashMap;
use std::fs;

use copyr_core::{
    from_items, make_text_preview, referenced_image_hashes, referenced_thumb_hashes, text_metrics,
    ClipboardItem, HistoryState, ImageMeta, ItemContent, ItemSource, VideoMeta,
    DEFAULT_PREVIEW_CHARS, DEFAULT_PREVIEW_LINES,
};
use rusqlite::{params, Connection};

use crate::blob::gc_orphan_blobs_and_thumbs;
use crate::paths::{dir_usage, ensure_store_dirs, GcReport, StoreError, StorePaths, StoreUsage};

const SCHEMA_V1: &str = "
CREATE TABLE IF NOT EXISTS schema_meta (
    version INTEGER PRIMARY KEY
);
INSERT OR IGNORE INTO schema_meta(version) VALUES (1);

CREATE TABLE IF NOT EXISTS history_items (
    id            INTEGER PRIMARY KEY,
    position      INTEGER NOT NULL,
    content_hash  TEXT    NOT NULL UNIQUE,
    kind          TEXT    NOT NULL,
    text_body     TEXT,
    img_width     INTEGER,
    img_height    INTEGER,
    img_byte_len  INTEGER,
    img_mime      TEXT,
    video_duration_ms INTEGER,
    video_fps         INTEGER,
    video_frames      INTEGER,
    video_path        TEXT,
    pinned        INTEGER NOT NULL DEFAULT 0,
    source        TEXT    NOT NULL,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_history_items_position
    ON history_items(position ASC);
";

/// Open the SQLite history database in WAL mode and ensure schema v1 is initialized.
pub fn open_db(paths: &StorePaths) -> Result<Connection, StoreError> {
    ensure_store_dirs(paths)?;
    let conn = Connection::open(&paths.db_path)?;
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA foreign_keys = ON;
         PRAGMA busy_timeout = 3000;",
    )?;
    conn.execute_batch(SCHEMA_V1)?;
    ensure_video_columns(&conn)?;
    Ok(conn)
}

fn ensure_video_columns(conn: &Connection) -> Result<(), StoreError> {
    let mut stmt = conn.prepare("PRAGMA table_info(history_items)")?;
    let cols: Vec<String> = stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<Result<Vec<_>, _>>()?;
    let migrations = [
        ("video_duration_ms", "INTEGER"),
        ("video_fps", "INTEGER"),
        ("video_frames", "INTEGER"),
        ("video_path", "TEXT"),
    ];
    for (name, ty) in migrations {
        if !cols.iter().any(|c| c == name) {
            conn.execute(
                &format!("ALTER TABLE history_items ADD COLUMN {name} {ty}"),
                [],
            )?;
        }
    }
    Ok(())
}

/// Load history items and their persisted sparse `position` values in a single SQLite query.
pub(crate) fn load_history_with_positions(
    conn: &Connection,
) -> Result<(HistoryState, HashMap<u64, i64>), StoreError> {
    let mut stmt = conn.prepare(
        "SELECT id, position, content_hash, kind, text_body, img_width, img_height,
                img_byte_len, img_mime, video_duration_ms, video_fps, video_frames, video_path,
                pinned, source, created_at_ms, updated_at_ms
         FROM history_items
         ORDER BY position ASC",
    )?;

    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, i64>(1)?,
            RawRow {
                id: row.get::<_, i64>(0)?,
                content_hash: row.get::<_, String>(2)?,
                kind: row.get::<_, String>(3)?,
                text_body: row.get::<_, Option<String>>(4)?,
                img_width: row.get::<_, Option<i64>>(5)?,
                img_height: row.get::<_, Option<i64>>(6)?,
                img_byte_len: row.get::<_, Option<i64>>(7)?,
                img_mime: row.get::<_, Option<String>>(8)?,
                video_duration_ms: row.get::<_, Option<i64>>(9)?,
                video_fps: row.get::<_, Option<i64>>(10)?,
                video_frames: row.get::<_, Option<i64>>(11)?,
                video_path: row.get::<_, Option<String>>(12)?,
                pinned: row.get::<_, i64>(13)?,
                source: row.get::<_, String>(14)?,
                created_at_ms: row.get::<_, i64>(15)?,
                updated_at_ms: row.get::<_, i64>(16)?,
            },
        ))
    })?;

    let mut items = Vec::new();
    let mut positions = HashMap::new();
    for entry in rows {
        let (pos, raw) = entry?;
        let item = decode_row(raw)?;
        positions.insert(item.id, pos);
        items.push(item);
    }
    Ok((from_items(items), positions))
}

/// Load the full clipboard history snapshot ordered by `position ASC`.
pub fn load_history(paths: &StorePaths) -> Result<HistoryState, StoreError> {
    let conn = open_db(paths)?;
    Ok(load_history_with_positions(&conn)?.0)
}

/// Atomically persist the full history snapshot inside a single SQLite transaction.
pub fn save_history(paths: &StorePaths, state: &HistoryState) -> Result<(), StoreError> {
    let mut conn = open_db(paths)?;
    let tx = conn.transaction()?;
    tx.execute("DELETE FROM history_items", [])?;

    {
        let mut stmt = tx.prepare(
            "INSERT INTO history_items (
                id, position, content_hash, kind, text_body,
                img_width, img_height, img_byte_len, img_mime,
                video_duration_ms, video_fps, video_frames, video_path,
                pinned, source, created_at_ms, updated_at_ms
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
        )?;

        for (pos, item) in state.items.iter().enumerate() {
            let (kind, text_body, w, h, len, mime, v_dur, v_fps, v_frames, v_path) =
                match &item.content {
                    ItemContent::Text { body, .. } => (
                        "text",
                        Some(body.as_str()),
                        None,
                        None,
                        None,
                        None,
                        None,
                        None,
                        None,
                        None,
                    ),
                    ItemContent::Image { meta } => (
                        "image",
                        None,
                        Some(i64::from(meta.width)),
                        Some(i64::from(meta.height)),
                        Some(meta.byte_len as i64),
                        Some(meta.mime.as_str()),
                        None,
                        None,
                        None,
                        None,
                    ),
                    ItemContent::Video { meta } => (
                        "video",
                        None,
                        Some(i64::from(meta.width)),
                        Some(i64::from(meta.height)),
                        Some(meta.byte_len as i64),
                        Some(meta.mime.as_str()),
                        Some(meta.duration_ms as i64),
                        Some(i64::from(meta.fps)),
                        Some(i64::from(meta.frame_count)),
                        Some(meta.file_path.as_str()),
                    ),
                };
            stmt.execute(params![
                item.id as i64,
                pos as i64,
                item.content_hash.as_str(),
                kind,
                text_body,
                w,
                h,
                len,
                mime,
                v_dur,
                v_fps,
                v_frames,
                v_path,
                i64::from(item.pinned),
                encode_source(item.source),
                item.created_at_ms as i64,
                item.updated_at_ms as i64,
            ])?;
        }
    }

    tx.commit()?;
    Ok(())
}

/// Persist the full history snapshot and reclaim any unreferenced PNG blobs/thumbnails.
pub fn save_history_and_gc(
    paths: &StorePaths,
    state: &HistoryState,
) -> Result<GcReport, StoreError> {
    save_history(paths, state)?;
    let live_blobs = referenced_image_hashes(state);
    let live_thumbs = referenced_thumb_hashes(state);
    gc_orphan_blobs_and_thumbs(paths, &live_blobs, &live_thumbs)
}

/// Inspect disk usage of SQLite DB (including WAL/SHM) and PNG blob/thumb directories.
pub fn store_disk_usage(paths: &StorePaths) -> Result<StoreUsage, StoreError> {
    let mut db_bytes = 0u64;
    for suffix in ["", "-wal", "-shm"] {
        let p = if suffix.is_empty() {
            paths.db_path.clone()
        } else {
            paths.db_path.with_file_name(format!("history.db{suffix}"))
        };
        if let Ok(meta) = fs::metadata(&p) {
            db_bytes = db_bytes.saturating_add(meta.len());
        }
    }
    let (blob_bytes, blob_files) = dir_usage(&paths.blobs_dir)?;
    let (thumb_bytes, thumb_files) = dir_usage(&paths.thumbs_dir)?;
    Ok(StoreUsage {
        db_bytes,
        blob_bytes,
        thumb_bytes,
        blob_files,
        thumb_files,
    })
}

struct RawRow {
    id: i64,
    content_hash: String,
    kind: String,
    text_body: Option<String>,
    img_width: Option<i64>,
    img_height: Option<i64>,
    img_byte_len: Option<i64>,
    img_mime: Option<String>,
    video_duration_ms: Option<i64>,
    video_fps: Option<i64>,
    video_frames: Option<i64>,
    video_path: Option<String>,
    pinned: i64,
    source: String,
    created_at_ms: i64,
    updated_at_ms: i64,
}

fn decode_row(raw: RawRow) -> Result<ClipboardItem, StoreError> {
    let content = match raw.kind.as_str() {
        "text" => {
            let body = raw.text_body.ok_or_else(|| {
                StoreError::CorruptRow(format!("id={} missing text_body", raw.id))
            })?;
            let (char_count, line_count) = text_metrics(&body);
            let preview = make_text_preview(&body, DEFAULT_PREVIEW_CHARS, DEFAULT_PREVIEW_LINES);
            ItemContent::Text {
                body: body.into(),
                preview: preview.into(),
                char_count,
                line_count,
            }
        }
        "image" => {
            let width = raw
                .img_width
                .and_then(|v| u32::try_from(v).ok())
                .ok_or_else(|| {
                    StoreError::CorruptRow(format!("id={} invalid img_width", raw.id))
                })?;
            let height = raw
                .img_height
                .and_then(|v| u32::try_from(v).ok())
                .ok_or_else(|| {
                    StoreError::CorruptRow(format!("id={} invalid img_height", raw.id))
                })?;
            let byte_len = raw
                .img_byte_len
                .and_then(|v| u64::try_from(v).ok())
                .ok_or_else(|| {
                    StoreError::CorruptRow(format!("id={} invalid img_byte_len", raw.id))
                })?;
            let mime = raw.img_mime.unwrap_or_else(|| String::from("image/png"));
            ItemContent::Image {
                meta: ImageMeta {
                    width,
                    height,
                    byte_len,
                    mime: mime.into(),
                },
            }
        }
        "video" => {
            let width = raw
                .img_width
                .and_then(|v| u32::try_from(v).ok())
                .ok_or_else(|| {
                    StoreError::CorruptRow(format!("id={} invalid video width", raw.id))
                })?;
            let height = raw
                .img_height
                .and_then(|v| u32::try_from(v).ok())
                .ok_or_else(|| {
                    StoreError::CorruptRow(format!("id={} invalid video height", raw.id))
                })?;
            let byte_len = raw
                .img_byte_len
                .and_then(|v| u64::try_from(v).ok())
                .ok_or_else(|| {
                    StoreError::CorruptRow(format!("id={} invalid video byte_len", raw.id))
                })?;
            let duration_ms = raw.video_duration_ms.unwrap_or(0).max(0) as u64;
            let fps = raw
                .video_fps
                .and_then(|v| u32::try_from(v).ok())
                .unwrap_or(30);
            let frame_count = raw
                .video_frames
                .and_then(|v| u32::try_from(v).ok())
                .unwrap_or(0);
            let file_path = raw.video_path.ok_or_else(|| {
                StoreError::CorruptRow(format!("id={} missing video_path", raw.id))
            })?;
            let mime = raw.img_mime.unwrap_or_else(|| String::from("video/mp4"));
            ItemContent::Video {
                meta: VideoMeta {
                    width,
                    height,
                    duration_ms,
                    frame_count,
                    fps,
                    byte_len,
                    mime: mime.into(),
                    file_path: file_path.into(),
                },
            }
        }
        other => {
            return Err(StoreError::CorruptRow(format!(
                "id={} unknown kind '{other}'",
                raw.id
            )))
        }
    };

    Ok(ClipboardItem {
        id: u64::try_from(raw.id)
            .map_err(|_| StoreError::CorruptRow(format!("negative id {}", raw.id)))?,
        content_hash: raw.content_hash.into(),
        content,
        pinned: raw.pinned != 0,
        source: decode_source(&raw.source),
        created_at_ms: raw.created_at_ms.max(0) as u64,
        updated_at_ms: raw.updated_at_ms.max(0) as u64,
    })
}

pub(crate) fn encode_source(source: ItemSource) -> &'static str {
    match source {
        ItemSource::Clipboard => "clipboard",
        ItemSource::Screenshot => "screenshot",
        ItemSource::VideoCapture => "video_capture",
        ItemSource::Manual => "manual",
    }
}

fn decode_source(raw: &str) -> ItemSource {
    match raw {
        "screenshot" => ItemSource::Screenshot,
        "video_capture" => ItemSource::VideoCapture,
        "manual" => ItemSource::Manual,
        _ => ItemSource::Clipboard,
    }
}
