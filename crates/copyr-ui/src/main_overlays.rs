//! Pure models, metadata formatters, text wrapper, and PNG export helpers for `F2`/`F7`/`F4` overlays.

use std::collections::hash_map::DefaultHasher;
use std::fs::{self, File};
use std::hash::{Hash, Hasher};
use std::io::{self, Write};
use std::ops::Range;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

use copyr_core::{ClipboardItem, HistoryState, ItemContent, ItemSource};

use crate::main_model::{
    format_byte_size, format_short_time, DecodedThumb, MainCommand, MainViewState,
};

/// Image zoom mode inside the collapsible `F7` preview pane.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PreviewZoomMode {
    #[default]
    Fit,
    ActualSize,
}

/// Snapshot of the current system clipboard displayed by `Ctrl+Shift+C`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClipboardSnapshotView {
    Empty,
    Text {
        text: String,
        mime: String,
        byte_len: usize,
        digest: String,
    },
    Image {
        width: u32,
        height: u32,
        byte_len: u64,
        mime: String,
        digest: String,
        thumb: Option<DecodedThumb>,
    },
}

/// Active metadata/inspection modal (`F4` or `Ctrl+Shift+C`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DetailModal {
    ItemMetadata(u64),
    CurrentClipboard(ClipboardSnapshotView),
}

/// Active floating item context menu opened via right-click or `Shift+F10`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ContextMenuState {
    pub item_id: u64,
    pub x: f32,
    pub y: f32,
}

/// High-frequency actions exposed in the minimalist item context menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContextMenuAction {
    Activate,
    Copy,
    TogglePin,
    EditText,
    SavePng,
    OpenVideo,
    MoveToTop,
    Delete,
}

/// Return the core high-frequency context menu entries tailored to `item`.
pub fn build_context_menu_entries(item: &ClipboardItem) -> Vec<(&'static str, ContextMenuAction)> {
    let pin_label = if item.pinned {
        "取消置顶 (Ctrl+Shift+P)"
    } else {
        "置顶条目 (Ctrl+Shift+P)"
    };
    let fourth = match item.content {
        ItemContent::Text { .. } => ("编辑文本 (F2)", ContextMenuAction::EditText),
        ItemContent::Image { .. } => ("另存为 PNG", ContextMenuAction::SavePng),
        ItemContent::Video { .. } => ("打开播放 (MP4)", ContextMenuAction::OpenVideo),
    };
    vec![
        ("激活并粘贴 (Enter)", ContextMenuAction::Activate),
        ("复制到剪贴板 (Ctrl+C)", ContextMenuAction::Copy),
        (pin_label, ContextMenuAction::TogglePin),
        fourth,
        ("移到顶部 (Ctrl+Home)", ContextMenuAction::MoveToTop),
        ("删除条目 (Delete)", ContextMenuAction::Delete),
    ]
}

/// Execute a selected context menu action purely against `state` and `history`.
pub fn apply_context_menu_action(
    mut state: MainViewState,
    history: &HistoryState,
    action: ContextMenuAction,
) -> (MainViewState, Option<MainCommand>) {
    let Some(menu) = state.context_menu.take() else {
        return (state, None);
    };
    let id = menu.item_id;
    let cmd = match action {
        ContextMenuAction::Activate => Some(MainCommand::ActivateItem(id)),
        ContextMenuAction::Copy => Some(MainCommand::CopySelected(vec![id])),
        ContextMenuAction::TogglePin => Some(MainCommand::TogglePin(id)),
        ContextMenuAction::EditText => {
            if let Some(item) = history.items.iter().find(|it| it.id == id) {
                if let ItemContent::Text { body, .. } = &item.content {
                    state.creating_new_item = false;
                    state.editing_item_id = Some(id);
                    state.edit_buffer = body.to_string();
                    state.filter_focused = false;
                    let filtered = crate::main_model::visible_items(&state, history);
                    if let Some(pos) = filtered.iter().position(|(_, it)| it.id == id) {
                        state.selected_pos = pos;
                    }
                    crate::main_key_state::ensure_selected_visible(&mut state, &filtered);
                }
            }
            None
        }
        ContextMenuAction::SavePng => Some(MainCommand::SaveImageAsPng(id)),
        ContextMenuAction::OpenVideo => Some(MainCommand::OpenVideoFile(id)),
        ContextMenuAction::MoveToTop => Some(MainCommand::MoveItemToTop(id)),
        ContextMenuAction::Delete => Some(MainCommand::DeleteItems(vec![id])),
    };
    (state, cmd)
}

