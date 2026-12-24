use copyr_config::default_app_shortcuts;

use super::*;

#[test]
fn parses_and_formats_copyq_shortcuts_with_roundtrip_idempotence() {
    let cases = [
        ("ctrl+shift+x", "Ctrl+Shift+X"),
        ("alt+s", "Alt+S"),
        ("meta+v", "Super+V"),
        ("Shift+F10", "Shift+F10"),
        ("delete", "Del"),
        ("ctrl+home", "Ctrl+Home"),
        ("ctrl+end", "Ctrl+End"),
        ("shift+sysrq", "Shift+Print"),
        ("return", "Enter"),
        ("escape", "Esc"),
        ("Ctrl++", "Ctrl+Plus"),
        ("Ctrl+Plus", "Ctrl+Plus"),
        ("+", "Plus"),
    ];
    for (input, expected) in cases {
        let parsed = parse_shortcut(input).unwrap_or_else(|e| panic!("parse '{input}': {e}"));
        let formatted = format_shortcut(&parsed);
        assert_eq!(formatted, expected);
        assert_eq!(parse_shortcut(&formatted).expect("reparse"), parsed);
    }

    assert_eq!(parse_shortcut(""), Err(HotkeyError::Empty));
    assert!(matches!(
        parse_shortcut("Ctrl+Shift"),
        Err(HotkeyError::MissingPrimaryKey(_))
    ));
    assert!(matches!(
        parse_shortcut("Ctrl+A+B"),
        Err(HotkeyError::MultiplePrimaryKeys(_))
    ));
    assert!(matches!(
        parse_shortcut("Ctrl+NoSuchKey"),
        Err(HotkeyError::UnknownKey(_))
    ));
}

#[test]
fn maps_xkb_keysyms_to_canonical_keycodes() {
    assert_eq!(key_from_xkb_keysym(0xFF0D), Some(KeyCode::Enter));
    assert_eq!(key_from_xkb_keysym(0xFF1B), Some(KeyCode::Esc));
    assert_eq!(key_from_xkb_keysym(0xFFBF), Some(KeyCode::F2));
    assert_eq!(key_from_xkb_keysym(0xFFC1), Some(KeyCode::F4));
    assert_eq!(key_from_xkb_keysym(0xFFC4), Some(KeyCode::F7));
    assert_eq!(key_from_xkb_keysym(0xFFFF), Some(KeyCode::Del));
    assert_eq!(key_from_xkb_keysym(b'v' as u32), Some(KeyCode::Char('V')));
}

#[test]
fn default_app_table_aligns_with_copyr_config_and_has_zero_conflicts() {
    let default_cfg = default_app_shortcuts();
    let (table, warnings) = app_table_from_config(&default_cfg);
    assert!(warnings.is_empty(), "unexpected warnings: {warnings:?}");
    assert!(detect_conflicts(&table).is_empty());
    assert_eq!(app_table_to_config(&table), default_cfg);

    // Introducing a duplicate shortcut is caught immediately.
    let f2 = parse_shortcut("F2").expect("F2");
    let conflicted = set_action_shortcuts(&table, AppAction::ShowItemPreview, vec![f2]);
    let conflicts = detect_conflicts(&conflicted);
    assert_eq!(conflicts.len(), 1);
    assert_eq!(conflicts[0].shortcut, f2);
    assert!(conflicts[0].actions.contains(&AppAction::EditItem));
    assert!(conflicts[0].actions.contains(&AppAction::ShowItemPreview));
}

#[test]
fn dispatches_actions_safely_across_all_ui_input_modes() {
    let table = default_app_shortcut_table();
    let del = parse_shortcut("Del").expect("Del");
    let ctrl_q = parse_shortcut("Ctrl+Q").expect("Ctrl+Q");
    let f2 = parse_shortcut("F2").expect("F2");
    let ctrl_enter = parse_shortcut("Ctrl+Enter").expect("Ctrl+Enter");
    let esc = parse_shortcut("Esc").expect("Esc");
    let f7 = parse_shortcut("F7").expect("F7");
    let ctrl_shift_x = parse_shortcut("Ctrl+Shift+X").expect("Ctrl+Shift+X");
    let key_r = parse_shortcut("R").expect("R");
    let key_3 = parse_shortcut("3").expect("3");

    // 1. InlineEdit isolates Del and Ctrl+Q from list/app actions; F2 & Ctrl+Enter save; Esc cancels.
    assert_eq!(
        resolve_app_action(del, None, UiInputMode::InlineEdit, &table),
        DispatchResult::PassToInput
    );
    assert_eq!(
        resolve_app_action(ctrl_q, None, UiInputMode::InlineEdit, &table),
        DispatchResult::PassToInput
    );
    assert_eq!(
        resolve_app_action(f2, None, UiInputMode::InlineEdit, &table),
        DispatchResult::Action(AppAction::SaveEdit)
    );
    assert_eq!(
        resolve_app_action(ctrl_enter, None, UiInputMode::InlineEdit, &table),
        DispatchResult::Action(AppAction::SaveEdit)
    );
    assert_eq!(
        resolve_app_action(esc, None, UiInputMode::InlineEdit, &table),
        DispatchResult::Action(AppAction::CancelOrHide)
    );

    // 2. SearchInput: Esc clears filter first, then hides; Del & Ctrl+C/V work on selected item; F7 toggles preview.
    assert_eq!(
        resolve_app_action(
            esc,
            None,
            UiInputMode::SearchInput {
                has_filter_text: true
            },
            &table
        ),
        DispatchResult::ClearFilter
    );
    assert_eq!(
        resolve_app_action(
            esc,
            None,
            UiInputMode::SearchInput {
                has_filter_text: false
            },
            &table
        ),
        DispatchResult::Action(AppAction::CancelOrHide)
    );
    assert_eq!(
        resolve_app_action(
            del,
            None,
            UiInputMode::SearchInput {
                has_filter_text: true
            },
            &table
        ),
        DispatchResult::Action(AppAction::DeleteItem)
    );
    let ctrl_c = parse_shortcut("Ctrl+C").expect("Ctrl+C");
    assert_eq!(
        resolve_app_action(
            ctrl_c,
            None,
            UiInputMode::SearchInput {
                has_filter_text: true
            },
            &table
        ),
        DispatchResult::Action(AppAction::CopySelectedItems)
    );
    assert_eq!(
        resolve_app_action(
            f7,
            None,
            UiInputMode::SearchInput {
                has_filter_text: true
            },
            &table
        ),
        DispatchResult::Action(AppAction::ShowItemPreview)
    );

    // 3. ListBrowse: bound actions, type-to-search, and 1..9 quick select.
    let browse = UiInputMode::ListBrowse {
        has_filter_text: false,
        number_search: false,
    };
    assert_eq!(
        resolve_app_action(ctrl_shift_x, None, browse, &table),
        DispatchResult::Action(AppAction::ToggleClipboardStoring)
    );
    assert_eq!(
        resolve_app_action(key_r, Some('r'), browse, &table),
        DispatchResult::StartTypeToSearch('r')
    );
    assert_eq!(
        resolve_app_action(key_3, Some('3'), browse, &table),
        DispatchResult::Action(AppAction::QuickSelect(3))
    );

    // 4. TrayMenu & ShortcutCapture.
    assert_eq!(
        resolve_app_action(key_3, Some('3'), UiInputMode::TrayMenu, &table),
        DispatchResult::Action(AppAction::QuickSelect(3))
    );
    assert_eq!(
        resolve_app_action(ctrl_q, None, UiInputMode::ShortcutCapture, &table),
        DispatchResult::CaptureShortcut(ctrl_q)
    );
}
