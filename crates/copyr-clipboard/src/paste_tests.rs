use super::*;

#[test]
fn selects_ctrl_shift_v_for_terminals_and_ctrl_v_otherwise() {
    let plan = default_paste_plan();

    let term = ToplevelInfo {
        app_id: String::from("terminator-rust"),
        title: String::from("zsh"),
    };
    assert_eq!(
        choose_paste_shortcut(Some(&term), &plan.paste_ctrl_shift_v_apps),
        PasteShortcut::CtrlShiftV
    );

    let foot_upper = ToplevelInfo {
        app_id: String::from("Foot"),
        title: String::from("shell"),
    };
    assert_eq!(
        choose_paste_shortcut(Some(&foot_upper), &plan.paste_ctrl_shift_v_apps),
        PasteShortcut::CtrlShiftV
    );

    let browser = ToplevelInfo {
        app_id: String::from("firefox"),
        title: String::from("CopyQ"),
    };
    assert_eq!(
        choose_paste_shortcut(Some(&browser), &plan.paste_ctrl_shift_v_apps),
        PasteShortcut::CtrlV
    );

    assert_eq!(
        choose_paste_shortcut(None, &plan.paste_ctrl_shift_v_apps),
        PasteShortcut::CtrlV
    );
}

#[test]
fn disabled_auto_paste_returns_skipped_without_touching_wayland() {
    let mut plan = default_paste_plan();
    plan.activate_pastes = false;
    assert_eq!(
        execute_wayland_paste(&plan).expect("disabled paste"),
        PasteOutcome::SkippedDisabled
    );
}

#[test]
fn key_sequences_and_minimal_xkb_keymap_are_well_formed() {
    let (mask_v, keys_v) = key_sequence_for_shortcut(PasteShortcut::CtrlV);
    assert_eq!(mask_v, XKB_MOD_CTRL);
    assert_eq!(keys_v, vec![EVDEV_KEY_LEFTCTRL, EVDEV_KEY_V]);

    let (mask_sv, keys_sv) = key_sequence_for_shortcut(PasteShortcut::CtrlShiftV);
    assert_eq!(mask_sv, XKB_MOD_CTRL | XKB_MOD_SHIFT);
    assert_eq!(
        keys_sv,
        vec![EVDEV_KEY_LEFTCTRL, EVDEV_KEY_LEFTSHIFT, EVDEV_KEY_V]
    );

    let km = minimal_paste_xkb_keymap();
    assert_eq!(km.last(), Some(&0u8));
    let txt = std::str::from_utf8(&km[..km.len() - 1]).expect("utf8 keymap");
    assert!(txt.contains("<LCTL> = 37;"));
    assert!(txt.contains("<LFSH> = 50;"));
    assert!(txt.contains("<AB04> = 55;"));
}

#[test]
#[ignore = "queries live Wayland foreign-toplevel and probes virtual-keyboard keymap"]
fn live_wayland_queries_active_toplevel_cleanly() {
    let active = query_active_toplevel().expect("query zwlr_foreign_toplevel_manager_v1");
    eprintln!("live active Wayland toplevel: {active:?}");
    probe_virtual_keyboard_keymap().expect("probe zwp_virtual_keyboard_manager_v1 + XKB keymap");
}
