//! Built-in CopyQ configuration importer and Wayfire shortcut migration CLI handler.

use std::fs;
use std::path::PathBuf;

use anyhow::Result;
use copyr_config::{
    default_config_path, default_copyq_paths, import_from_copyq_files, load_config_or_default,
    save_config_atomic, serialize_config,
};
use copyr_hotkeys::{
    default_wayfire_ini_path, detect_wayfire_external_conflicts, global_table_from_config,
    remove_wayfire_managed_block, render_wayfire_managed_block, sync_wayfire_ini_file,
};

/// Execute `copyr import-copyq [--dry-run] [--sync-wayfire] [--rollback-wayfire]`.
pub fn run_import_copyq_cli(args: &[String]) -> Result<()> {
    let dry_run = args.iter().any(|a| a == "--dry-run");
    let sync_wayfire = args.iter().any(|a| a == "--sync-wayfire");
    let rollback_wayfire = args.iter().any(|a| a == "--rollback-wayfire");

    if rollback_wayfire {
        return run_wayfire_rollback(dry_run);
    }

    let cfg_path = default_config_path()?;
    let (base_cfg, _) = load_config_or_default(&cfg_path);
    let (conf_path, cmds_path) = default_copyq_paths()
        .ok_or_else(|| anyhow::anyhow!("unable to resolve ~/.config/copyq path"))?;

    println!("copyQ source conf     : {}", conf_path.display());
    println!("copyQ source commands : {}", cmds_path.display());
    println!("copyR target config   : {}", cfg_path.display());

    let imported = import_from_copyq_files(&base_cfg, &conf_path, &cmds_path)?;
    println!(
        "imported: {} options, {} app shortcuts, {} global shortcuts",
        imported.report.imported_options.len(),
        imported.report.imported_app_shortcuts.len(),
        imported.report.imported_global_shortcuts.len(),
    );
    if !imported.report.warnings.is_empty() {
        for warn in &imported.report.warnings {
            println!("warning: {warn}");
        }
    }

    let (global_table, global_warnings) =
        global_table_from_config(&imported.config.shortcuts.global);
    for warn in &global_warnings {
        println!("shortcut warning: {warn}");
    }

    if dry_run {
        println!("--- DRY RUN: config.toml preview ---");
        println!("{}", serialize_config(&imported.config)?);
        if let Some(wf_path) = default_wayfire_ini_path() {
            preview_wayfire_sync(&wf_path, &global_table)?;
        }
        println!("DRY RUN complete: no files modified.");
        return Ok(());
    }

    save_config_atomic(&cfg_path, &imported.config)?;
    println!("saved: {}", cfg_path.display());

    if sync_wayfire {
        if let Some(wf_path) = default_wayfire_ini_path() {
            if wf_path.exists() {
                let report = sync_wayfire_ini_file(&wf_path, &global_table, "copyr")?;
                println!(
                    "wayfire synced: {} ({} bindings, changed={}, conflicts={})",
                    wf_path.display(),
                    report.active_bindings,
                    report.changed,
                    report.external_conflicts.len()
                );
            } else {
                println!(
                    "wayfire ini not found at {} (skipped sync)",
                    wf_path.display()
                );
            }
        }
    }

    Ok(())
}

fn preview_wayfire_sync(
    wf_path: &PathBuf,
    global_table: &copyr_hotkeys::GlobalShortcutTable,
) -> Result<()> {
    let (block, count) = render_wayfire_managed_block(global_table, "copyr")?;
    println!(
        "--- DRY RUN: Wayfire managed block ({count} bindings for {}) ---",
        wf_path.display()
    );
    println!("{block}");
    if wf_path.exists() {
        let existing = fs::read_to_string(wf_path)?;
        let conflicts = detect_wayfire_external_conflicts(&existing, global_table);
        if conflicts.is_empty() {
            println!("wayfire conflicts: none");
        } else {
            println!("wayfire existing conflicts ({}):", conflicts.len());
            for c in conflicts {
                println!(
                    "  - {} ({}) overlaps copyR {:?}",
                    c.existing_key, c.existing_binding, c.copyr_action
                );
            }
        }
    }
    Ok(())
}

fn run_wayfire_rollback(dry_run: bool) -> Result<()> {
    let Some(wf_path) = default_wayfire_ini_path() else {
        println!("wayfire.ini path not available");
        return Ok(());
    };
    if !wf_path.exists() {
        println!("wayfire.ini not found at {}", wf_path.display());
        return Ok(());
    }
    let existing = fs::read_to_string(&wf_path)?;
    let cleaned = remove_wayfire_managed_block(&existing);
    if existing == cleaned {
        println!("no copyR managed block found in {}", wf_path.display());
        return Ok(());
    }
    if dry_run {
        println!(
            "DRY RUN: would remove copyR managed block from {}",
            wf_path.display()
        );
        return Ok(());
    }
    let tmp = wf_path.with_extension("ini.copyr-rollback.tmp");
    fs::write(&tmp, cleaned)?;
    fs::rename(&tmp, &wf_path)?;
    println!("removed copyR managed block from {}", wf_path.display());
    Ok(())
}
