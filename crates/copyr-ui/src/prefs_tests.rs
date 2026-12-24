use copyr_config::{default_config, import_from_copyq_str};
use copyr_hotkeys::{parse_shortcut, AppAction, GlobalAction};
use tiny_skia::Pixmap;

use super::*;

#[test]
fn prefs_workflow_filters_records_detects_conflicts_and_saves_config() {
    let base = default_config();
    let s0 = init_prefs_state(
        &base,
        String::from("Wayfire 自动热同步（~/.config/wayfire.ini）"),
        String::from("1.2 MiB"),
    );

    // 1. Filter shortcuts by Chinese label or key string.
    let (s1, _) = reduce_prefs_event(&s0, PrefsEvent::FilterPushChar('截'));
    let (s1, _) = reduce_prefs_event(&s1, PrefsEvent::FilterPushChar('图'));
    assert_eq!(filtered_global_rows(&s1).len(), 2);
    assert!(filtered_app_rows(&s1).is_empty());

    let (s2, _) = reduce_prefs_event(&s1, PrefsEvent::FilterClear);
    assert_eq!(filtered_global_rows(&s2).len(), 13);

    // 2. Open capture modal on ShowItemPreview and record F2 (conflicts with EditItem!).
    let (s3, _) = reduce_prefs_event(
        &s2,
        PrefsEvent::OpenCapture {
            target: ShortcutTarget::App(AppAction::ShowItemPreview),
            slot_index: Some(0),
        },
    );
    assert!(s3.capture.is_some());
    let f2 = parse_shortcut("F2").unwrap();
    let (s4, _) = reduce_prefs_event(&s3, PrefsEvent::CaptureKey(f2));
    let (s5, _) = reduce_prefs_event(&s4, PrefsEvent::CaptureConfirm);
    assert!(s5.capture.is_none());
    assert!(s5.dirty);

    // Conflict must be flagged live on both EditItem and ShowItemPreview rows.
    let (app_conflicts, glob_conflicts) = all_shortcut_conflicts(&s5);
    assert_eq!(app_conflicts.len(), 1);
    assert!(glob_conflicts.is_empty());
    let preview_row = filtered_app_rows(&s5)
        .into_iter()
        .find(|r| r.target == ShortcutTarget::App(AppAction::ShowItemPreview))
        .unwrap();
    assert!(!preview_row.conflict_labels.is_empty());

    // 3. Resolve conflict by re-recording F8, then add a second global shortcut for screenshot.
    let (s6, _) = reduce_prefs_event(
        &s5,
        PrefsEvent::OpenCapture {
            target: ShortcutTarget::App(AppAction::ShowItemPreview),
            slot_index: Some(0),
        },
    );
    let (s6, _) = reduce_prefs_event(&s6, PrefsEvent::CaptureKey(parse_shortcut("F8").unwrap()));
    let (s6, _) = reduce_prefs_event(&s6, PrefsEvent::CaptureConfirm);
    assert!(all_shortcut_conflicts(&s6).0.is_empty());

    let (s7, _) = reduce_prefs_event(
        &s6,
        PrefsEvent::OpenCapture {
            target: ShortcutTarget::Global(GlobalAction::TakeScreenshot),
            slot_index: None,
        },
    );
    let (s7, _) = reduce_prefs_event(
        &s7,
        PrefsEvent::CaptureKey(parse_shortcut("Shift+Print").unwrap()),
    );
    let (s7, _) = reduce_prefs_event(&s7, PrefsEvent::CaptureConfirm);

    // 4. Save produces updated CopyrConfig ready for atomic write & Wayfire sync.
    let (s8, cmd) = reduce_prefs_event(&s7, PrefsEvent::RequestSave);
    assert!(!s8.dirty);
    match cmd {
        Some(PrefsCommand::SaveAndApply(saved)) => {
            assert_eq!(
                saved.shortcuts.app.get("show_item_preview"),
                Some(&vec![String::from("F8")])
            );
            assert_eq!(
                saved.shortcuts.global.get("screenshot"),
                Some(&vec![
                    String::from("Ctrl+Alt+A"),
                    String::from("Shift+Print")
                ])
            );
        }
        other => panic!("expected SaveAndApply, got {other:?}"),
    }

    // 5. Restore CopyQ defaults resets F8 back to F7.
    let (s9, _) = reduce_prefs_event(&s8, PrefsEvent::RestoreCopyqDefaults);
    let restored = build_saved_config(&s9);
    assert_eq!(
        restored.shortcuts.app.get("show_item_preview"),
        Some(&vec![String::from("F7")])
    );

    // 6. Apply imported CopyQ config updates tables cleanly.
    let imported = import_from_copyq_str(
        &default_config(),
        Some("[Options]\nmaxitems=333\n"),
        Some("[Commands]\n1\\IsGlobalShortcut=true\n1\\InternalId=copyq_global_menu\n1\\GlobalShortcut=alt+q\n"),
    );
    let (s10, _) = reduce_prefs_event(
        &s9,
        PrefsEvent::ApplyImportedConfig {
            config: Box::new(imported.config),
            summary: String::from("已导入"),
        },
    );
    let final_cfg = build_saved_config(&s10);
    assert_eq!(final_cfg.history.max_items, 333);
    assert_eq!(
        final_cfg.shortcuts.global.get("menu"),
        Some(&vec![String::from("Alt+Q")])
    );
}