/// Human-readable Chinese label for an [`ItemSource`].
pub fn source_label(source: ItemSource) -> &'static str {
    match source {
        ItemSource::Clipboard => "系统剪贴板",
        ItemSource::Screenshot => "copyR 截图",
        ItemSource::VideoCapture => "copyR 录屏",
        ItemSource::Manual => "手动新建/编辑",
    }
}

/// Build key-value metadata rows for the `F4` item inspection modal.
pub fn build_item_metadata_rows(item: &ClipboardItem) -> Vec<(String, String)> {
    let mime = match &item.content {
        ItemContent::Text { .. } => String::from("text/plain; charset=utf-8"),
        ItemContent::Image { meta } => meta.mime.to_string(),
        ItemContent::Video { meta } => meta.mime.to_string(),
    };
    let short_digest: String = item.content_hash.chars().take(16).collect();
    let mut rows = vec![
        (String::from("条目 ID"), format!("#{}", item.id)),
        (String::from("MIME 类型"), mime),
        (String::from("内容摘要"), short_digest),
        (
            String::from("来源"),
            String::from(source_label(item.source)),
        ),
        (
            String::from("置顶状态"),
            String::from(if item.pinned { "已置顶" } else { "普通" }),
        ),
        (
            String::from("创建时间"),
            format_short_time(item.created_at_ms),
        ),
        (
            String::from("更新时间"),
            format_short_time(item.updated_at_ms),
        ),
    ];
    match &item.content {
        ItemContent::Text {
            body,
            char_count,
            line_count,
            ..
        } => {
            rows.push((
                String::from("文本统计"),
                format!(
                    "{char_count} 字符 · {line_count} 行 · {}",
                    format_byte_size(body.len() as u64)
                ),
            ));
        }
        ItemContent::Image { meta } => {
            rows.push((
                String::from("像素尺寸"),
                format!("{} × {} px", meta.width, meta.height),
            ));
            rows.push((String::from("文件体积"), format_byte_size(meta.byte_len)));
        }
        ItemContent::Video { meta } => {
            rows.push((
                String::from("视频规格"),
                format!("{} × {} px · {} fps", meta.width, meta.height, meta.fps),
            ));
            rows.push((
                String::from("时长 / 体积"),
                format!(
                    "{:.1}s · {}",
                    (meta.duration_ms as f64) / 1000.0,
                    format_byte_size(meta.byte_len)
                ),
            ));
            rows.push((String::from("MP4 路径"), meta.file_path.to_string()));
        }
    }
    rows
}

/// Build key-value metadata rows for the `Ctrl+Shift+C` current system clipboard modal.
pub fn build_clipboard_modal_rows(snap: &ClipboardSnapshotView) -> Vec<(String, String)> {
    match snap {
        ClipboardSnapshotView::Empty => vec![
            (String::from("状态"), String::from("当前系统剪贴板为空")),
            (String::from("MIME 类型"), String::from("-")),
        ],
        ClipboardSnapshotView::Text {
            text,
            mime,
            byte_len,
            digest,
        } => {
            let short_digest: String = digest.chars().take(16).collect();
            let chars = text.chars().count();
            let lines = text.lines().count().max(1);
            vec![
                (String::from("类型"), String::from("纯文本")),
                (String::from("MIME 类型"), mime.clone()),
                (String::from("内容摘要"), short_digest),
                (
                    String::from("文本统计"),
                    format!(
                        "{chars} 字符 · {lines} 行 · {}",
                        format_byte_size(*byte_len as u64)
                    ),
                ),
            ]
        }
        ClipboardSnapshotView::Image {
            width,
            height,
            byte_len,
            mime,
            digest,
            ..
        } => {
            let short_digest: String = digest.chars().take(16).collect();
            vec![
                (String::from("类型"), String::from("图片 / 截图")),
                (String::from("MIME 类型"), mime.clone()),
                (String::from("内容摘要"), short_digest),
                (String::from("像素尺寸"), format!("{width} × {height} px")),
                (String::from("图像体积"), format_byte_size(*byte_len)),
            ]
        }
    }
}

