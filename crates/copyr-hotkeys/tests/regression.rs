//! Headless regression suite for `copyr-hotkeys`: parsing, conflict detection, dispatch, Wayfire.

use copyr_hotkeys::{
    default_app_shortcut_table, default_global_shortcut_table, detect_conflicts,
    detect_wayfire_external_conflicts, format_shortcut, merge_wayfire_ini, parse_shortcut,
    remove_wayfire_managed_block, render_wayfire_managed_block, resolve_app_action,
    set_action_shortcuts, shortcut_to_wayfire_binding, AppAction, DispatchResult, GlobalAction,
    HotkeyError, UiInputMode, MANAGED_BEGIN, MANAGED_END,
};

#[test]
fn shortcut_parser_normalizes_aliases_modifier_order_and_rejects_invalid_inputs() {
    let a = parse_shortcut("shift+ctrl+a").expect("parse");
    let b = parse_shortcut("Ctrl+Shift+A").expect("parse");
    assert_eq!(a, b);
    assert_eq!(format_shortcut(&a), "Ctrl+Shift+A");

    let super_v = parse_shortcut("Meta+v").expect("meta");
    assert_eq!(format_shortcut(&super_v), "Super+V");
    assert_eq!(
        shortcut_to_wayfire_binding(&super_v).expect("wf"),
        "<super> KEY_V"
    );

    let ret = parse_shortcut("Control+Return").expect("return");
    assert_eq!(format_shortcut(&ret), "Ctrl+Enter");

    let esc = parse_shortcut("Escape").expect("escape");
    assert_eq!(format_shortcut(&esc), "Esc");

    let print = parse_shortcut("Shift+Print").expect("print");
    assert_eq!(
        shortcut_to_wayfire_binding(&print).expect("wf print"),
        "<shift> KEY_SYSRQ | <shift> KEY_PRINT"
    );

    assert!(matches!(parse_shortcut(""), Err(HotkeyError::Empty)));
    assert!(matches!(
        parse_shortcut("Ctrl+Alt"),
        Err(HotkeyError::MissingPrimaryKey(_))
    ));
    assert!(matches!(
        parse_shortcut("Ctrl+UnknownKeyXYZ"),
        Err(HotkeyError::UnknownKey(_))
    ));
}

#[test]
fn conflict_detection_flags_duplicate_app_bindings_and_clears_when_resolved() {
    let base = default_app_shortcut_table();
    assert!(detect_conflicts(&base).is_empty());

    // Bind F2 onto ShowItemPreview as well -> conflict between EditItem and ShowItemPreview.
    let f2 = parse_shortcut("F2").unwrap();
    let conflicted = set_action_shortcuts(&base, AppAction::ShowItemPreview, vec![f2]);
    let conflicts = detect_conflicts(&conflicted);
    assert_eq!(conflicts.len(), 1);
    assert_eq!(conflicts[0].shortcut, f2);
    assert!(conflicts[0].actions.contains(&AppAction::EditItem));
    assert!(conflicts[0].actions.contains(&AppAction::ShowItemPreview));

    // Rebinding ShowItemPreview back to F7 resolves all conflicts.
    let f7 = parse_shortcut("F7").unwrap();
    let resolved = set_action_shortcuts(&conflicted, AppAction::ShowItemPreview, vec![f7]);
    assert!(detect_conflicts(&resolved).is_empty());
}

