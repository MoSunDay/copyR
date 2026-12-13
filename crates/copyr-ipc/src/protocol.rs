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
    Screenshot { full_screen: bool },
    CopyNext,
    CopyPrevious,
    PasteCopyNext,
    PasteCopyPrevious,
    PastePlain,
    DisableStoring,
    EnableStoring,
    ToggleStoring,
    List { limit: usize },
    Read { index: usize },
    Select { index: usize },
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
    let mut flag_limit: Option<usize> = None;

    while i < args.len() {
        match args[i].as_str() {
            "-V" | "--version" => return Ok(CliAction::PrintVersion),
            "-h" | "--help" | "help" => return Ok(CliAction::PrintHelp),
            "--autostart" => autostart = true,
            "--full" => flag_full = true,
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
    "copyR — Pure Rust, Pure Wayland clipboard manager & screenshot tool\n\n\
USAGE:\n  copyr                         Start daemon (or show existing window)\n  copyr <COMMAND> [OPTIONS]\n\n\
COMMANDS:\n  toggle                        Show/hide main history window\n  show | hide | show-at-cursor  Control main window visibility\n  menu                          Open CopyQ-style quick tray history menu (Alt+S)\n  screenshot [--full]           Region (or full-screen) screenshot -> history + clipboard\n  next | previous               Copy next/previous history item\n  paste-next | paste-previous   Paste and advance history cursor\n  paste-plain                   Paste current clipboard as plain text\n  disable | enable | toggle-storing  Pause/resume clipboard monitoring\n  list [--limit N]              List recent history entries\n  read [INDEX]                  Inspect history item at INDEX (default 0)\n  select [INDEX]                Copy history item at INDEX to clipboard\n  reload                        Reload config.toml\n  exit                          Quit running daemon\n\n\
OPTIONS:\n  --autostart                   Start daemon if not yet running\n  -V, --version                 Print version\n  -h, --help                    Print help"
}

/// Encode a single IPC value as an NDJSON line (`<json>\n`).
pub fn encode_ndjson_line<T: Serialize>(value: &T) -> Result<String, IpcError> {
    let mut line = serde_json::to_string(value)?;
    if line.len() > MAX_IPC_LINE_BYTES {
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
