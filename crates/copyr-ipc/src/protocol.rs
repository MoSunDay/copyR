//! Pure NDJSON IPC protocol types and CopyQ-compatible CLI command parser.

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Maximum allowed NDJSON line length (1 MiB) to guard against malformed streams.
pub const MAX_IPC_LINE_BYTES: usize = 1024 * 1024;

/// Unified error type for `copyr-ipc`.
#[derive(Debug, Error)]
pub enum IpcError {
    #[error("copyR daemon is already running")]
    AlreadyRunning,
    #[error("copyR daemon is not running (socket: {0})")]
    NotRunning(String),
    #[error("invalid CLI arguments: {0}")]
    InvalidArgs(String),
    #[error("IPC message exceeded maximum length ({0} bytes)")]
    MessageTooLarge(usize),
    #[error("IPC JSON codec error: {0}")]
    Codec(#[from] serde_json::Error),
    #[error("IPC I/O error: {0}")]
    Io(#[from] std::io::Error),
}

/// Remote control commands accepted by the copyR daemon over Unix socket IPC.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum IpcRequest {
    Ping,
    Toggle,
    Show,
    Hide,
    ShowAtCursor,
    Menu,
    Screenshot {
        full_screen: bool,
    },
    Record {
        full_screen: bool,
        region: Option<String>,
        fps: Option<u32>,
        max_secs: Option<u64>,
        output_path: Option<String>,
        include_cursor: Option<bool>,
    },
    RecordStop,
    RecordCancel,
    RecordStatus,
    CopyNext,
    CopyPrevious,
    PasteCopyNext,
    PasteCopyPrevious,
    PastePlain,
    DisableStoring,
    EnableStoring,
    ToggleStoring,
    List {
        limit: usize,
    },
    Read {
        index: usize,
    },
    Select {
        index: usize,
    },
    ReloadConfig,
    Exit,
}

/// Compact summary row returned by `copyr list`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistorySummary {
    pub index: usize,
    pub id: u64,
    pub kind: String,
    pub preview: String,
    pub pinned: bool,
    pub source: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

/// Structured response returned by the copyR daemon.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum IpcResponse {
    Ok {
        message: Option<String>,
    },
    HistoryList {
        items: Vec<HistorySummary>,
        storing_enabled: bool,
    },
    ItemText {
        text: String,
    },
    ItemImage {
        width: u32,
        height: u32,
        byte_len: u64,
        content_hash: String,
    },
    ItemVideo {
        width: u32,
        height: u32,
        duration_ms: u64,
        fps: u32,
        frame_count: u32,
        byte_len: u64,
        content_hash: String,
        file_path: String,
    },
    RecordStatus {
        active: bool,
        width: u32,
        height: u32,
        elapsed_ms: u64,
        frame_count: u32,
        output_path: Option<String>,
    },
    Error {
        code: String,
        message: String,
    },
}

/// Top-level action parsed from `copyr` command-line arguments.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CliAction {
    RunDaemon,
    SendRequest {
        request: IpcRequest,
        autostart: bool,
    },
    PrintVersion,
    PrintHelp,
}

