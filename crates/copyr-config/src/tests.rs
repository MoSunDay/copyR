use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use super::*;

static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

fn temp_config_path(label: &str) -> PathBuf {
    let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let dir = std::env::temp_dir().join(format!("copyr-config-test-{label}-{pid}-{seq}"));
    let _ = fs::remove_dir_all(&dir);
    dir.join("config.toml")
}

#[test]
fn atomic_save_and_load_roundtrip_preserves_all_fields() {
    let path = temp_config_path("roundtrip");
    let mut cfg = default_config();
    cfg.history.max_items = 350;
    cfg.tray.tray_items = 12;
    cfg.shortcuts.global.insert(
        String::from("screenshot"),
        vec![String::from("Shift+Print")],
    );

    save_config_atomic(&path, &cfg).expect("atomic save");
    let loaded = load_config(&path).expect("load saved config");
    assert_eq!(loaded, cfg);

    let _ = fs::remove_dir_all(path.parent().expect("parent"));
}

#[test]
fn missing_file_returns_defaults_and_partial_toml_fills_gaps() {
    let missing = temp_config_path("missing");
    let loaded = load_config(&missing).expect("missing file yields default");
    assert_eq!(loaded, default_config());

    let partial = r#"
[history]
max_items = 999999

[shortcuts.global]
menu = ["Super+C"]
"#;
    let parsed = parse_config_str(partial, &missing).expect("parse partial");
    assert_eq!(parsed.history.max_items, 10_000);
    assert_eq!(
        parsed.shortcuts.global.get("menu"),
        Some(&vec![String::from("Super+C")])
    );
    // Missing known keys are filled from CopyQ defaults.
    assert_eq!(
        parsed.shortcuts.global.get("toggle"),
        Some(&vec![String::from("Super+V")])
    );
    assert_eq!(
        parsed.shortcuts.app.get("edit"),
        Some(&vec![String::from("F2")])
    );
}

#[test]
fn corrupted_toml_returns_error_without_overwriting_user_file() {
    let path = temp_config_path("corrupt");
    fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
    let broken = "[history\nmax_items = ???\n";
    fs::write(&path, broken).expect("write broken");

    let (fallback, err) = load_config_or_default(&path);
    assert!(matches!(err, Some(ConfigError::Parse { .. })));
    assert_eq!(fallback, default_config());
    assert_eq!(fs::read_to_string(&path).expect("read intact"), broken);

    let _ = fs::remove_dir_all(path.parent().expect("parent"));
}

#[test]
fn imports_copyq_conf_and_commands_ini_accurately() {
    let sample_conf = r#"
[Options]
activate_closes=true
activate_focuses=true
activate_pastes=false
activate_item_with_single_click=true
close_on_unfocus=true
close_on_unfocus_delay_ms=350
maxitems=250
move=true
row_index_from_one=true
filter_case_insensitive=true
tray_items=8
tray_images=true
tray_item_paste=true
disable_tray=false

[Shortcuts]
commands=f6
copy_selected_items=ctrl+c
delete_item=del
edit=f2
exit=ctrl+q
find_items=ctrl+g
item-menu=shift+f10
move_down=
move_to_bottom=ctrl+end
move_to_top=ctrl+home
move_up=
new=ctrl+n
new_tab=ctrl+t
next_tab=\x2192
paste_selected_items=ctrl+v
preferences=ctrl+p
process_manager=ctrl+shift+z
show_clipboard_content=ctrl+shift+c
show_item_content=f4
show_item_preview=f7
toggle_clipboard_storing=ctrl+shift+x
"#;

    let sample_commands = r#"
[Commands]
1\Command=copyq: plugins.itempinned.pin()
1\InMenu=true
1\InternalId=copyq_pinned_pin
8\Command=copyq: toggle()
8\GlobalShortcut=meta+v
8\InternalId=copyq_global_toggle
8\IsGlobalShortcut=true
11\Command=copyq: menu()
11\GlobalShortcut=alt+s
11\InternalId=copyq_global_menu
11\IsGlobalShortcut=true
12\Command="copyq: screenshotSelect()"
12\GlobalShortcut=ctrl+alt+a, shift+print
12\InternalId=copyq_global_screenshot
12\IsGlobalShortcut=true
size=12
"#;

    let res = import_from_copyq_str(&default_config(), Some(sample_conf), Some(sample_commands));
    assert_eq!(res.config.history.max_items, 250);
    assert!(!res.config.behavior.activate_pastes);
    assert!(res.config.behavior.activate_single_click);
    assert_eq!(res.config.behavior.close_on_unfocus_delay_ms, 350);
    assert_eq!(res.config.tray.tray_items, 8);

    assert_eq!(
        res.config.shortcuts.app.get("item_menu"),
        Some(&vec![String::from("Shift+F10")])
    );
    assert_eq!(
        res.config.shortcuts.app.get("toggle_clipboard_storing"),
        Some(&vec![String::from("Ctrl+Shift+X")])
    );
    assert_eq!(res.config.shortcuts.app.get("move_up"), Some(&vec![]));

    assert_eq!(
        res.config.shortcuts.global.get("menu"),
        Some(&vec![String::from("Alt+S")])
    );
    assert_eq!(
        res.config.shortcuts.global.get("toggle"),
        Some(&vec![String::from("Super+V")])
    );
    assert_eq!(
        res.config.shortcuts.global.get("screenshot"),
        Some(&vec![
            String::from("Ctrl+Alt+A"),
            String::from("Shift+Print")
        ])
    );

    assert!(res
        .report
        .skipped_keys
        .contains(&String::from("Shortcuts.new_tab")));
    assert!(res
        .report
        .skipped_keys
        .contains(&String::from("Shortcuts.commands")));
    assert!(res
        .report
        .skipped_keys
        .contains(&String::from("Shortcuts.process_manager")));
}

#[test]
fn video_config_defaults_backward_compat_and_clamping() {
    let missing = temp_config_path("video_compat");
    let legacy_toml = r#"
schema_version = 1

[history]
max_items = 200

[screenshot]
record_to_history = true
"#;
    let parsed = parse_config_str(legacy_toml, &missing).expect("legacy v1 loads cleanly");
    assert_eq!(parsed.video, default_video_config());
    assert_eq!(
        parsed.shortcuts.global.get("record"),
        Some(&vec![String::from("Ctrl+Alt+R")])
    );

    let out_of_range = r#"
[video]
fps = 999
crf = 2
max_duration_secs = 999999
encoder = "unknown_backend"
"#;
    let clamped = parse_config_str(out_of_range, &missing).expect("clamp video bounds");
    assert_eq!(clamped.video.fps, 60);
    assert_eq!(clamped.video.crf, 14);
    assert_eq!(clamped.video.max_duration_secs, 3600);
    assert_eq!(clamped.video.encoder, "auto");
}