/// Compute `O(N)` byte ranges of wrapped visual lines fitting within `max_width` logical px.
pub fn wrap_text_ranges(text: &str, max_width: f32, font_size: f32) -> Vec<Range<usize>> {
    let limit = max_width.max(40.0);
    let mut out = Vec::new();
    let mut base = 0usize;
    for raw_line in text.split('\n') {
        let line_len = raw_line.len();
        if line_len == 0 {
            out.push(base..base);
            base += 1;
            continue;
        }
        let mut start = 0usize;
        let mut cur_w = 0.0f32;
        crate::text::for_each_char_advance(raw_line, font_size, |idx, _ch, adv| {
            if idx > start && cur_w + adv > limit {
                out.push((base + start)..(base + idx));
                start = idx;
                cur_w = adv;
            } else {
                cur_w += adv;
            }
        });
        out.push((base + start)..(base + line_len));
        base += line_len + 1;
    }
    if out.is_empty() {
        out.push(0..0);
    }
    out
}

/// Cached `O(N)` line-range wrapper keyed by a precomputed 64-byte `content_key` (avoids hashing 1 MiB text).
pub fn wrap_text_ranges_cached_keyed(
    content_key: &str,
    text: &str,
    max_width: f32,
    font_size: f32,
) -> Arc<Vec<Range<usize>>> {
    type CacheSlot = (u64, usize, u32, u16, Arc<Vec<Range<usize>>>);
    static WRAP_CACHE: OnceLock<Mutex<Option<CacheSlot>>> = OnceLock::new();
    let width_q = (max_width.max(40.0) * 2.0).round() as u32;
    let size_q = (font_size * 4.0).round() as u16;
    let mut hasher = DefaultHasher::new();
    content_key.hash(&mut hasher);
    let digest = hasher.finish();
    let len = text.len();

    let cache = WRAP_CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(guard) = cache.lock() {
        if let Some((h, l, wq, sq, ranges)) = guard.as_ref() {
            if *h == digest && *l == len && *wq == width_q && *sq == size_q {
                return Arc::clone(ranges);
            }
        }
    }
    let computed = Arc::new(wrap_text_ranges(text, max_width, font_size));
    if let Ok(mut guard) = cache.lock() {
        *guard = Some((digest, len, width_q, size_q, Arc::clone(&computed)));
    }
    computed
}

/// Cached `O(N)` line-range wrapper for callers without an external `content_hash`.
pub fn wrap_text_ranges_cached(
    text: &str,
    max_width: f32,
    font_size: f32,
) -> Arc<Vec<Range<usize>>> {
    wrap_text_ranges_cached_keyed(text, text, max_width, font_size)
}

/// Wrap text into visual lines fitting within `max_width` logical pixels (`O(N)`, CJK & ASCII safe).
pub fn wrap_text_lines(text: &str, max_width: f32, font_size: f32) -> Vec<String> {
    wrap_text_ranges(text, max_width, font_size)
        .into_iter()
        .map(|r| text[r].to_string())
        .collect()
}

/// Default filename for exporting a screenshot/image item to PNG.
pub fn default_png_export_name(item: &ClipboardItem) -> String {
    let prefix = if item.source == ItemSource::Screenshot {
        "copyr-screenshot"
    } else {
        "copyr-image"
    };
    let short_hash: String = item.content_hash.chars().take(8).collect();
    format!("{prefix}-{}-{short_hash}.png", item.id)
}

/// Atomically export PNG bytes to `dest` via sibling temp file + rename.
pub fn export_png_atomically(png_bytes: &[u8], dest: &Path) -> io::Result<()> {
    if png_bytes.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "cannot export empty PNG payload",
        ));
    }
    if let Some(parent) = dest.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let tmp = dest.with_extension("png.tmp");
    let mut file = File::create(&tmp)?;
    file.write_all(png_bytes)?;
    file.sync_all()?;
    fs::rename(&tmp, dest)
}