/// Pure parser turning `copyr` CLI arguments (without argv[0]) into a [`CliAction`].
pub fn parse_cli_args(args: &[String]) -> Result<CliAction, IpcError> {
    if args.is_empty() {
        return Ok(CliAction::RunDaemon);
    }

    let mut autostart = false;
    let mut positional: Vec<&str> = Vec::new();
    let mut i = 0usize;
    let mut flag_full = false;
    let mut flag_region: Option<String> = None;
    let mut flag_limit: Option<usize> = None;
    let mut flag_fps: Option<u32> = None;
    let mut flag_max_secs: Option<u64> = None;
    let mut flag_output: Option<String> = None;
    let mut flag_include_cursor: Option<bool> = None;

    while i < args.len() {
        match args[i].as_str() {
            "-V" | "--version" => return Ok(CliAction::PrintVersion),
            "-h" | "--help" | "help" => return Ok(CliAction::PrintHelp),
            "--autostart" => autostart = true,
            "--full" => flag_full = true,
            "--region" | "-g" => {
                let raw = args.get(i + 1).ok_or_else(|| {
                    IpcError::InvalidArgs(String::from("--region requires 'X,Y WxH' or 'X,Y,W,H'"))
                })?;
                if raw.trim().is_empty() {
                    return Err(IpcError::InvalidArgs(String::from(
                        "--region cannot be empty",
                    )));
                }
                flag_region = Some(raw.clone());
                i += 1;
            }
            "--no-cursor" => flag_include_cursor = Some(false),
            "--cursor" => flag_include_cursor = Some(true),
            "--fps" => {
                let raw = args.get(i + 1).ok_or_else(|| {
                    IpcError::InvalidArgs(String::from("--fps requires a number"))
                })?;
                let parsed = raw
                    .parse::<u32>()
                    .map_err(|_| IpcError::InvalidArgs(format!("invalid --fps value '{raw}'")))?;
                flag_fps = Some(parsed.clamp(5, 60));
                i += 1;
            }
            "--max-secs" => {
                let raw = args.get(i + 1).ok_or_else(|| {
                    IpcError::InvalidArgs(String::from("--max-secs requires a number"))
                })?;
                let parsed = raw.parse::<u64>().map_err(|_| {
                    IpcError::InvalidArgs(format!("invalid --max-secs value '{raw}'"))
                })?;
                flag_max_secs = Some(parsed.clamp(1, 3600));
                i += 1;
            }
            "--output" | "-o" => {
                let raw = args.get(i + 1).ok_or_else(|| {
                    IpcError::InvalidArgs(String::from("--output requires a file path"))
                })?;
                if raw.trim().is_empty() {
                    return Err(IpcError::InvalidArgs(String::from(
                        "--output path cannot be empty",
                    )));
                }
                flag_output = Some(raw.clone());
                i += 1;
            }
            "--limit" | "-n" => {
                let raw = args.get(i + 1).ok_or_else(|| {
                    IpcError::InvalidArgs(String::from("--limit requires a number"))
                })?;
                let parsed = raw
                    .parse::<usize>()
                    .map_err(|_| IpcError::InvalidArgs(format!("invalid --limit value '{raw}'")))?;
                flag_limit = Some(parsed.clamp(1, 500));
                i += 1;
            }
            other if other.starts_with('-') => {
                return Err(IpcError::InvalidArgs(format!("unknown option '{other}'")));
            }
            other => positional.push(other),
        }
        i += 1;
    }

    let Some(&cmd) = positional.first() else {
        return Ok(CliAction::RunDaemon);
    };

    let request = match cmd {
        "ping" => IpcRequest::Ping,
        "toggle" => IpcRequest::Toggle,
        "show" => IpcRequest::Show,
        "hide" => IpcRequest::Hide,
        "show-at-cursor" | "show_at_cursor" => IpcRequest::ShowAtCursor,
        "menu" => IpcRequest::Menu,
        "screenshot" => IpcRequest::Screenshot {
            full_screen: flag_full,
        },
        "record" => match positional.get(1).copied() {
            Some("stop") => IpcRequest::RecordStop,
            Some("cancel") => IpcRequest::RecordCancel,
            Some("status") => IpcRequest::RecordStatus,
            Some(other) => {
                return Err(IpcError::InvalidArgs(format!(
                    "unknown record subcommand '{other}' (expected stop|cancel|status)"
                )))
            }
            None => IpcRequest::Record {
                full_screen: flag_full,
                region: flag_region,
                fps: flag_fps,
                max_secs: flag_max_secs,
                output_path: flag_output,
                include_cursor: flag_include_cursor,
            },
        },
        "next" => IpcRequest::CopyNext,
        "previous" | "prev" => IpcRequest::CopyPrevious,
        "paste-next" => IpcRequest::PasteCopyNext,
        "paste-previous" | "paste-prev" => IpcRequest::PasteCopyPrevious,
        "paste-plain" => IpcRequest::PastePlain,
        "disable" => IpcRequest::DisableStoring,
        "enable" => IpcRequest::EnableStoring,
        "toggle-storing" => IpcRequest::ToggleStoring,
        "list" => IpcRequest::List {
            limit: flag_limit.unwrap_or(20),
        },
        "read" => {
            let idx = parse_optional_index(positional.get(1).copied(), 0)?;
            IpcRequest::Read { index: idx }
        }
        "select" | "copy" => {
            let idx = parse_optional_index(positional.get(1).copied(), 0)?;
            IpcRequest::Select { index: idx }
        }
        "reload" => IpcRequest::ReloadConfig,
        "exit" | "quit" => IpcRequest::Exit,
        other => {
            return Err(IpcError::InvalidArgs(format!(
                "unknown subcommand '{other}' (run `copyr --help`)"
            )))
        }
    };

    Ok(CliAction::SendRequest { request, autostart })
}