#[test]
fn multi_mode_dispatcher_isolates_search_inline_edit_tray_and_capture() {
    let table = default_app_shortcut_table();

    // SearchInput preserves Shift+letter typing while allowing Ctrl+C/V/Del to act on selected items (Bug #3).
    let search_mode = UiInputMode::SearchInput {
        has_filter_text: true,
    };
    assert_eq!(
        resolve_app_action(parse_shortcut("Ctrl+C").unwrap(), None, search_mode, &table),
        DispatchResult::Action(AppAction::CopySelectedItems)
    );
    assert_eq!(
        resolve_app_action(
            parse_shortcut("Shift+A").unwrap(),
            Some('A'),
            search_mode,
            &table
        ),
        DispatchResult::PassToInput
    );
    assert_eq!(
        resolve_app_action(parse_shortcut("Esc").unwrap(), None, search_mode, &table),
        DispatchResult::ClearFilter
    );
    assert_eq!(
        resolve_app_action(parse_shortcut("Down").unwrap(), None, search_mode, &table),
        DispatchResult::Unhandled
    );

    // InlineEdit only intercepts Esc (cancel) and F2/Ctrl+Enter (save).
    assert_eq!(
        resolve_app_action(
            parse_shortcut("Ctrl+Enter").unwrap(),
            None,
            UiInputMode::InlineEdit,
            &table
        ),
        DispatchResult::Action(AppAction::SaveEdit)
    );
    assert_eq!(
        resolve_app_action(
            parse_shortcut("F2").unwrap(),
            None,
            UiInputMode::InlineEdit,
            &table
        ),
        DispatchResult::Action(AppAction::SaveEdit)
    );
    assert_eq!(
        resolve_app_action(
            parse_shortcut("Enter").unwrap(),
            None,
            UiInputMode::InlineEdit,
            &table
        ),
        DispatchResult::PassToInput
    );

    // ListBrowse number_search=true turns digit '3' into StartTypeToSearch instead of QuickSelect.
    let num_search_mode = UiInputMode::ListBrowse {
        has_filter_text: false,
        number_search: true,
    };
    assert_eq!(
        resolve_app_action(
            parse_shortcut("3").unwrap(),
            Some('3'),
            num_search_mode,
            &table
        ),
        DispatchResult::StartTypeToSearch('3')
    );

    // ShortcutCapture intercepts any chord verbatim.
    let chord = parse_shortcut("Ctrl+Alt+S").unwrap();
    assert_eq!(
        resolve_app_action(chord, None, UiInputMode::ShortcutCapture, &table),
        DispatchResult::CaptureShortcut(chord)
    );
}

#[test]
fn wayfire_ini_merge_update_remove_preserves_every_user_line_byte_for_byte() {
    let original = "\
[core]
plugins = command expo move resize

# User custom commands
[command]
binding_terminal = <super> KEY_T
command_terminal = terminator-rust
binding_copyq_menu = <alt> KEY_S
command_copyq_menu = copyq menu

[autostart]
panel = m0-panel
";

    let mut table = default_global_shortcut_table();
    // Conflict detector flags legacy copyq <alt> KEY_S binding.
    let conflicts = detect_wayfire_external_conflicts(original, &table);
    assert!(conflicts
        .iter()
        .any(|c| c.existing_key == "binding_copyq_menu"));

    let (block1, _) = render_wayfire_managed_block(&table, "copyr").expect("render block");
    assert!(block1.contains("binding_copyr_record = <ctrl> <alt> KEY_R"));
    assert!(block1.contains("command_copyr_record = copyr record --autostart"));
    let merged1 = merge_wayfire_ini(original, &block1);
    assert!(merged1.contains(MANAGED_BEGIN));
    assert!(merged1.contains(MANAGED_END));
    assert!(merged1.contains("binding_terminal = <super> KEY_T"));
    assert!(merged1.contains("[autostart]\npanel = m0-panel\n"));

    // Merging twice with identical bindings is 100% idempotent.
    let merged2 = merge_wayfire_ini(&merged1, &block1);
    assert_eq!(merged1, merged2);

    // Updating one global shortcut updates strictly inside the managed block.
    table.insert(
        GlobalAction::ShowTrayMenu,
        vec![parse_shortcut("Alt+Q").unwrap()],
    );
    let (block2, _) = render_wayfire_managed_block(&table, "copyr").expect("render block 2");
    let updated = merge_wayfire_ini(&merged2, &block2);
    assert!(updated.contains("<alt> KEY_Q"));
    assert!(!updated.contains("binding_copyr_show_tray_menu = <alt> KEY_S"));

    // Removing managed block restores original user config cleanly.
    let removed = remove_wayfire_managed_block(&updated);
    assert!(!removed.contains(MANAGED_BEGIN));
    assert!(removed.contains("binding_terminal = <super> KEY_T"));
    assert!(removed.contains("panel = m0-panel"));
}
