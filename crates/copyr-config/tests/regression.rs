//! Headless regression suite for `copyr-config`: TOML normalization, atomicity, and CopyQ import.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use copyr_config::{
    default_config, import_from_copyq_files, import_from_copyq_str, load_config,
    load_config_or_default, normalize_config, normalize_copyq_shortcut, parse_config_str,
    save_config_atomic, serialize_config, ConfigError, CONFIG_SCHEMA_VERSION,
};

static SEQ: AtomicU64 = AtomicU64::new(0);

fn temp_cfg_dir(label: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir =
        std::env::temp_dir().join(format!("copyr-cfg-reg-{label}-{}-{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    dir
}

#[test]
fn normalize_clamps_extreme_values_and_roundtrips_cleanly() {
    let mut cfg = default_config();
    cfg.schema_version = 0;
    cfg.history.max_items = 99_999;
    cfg.tray.tray_items = 0;
    cfg.behavior.window_width = 50;
    cfg.behavior.window_height = 99_999;

    let norm = normalize_config(cfg);
    assert_eq!(norm.schema_version, CONFIG_SCHEMA_VERSION);
    assert_eq!(norm.history.max_items, 10_000);
    assert_eq!(norm.tray.tray_items, 1);
    assert_eq!(norm.behavior.window_width, 320);
    assert_eq!(norm.behavior.window_height, 2160);

    let toml_text = serialize_config(&norm).expect("serialize");
    let reparsed = parse_config_str(&toml_text, Path::new("config.toml")).expect("reparse");
    assert_eq!(reparsed, norm);
}

#[test]
fn atomic_save_leaves_no_tmp_and_partial_or_corrupt_files_behave_safely() {
    let dir = temp_cfg_dir("atomic");
    let path = dir.join("config.toml");

    let mut cfg = default_config();
    cfg.history.max_items = 350;
    cfg.screenshot.dim_background = false;
    save_config_atomic(&path, &cfg).expect("atomic save");

    // Verify no leftover temp files in directory.
    let entries: Vec<_> = fs::read_dir(&dir)
        .expect("read dir")
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(entries, vec![String::from("config.toml")]);
    assert_eq!(load_config(&path).expect("load"), cfg);

    // Partial TOML fills missing sections with defaults.
    fs::write(&path, "[history]\nmax_items = 123\n").expect("write partial");
    let partial = load_config(&path).expect("load partial");
    assert_eq!(partial.history.max_items, 123);
    assert!(partial.behavior.activate_pastes);

    // Corrupted TOML yields error on load_config and safe fallback without overwriting on load_config_or_default.
    let broken = "[[[broken toml";
    fs::write(&path, broken).expect("write broken");
    assert!(matches!(load_config(&path), Err(ConfigError::Parse { .. })));
    let (fallback, warning) = load_config_or_default(&path);
    assert!(warning.is_some());
    assert_eq!(fallback, default_config());
    assert_eq!(fs::read_to_string(&path).expect("untouched"), broken);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn realistic_copyq_conf_and_commands_ini_import_matches_daily_workflow() {
    let conf = r#"
[General]
plugin_priority=itemimage, itemtext

[Options]
maxitems=250
move=true
tray_items=9
tray_images=true
tray_item_paste=true
activate_closes=true
activate_focuses=true
activate_pastes=true
close_on_unfocus=true
close_on_unfocus_delay_ms=150
row_index_from_one=true
number_search=false

[Shortcuts]
edit=F2
new=Ctrl+N
show_item_content=F4
show_item_preview=F7
delete_item=Del, Shift+Del
move_up=Ctrl+Up
move_down=Ctrl+Down
toggle_clipboard_storing=Ctrl+Shift+X
preferences=Ctrl+P
"#;

    let commands = r#"
[Commands]
1\Name=Show Tray Menu
1\Command=copyq: menu()
1\GlobalShortcut=alt+s
1\IsGlobalShortcut=true

2\Name=Toggle Main Window
2\Command=copyq: toggle()
2\GlobalShortcut=meta+v
2\IsGlobalShortcut=true

3\Name=Screenshot Region
3\Command=copyq: screenshotSelect()
3\GlobalShortcut=ctrl+alt+a, shift+print
3\IsGlobalShortcut=true

4\Name=Unsupported Script Ignored
4\Command=copyq: popup("hello")
4\GlobalShortcut=ctrl+alt+z
4\IsGlobalShortcut=true
size=4
"#;

    let res = import_from_copyq_str(&default_config(), Some(conf), Some(commands));
    assert_eq!(res.config.history.max_items, 250);
    assert_eq!(res.config.tray.tray_items, 9);
    assert!(res.config.tray.tray_images);
    assert!(res.config.behavior.close_on_unfocus);
    assert!(res.config.behavior.row_index_from_one);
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

    // File-based importer gracefully skips missing files too.
    let dir = temp_cfg_dir("copyq-files");
    let conf_path = dir.join("copyq.conf");
    let cmds_path = dir.join("missing-commands.ini");
    fs::write(&conf_path, conf).expect("write conf");
    let file_res =
        import_from_copyq_files(&default_config(), &conf_path, &cmds_path).expect("import files");
    assert_eq!(file_res.config.history.max_items, 250);
    assert_eq!(
        normalize_copyq_shortcut("meta+shift+return"),
        Some(String::from("Super+Shift+Enter"))
    );

    let _ = fs::remove_dir_all(&dir);
}
