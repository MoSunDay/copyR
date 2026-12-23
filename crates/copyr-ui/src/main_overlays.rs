//! Pure models, metadata formatters, text wrapper, and PNG export helpers for `F2`/`F7`/`F4` overlays.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::Path;

use copyr_core::{ClipboardItem, HistoryState, ItemContent, ItemSource};

use crate::main_model::{
    format_byte_size, format_short_time, DecodedThumb, MainCommand, MainViewState,
};
use crate::text::measure_text;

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
        "取消置顶 (Alt+P)"
    } else {
        "置顶条目 (Alt+P)"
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
                    state.edit_buffer = body.clone();
                    state.filter_focused = false;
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
        ItemContent::Image { meta } => meta.mime.clone(),
        ItemContent::Video { meta } => meta.mime.clone(),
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
            rows.push((String::from("MP4 路径"), meta.file_path.clone()));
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

/// Wrap text into visual lines fitting within `max_width` logical pixels (CJK & ASCII safe).
pub fn wrap_text_lines(text: &str, max_width: f32, font_size: f32) -> Vec<String> {
    let limit = max_width.max(40.0);
    let mut out = Vec::new();
    for raw_line in text.split('\n') {
        if raw_line.is_empty() {
            out.push(String::new());
            continue;
        }
        let mut current = String::new();
        for ch in raw_line.chars() {
            let candidate = format!("{current}{ch}");
            if !current.is_empty() && measure_text(&candidate, font_size) > limit {
                out.push(current);
                current = ch.to_string();
            } else {
                current.push(ch);
            }
        }
        if !current.is_empty() {
            out.push(current);
        }
    }
    if out.is_empty() {
        out.push(String::new());
    }
    out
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
