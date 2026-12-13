//! copyR entry point: pure Rust, pure Wayland minimalist CopyQ replacement.

pub mod screenshot_flow;

use anyhow::Result;
use copyr_clipboard::{default_pipeline_config, init_pipeline};
use copyr_config::{default_config_path, load_config_or_default};
use copyr_core::HistoryPolicy;
use copyr_store::{default_data_dir, load_history, store_paths};

use crate::screenshot_flow::run_screenshot_workflow;

fn workspace_crates() -> [&'static str; 8] {
    [
        copyr_core::CRATE_NAME,
        copyr_config::CRATE_NAME,
        copyr_store::CRATE_NAME,
        copyr_clipboard::CRATE_NAME,
        copyr_screenshot::CRATE_NAME,
        copyr_hotkeys::CRATE_NAME,
        copyr_ipc::CRATE_NAME,
        copyr_ui::CRATE_NAME,
    ]
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("copyr {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }

    if args.first().map(String::as_str) == Some("screenshot") {
        let full_screen = args.iter().any(|a| a == "--full");
        return run_standalone_screenshot(full_screen);
    }

    println!(
        "copyr {} (pure Wayland workspace: {})",
        env!("CARGO_PKG_VERSION"),
        workspace_crates().join(", ")
    );
    Ok(())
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
        Some(res) => {
            println!(
                "captured {}x{} PNG ({} bytes, item_id={:?})",
                res.width, res.height, res.byte_len, res.item_id
            );
        }
        None => {
            println!("screenshot cancelled");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::workspace_crates;

    #[test]
    fn workspace_crate_graph_is_wired() {
        let crates = workspace_crates();
        assert_eq!(crates.len(), 8);
        assert_eq!(crates[0], "copyr-core");
        assert_eq!(crates[7], "copyr-ui");
    }
}
