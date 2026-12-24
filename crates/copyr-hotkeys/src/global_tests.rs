use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use copyr_config::default_global_shortcuts;

use super::*;

static SEQ: AtomicU64 = AtomicU64::new(0);

fn temp_wayfire_ini(label: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir =
        std::env::temp_dir().join(format!("copyr-wf-test-{label}-{}-{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    dir.join("wayfire.ini")
}

#[test]
fn global_table_roundtrips_with_config_and_renders_wayfire_syntax() {
    let cfg = default_global_shortcuts();
    let (table, warnings) = global_table_from_config(&cfg);
    assert!(warnings.is_empty());
    assert!(detect_conflicts(&table).is_empty());
    assert_eq!(global_table_to_config(&table), cfg);

    assert_eq!(
        shortcut_to_wayfire_binding(&parse_shortcut("Alt+S").unwrap()).unwrap(),
        "<alt> KEY_S"
    );
    assert_eq!(
        shortcut_to_wayfire_binding(&parse_shortcut("Super+V").unwrap()).unwrap(),
        "<super> KEY_V"
    );
    assert_eq!(
        shortcut_to_wayfire_binding(&parse_shortcut("Ctrl+Alt+A").unwrap()).unwrap(),
        "<ctrl> <alt> KEY_A"
    );
    assert_eq!(
        shortcut_to_wayfire_binding(&parse_shortcut("Shift+Print").unwrap()).unwrap(),
        "<shift> KEY_SYSRQ | <shift> KEY_PRINT"
    );

    let (block, count) = render_wayfire_managed_block(&table, "copyr").expect("render block");
    assert_eq!(count, 4);
    assert!(block.contains("binding_copyr_menu = <alt> KEY_S"));
    assert!(block.contains("command_copyr_menu = copyr menu --autostart"));
    assert!(block.contains("binding_copyr_toggle = <super> KEY_V"));
    assert!(block.contains("binding_copyr_screenshot = <ctrl> <alt> KEY_A"));
    assert!(block.contains("binding_copyr_record = <ctrl> <alt> KEY_R"));
    assert!(block.contains("command_copyr_record = copyr record --autostart"));
}

#[test]
fn merges_wayfire_ini_idempotently_detects_legacy_conflicts_and_removes_cleanly() {
    let original = "\
[core]
plugins = blur command autostart

[command]
# Existing desktop bindings
binding_launcher = <super> KEY_R
command_launcher = m0-launcher
binding_copyq_menu = <alt> KEY_S
command_copyq_menu = copyq menu
binding_screenshot_clip = <ctrl> <alt> KEY_A | <shift> KEY_SYSRQ
command_screenshot_clip = grim -g \"$(slurp)\" - | wl-copy

[autostart]
panel = m0-panel
";

    let table = default_global_shortcut_table();
    let conflicts = detect_wayfire_external_conflicts(original, &table);
    assert_eq!(conflicts.len(), 2);
    assert!(conflicts
        .iter()
        .any(|c| c.existing_key == "binding_copyq_menu"
            && c.copyr_action == GlobalAction::ShowTrayMenu));
    assert!(conflicts
        .iter()
        .any(|c| c.existing_key == "binding_screenshot_clip"
            && c.copyr_action == GlobalAction::TakeScreenshot));

    let (block, _) = render_wayfire_managed_block(&table, "/home/m/.local/bin/copyr").unwrap();
    let merged_once = merge_wayfire_ini(original, &block);
    let merged_twice = merge_wayfire_ini(&merged_once, &block);
    assert_eq!(
        merged_once, merged_twice,
        "merge must be strictly idempotent"
    );

    // Unrelated sections and comments stay intact.
    assert!(merged_once.contains("[core]\nplugins = blur command autostart"));
    assert!(merged_once.contains("[autostart]\npanel = m0-panel"));
    assert!(merged_once.find(MANAGED_END).unwrap() < merged_once.find("[autostart]").unwrap());

    // Conflicts check ignores lines inside our own managed block.
    let conflicts_after = detect_wayfire_external_conflicts(&merged_once, &table);
    assert_eq!(conflicts_after.len(), 2);

    // Rollback removes our block cleanly, restoring the exact original file.
    let rolled_back = remove_wayfire_managed_block(&merged_once);
    assert_eq!(rolled_back, original);
}

#[test]
fn sync_wayfire_ini_file_writes_atomically_and_reports_no_change_on_repeat() {
    let ini_path = temp_wayfire_ini("atomic");
    fs::write(
        &ini_path,
        "[core]\nxwayland = true\n\n[command]\nbinding_term = <super> KEY_T\n",
    )
    .expect("seed ini");

    let table = default_global_shortcut_table();
    let r1 = sync_wayfire_ini_file(&ini_path, &table, "copyr").expect("first sync");
    assert!(r1.changed);
    assert_eq!(r1.active_bindings, 4);
    assert!(r1.external_conflicts.is_empty());

    let r2 = sync_wayfire_ini_file(&ini_path, &table, "copyr").expect("second sync");
    assert!(!r2.changed);

    let updated_table = set_action_shortcuts(
        &table,
        GlobalAction::ShowTrayMenu,
        vec![parse_shortcut("Alt+C").unwrap()],
    );
    let r3 = sync_wayfire_ini_file(&ini_path, &updated_table, "copyr").expect("third sync");
    assert!(r3.changed);
    let final_text = fs::read_to_string(&ini_path).expect("read final");
    assert!(final_text.contains("binding_copyr_menu = <alt> KEY_C"));
    assert!(!final_text.contains("binding_copyr_menu = <alt> KEY_S"));

    let hints = manual_compositor_hints(&updated_table, "copyr");
    assert_eq!(hints.len(), global_action_catalog().len());
    assert!(backend_status_label(&GlobalHotkeyBackend::ManualCompositorIpc).contains("CLI"));

    let _ = fs::remove_dir_all(ini_path.parent().expect("parent"));
}

#[test]
fn wayfire_conflict_detector_normalizes_reordered_modifiers() {
    let ini_path = temp_wayfire_ini("reordered-mods");
    fs::write(
        &ini_path,
        "[command]\nbinding_other = <alt><ctrl> KEY_A # inline comment\ncommand_other = echo hi\n",
    )
    .expect("seed ini");

    let table = default_global_shortcut_table();
    let res = sync_wayfire_ini_file(&ini_path, &table, "/opt/my apps/copyr").expect("sync");
    assert!(
        !res.external_conflicts.is_empty(),
        "expected adjacent <alt><ctrl> KEY_A # comment to conflict with copyR <ctrl> <alt> KEY_A"
    );
    let written = fs::read_to_string(&ini_path).expect("read written");
    assert!(
        written.contains("'/opt/my apps/copyr'"),
        "expected bin path with spaces to be shell-quoted in wayfire.ini"
    );
    let _ = fs::remove_dir_all(ini_path.parent().expect("parent"));
}
