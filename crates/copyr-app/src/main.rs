//! copyR entry point: pure Rust, pure Wayland minimalist CopyQ replacement.

use anyhow::Result;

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
    println!(
        "copyr {} (pure Wayland workspace: {})",
        env!("CARGO_PKG_VERSION"),
        workspace_crates().join(", ")
    );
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