/// Usage summary printed by `copyr --help`.
pub fn cli_help_text() -> &'static str {
    "copyR — Pure Rust, Pure Wayland clipboard manager, screenshot & MP4 screen recorder\n\n\
USAGE:\n  copyr                         Start daemon (or show existing window)\n  copyr <COMMAND> [OPTIONS]\n\n\
COMMANDS:\n  toggle                        Show/hide main history window\n  show | hide | show-at-cursor  Control main window visibility\n  menu                          Open CopyQ-style quick tray history menu (Alt+S)\n  screenshot [--full]           Region (or full-screen) screenshot -> history + clipboard\n  record [--full | -g 'X,Y WxH'] [--fps N] [--max-secs N] [--output PATH] [--no-cursor]\n                                Drag-select (or fixed/full-screen) MP4 recording -> history + clipboard\n  record stop | cancel | status Stop, cancel, or query active MP4 recording\n  next | previous               Copy next/previous history item\n  paste-next | paste-previous   Paste and advance history cursor\n  paste-plain                   Paste current clipboard as plain text\n  disable | enable | toggle-storing  Pause/resume clipboard monitoring\n  list [--limit N]              List recent history entries\n  read [INDEX]                  Inspect history item at INDEX (default 0)\n  select [INDEX]                Copy history item at INDEX to clipboard\n  reload                        Reload config.toml\n  exit                          Quit running daemon\n\n\
OPTIONS:\n  --autostart                   Start daemon if not yet running\n  -V, --version                 Print version\n  -h, --help                    Print help"
}

/// Encode a single IPC value as an NDJSON line (`<json>\n`).
pub fn encode_ndjson_line<T: Serialize>(value: &T) -> Result<String, IpcError> {
    let mut line = serde_json::to_string(value)?;
    if line.len() >= MAX_IPC_LINE_BYTES {
        return Err(IpcError::MessageTooLarge(MAX_IPC_LINE_BYTES));
    }
    line.push('\n');
    Ok(line)
}

/// Decode a single NDJSON line into an IPC request or response.
pub fn decode_ndjson_line<T: DeserializeOwned>(line: &str) -> Result<T, IpcError> {
    if line.len() > MAX_IPC_LINE_BYTES {
        return Err(IpcError::MessageTooLarge(MAX_IPC_LINE_BYTES));
    }
    Ok(serde_json::from_str(line.trim())?)
}

fn parse_optional_index(raw: Option<&str>, default: usize) -> Result<usize, IpcError> {
    match raw {
        None => Ok(default),
        Some(s) => s
            .parse::<usize>()
            .map_err(|_| IpcError::InvalidArgs(format!("invalid item index '{s}'"))),
    }
}
