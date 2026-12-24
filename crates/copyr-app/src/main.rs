//! copyR entry point: pure Rust, pure Wayland minimalist CopyQ replacement.

pub mod daemon;
pub mod daemon_helpers;
pub mod daemon_ops;
pub mod daemon_state;
pub mod migrate;
pub mod popup_host;
pub mod screenshot_flow;
#[cfg(test)]
mod soak_tests;
pub mod thumb_lru;
mod ui_commands;
pub mod ui_host;
pub mod video_commit;
pub mod video_flow;
#[cfg(test)]
mod video_flow_tests;

use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

use anyhow::Result;
use copyr_clipboard::{default_pipeline_config, init_pipeline};
use copyr_config::{default_config_path, load_config_or_default};
use copyr_core::HistoryPolicy;
use copyr_ipc::{
    cli_help_text, default_ipc_paths, parse_cli_args, send_ipc_request, CliAction, IpcError,
    IpcRequest, IpcResponse, DEFAULT_IPC_TIMEOUT,
};
use copyr_store::{default_data_dir, load_history, store_paths};

use crate::daemon::run_daemon;
use crate::migrate::run_import_copyq_cli;
use crate::screenshot_flow::run_screenshot_workflow;
use crate::video_flow::{run_standalone_record, RecordRequestParams};

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("import-copyq") {
        return run_import_copyq_cli(&args[1..]);
    }
    match parse_cli_args(&args)? {
        CliAction::PrintVersion => {
            println!("copyr {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        CliAction::PrintHelp => {
            println!("{}", cli_help_text());
            Ok(())
        }
        CliAction::RunDaemon => run_daemon(),
        CliAction::SendRequest { request, autostart } => dispatch_cli_request(request, autostart),
    }
}

fn dispatch_cli_request(request: IpcRequest, autostart: bool) -> Result<()> {
    let ipc_paths = default_ipc_paths()?;
    let timeout = match &request {
        IpcRequest::Screenshot { .. } | IpcRequest::Record { .. } => Duration::from_secs(600),
        IpcRequest::RecordStop | IpcRequest::RecordCancel => Duration::from_secs(60),
        _ => DEFAULT_IPC_TIMEOUT,
    };
    match send_ipc_request(&ipc_paths.socket_path, &request, timeout) {
        Ok(resp) => print_ipc_response(resp),
        Err(IpcError::NotRunning(_)) if autostart => {
            spawn_detached_daemon()?;
            for _ in 0..30 {
                thread::sleep(Duration::from_millis(50));
                match send_ipc_request(&ipc_paths.socket_path, &request, timeout) {
                    Ok(resp) => return print_ipc_response(resp),
                    Err(IpcError::NotRunning(_)) => continue,
                    Err(other) => return Err(other.into()),
                }
            }
            anyhow::bail!("copyR daemon did not become ready after --autostart");
        }
        Err(IpcError::NotRunning(_)) if matches!(request, IpcRequest::Screenshot { .. }) => {
            if let IpcRequest::Screenshot { full_screen } = request {
                run_standalone_screenshot(full_screen)
            } else {
                Ok(())
            }
        }
        Err(IpcError::NotRunning(_)) if matches!(request, IpcRequest::Record { .. }) => {
            if let IpcRequest::Record {
                full_screen,
                region,
                fps,
                max_secs,
                output_path,
                include_cursor,
            } = request
            {
                run_standalone_record(RecordRequestParams {
                    full_screen,
                    region,
                    fps,
                    max_secs,
                    output_path,
                    include_cursor,
                })
            } else {
                Ok(())
            }
        }
        Err(err) => Err(err.into()),
    }
}

fn spawn_detached_daemon() -> Result<()> {
    let exe = std::env::current_exe()?;
    Command::new(exe)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    Ok(())
}

fn print_ipc_response(resp: IpcResponse) -> Result<()> {
    match resp {
        IpcResponse::Ok { message } => {
            if let Some(msg) = message {
                println!("{msg}");
            }
            Ok(())
        }
        IpcResponse::HistoryList {
            items,
            storing_enabled,
        } => {
            println!(
                "# copyR history ({} items, monitoring={})",
                items.len(),
                if storing_enabled { "on" } else { "paused" }
            );
            for item in items {
                let pin = if item.pinned { "*" } else { " " };
                println!(
                    "{:>3}{pin} [{}|{}] {}",
                    item.index, item.kind, item.source, item.preview
                );
            }
            Ok(())
        }
        IpcResponse::ItemText { text } => {
            print!("{text}");
            Ok(())
        }
        IpcResponse::ItemImage {
            width,
            height,
            byte_len,
            content_hash,
        } => {
            println!("image/png {width}x{height} {byte_len} bytes sha256={content_hash}");
            Ok(())
        }
        IpcResponse::ItemVideo {
            width,
            height,
            duration_ms,
            fps,
            frame_count,
            byte_len,
            content_hash,
            file_path,
        } => {
            println!(
                "video/mp4 {width}x{height} {:.1}s ({frame_count}f@{fps}fps) {byte_len} bytes sha256={content_hash} path={file_path}",
                (duration_ms as f64) / 1000.0
            );
            Ok(())
        }
        IpcResponse::RecordStatus {
            active,
            width,
            height,
            elapsed_ms,
            frame_count,
            output_path,
        } => {
            if active {
                println!(
                    "recording {width}x{height} {:.1}s ({frame_count} frames) -> {}",
                    (elapsed_ms as f64) / 1000.0,
                    output_path.as_deref().unwrap_or("")
                );
            } else {
                println!("idle");
            }
            Ok(())
        }
        IpcResponse::Error { code, message } => anyhow::bail!("{code}: {message}"),
    }
}

fn run_standalone_screenshot(full_screen: bool) -> Result<()> {
    let cfg_path = default_config_path()?;
    let (cfg, _) = load_config_or_default(&cfg_path);
    let paths = store_paths(default_data_dir()?);
    let history = load_history(&paths)?;
    let policy = HistoryPolicy {
        max_items: cfg.history.max_items,
        move_to_top: cfg.history.move_to_top,
    };
    let pipeline = init_pipeline(cfg.history.store_enabled);
    let pcfg = default_pipeline_config();

    match run_screenshot_workflow(
        full_screen,
        None,
        &paths,
        &history,
        &pipeline,
        &policy,
        &pcfg,
        None,
        &cfg.screenshot,
    )? {
        Some(res) => println!(
            "captured {}x{} PNG ({} bytes, item_id={:?})",
            res.width, res.height, res.byte_len, res.item_id
        ),
        None => println!("screenshot cancelled"),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use copyr_core::{default_history_policy, empty_history, push_item, text_draft, ItemSource};

    use crate::daemon_state::summarize_history;

    #[test]
    fn summarize_history_formats_items_cleanly() {
        let h = push_item(
            &empty_history(),
            text_draft("hello\nworld", ItemSource::Clipboard),
            &default_history_policy(),
            100,
        )
        .state;
        let rows = summarize_history(&h, 10);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].preview, "hello");
        assert_eq!(rows[0].kind, "text");
    }
}