#[test]
fn renders_all_three_tabs_and_capture_modal_at_1_5x_hidpi_with_hit_targets() {
    let mut state = init_prefs_state(
        &default_config(),
        String::from("Wayfire 自动热同步"),
        String::from("4.8 MiB"),
    );
    let scale = 1.5f32;
    let w = 680.0f32;
    let h = 520.0f32;
    let mut pixmap = Pixmap::new((w * scale) as u32, (h * scale) as u32).expect("pixmap");

    for tab in [
        PrefsTab::General,
        PrefsTab::HistoryAndScreenshot,
        PrefsTab::Shortcuts,
    ] {
        state.tab = tab;
        let hits = render_prefs_window(&mut pixmap, w, h, scale, &state);
        assert!(
            hits.len() >= 8,
            "tab {tab:?} should emit interactive hit targets"
        );
        // Verify Save button hit target responds to hit_test.
        let save_hit = hits
            .iter()
            .find(|t| t.event == PrefsEvent::RequestSave)
            .expect("save button hit");
        let cx = save_hit.rect.x + save_hit.rect.w * 0.5;
        let cy = save_hit.rect.y + save_hit.rect.h * 0.5;
        assert_eq!(hit_test(&hits, cx, cy), Some(PrefsEvent::RequestSave));
    }

    // Open capture modal and verify modal isolates hit targets.
    let (with_modal, _) = reduce_prefs_event(
        &state,
        PrefsEvent::OpenCapture {
            target: ShortcutTarget::Global(GlobalAction::ShowTrayMenu),
            slot_index: Some(0),
        },
    );
    let modal_hits = render_prefs_window(&mut pixmap, w, h, scale, &with_modal);
    assert_eq!(modal_hits.len(), 2);
    assert!(modal_hits
        .iter()
        .any(|t| t.event == PrefsEvent::CaptureConfirm));
    assert!(modal_hits
        .iter()
        .any(|t| t.event == PrefsEvent::CaptureCancel));

    // IME multi-char filter push and clamped scroll must keep header tabs clear of overflow.
    let (s_ime, _) = reduce_prefs_event(&state, PrefsEvent::FilterPushStr(String::from("录屏")));
    assert_eq!(s_ime.shortcut_filter, "录屏");
    let (s_tab, _) = reduce_prefs_event(
        &state,
        PrefsEvent::SelectTab(PrefsTab::HistoryAndScreenshot),
    );
    let (s_scrolled, _) = reduce_prefs_event(&s_tab, PrefsEvent::ScrollBy(99_999.0));
    assert!(s_scrolled.scroll_y <= 400.0);
    let hits_scrolled = render_prefs_window(&mut pixmap, w, h, scale, &s_scrolled);
    let gen_tab = hits_scrolled
        .iter()
        .find(|t| t.event == PrefsEvent::SelectTab(PrefsTab::General))
        .expect("general tab hit");
    assert_eq!(
        hit_test(
            &hits_scrolled,
            gen_tab.rect.x + gen_tab.rect.w * 0.5,
            gen_tab.rect.y + gen_tab.rect.h * 0.5,
        ),
        Some(PrefsEvent::SelectTab(PrefsTab::General))
    );

    // Bug #8: CaptureClearPending + CaptureConfirm removes the existing shortcut binding.
    let (cleared_modal, _) = reduce_prefs_event(&with_modal, PrefsEvent::CaptureClearPending);
    let (unbound_state, _) = reduce_prefs_event(&cleared_modal, PrefsEvent::CaptureConfirm);
    assert!(unbound_state.dirty);
    assert!(unbound_state
        .global_table
        .get(&GlobalAction::ShowTrayMenu)
        .is_none_or(|v| v.is_empty()));

    // Bug #28: WindowResized updates max scroll limit for shorter windows.
    let (short_win, _) = reduce_prefs_event(&s_tab, PrefsEvent::WindowResized { height: 320.0 });
    let (short_scroll, _) = reduce_prefs_event(&short_win, PrefsEvent::ScrollBy(99_999.0));
    assert!(short_scroll.scroll_y > s_scrolled.scroll_y);
}
