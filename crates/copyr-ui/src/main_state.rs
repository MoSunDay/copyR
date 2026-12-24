//! Pure functional top-level reducer for CopyQ-style main history window, preview, and modals.

use copyr_core::{ClipboardItem, HistoryState, ItemContent};
use copyr_hotkeys::AppShortcutTable;

use crate::main_key_state::{
    cancel_inline_edit, commit_inline_edit, enter_new_item_editor, enter_row_editor,
    max_scroll_for_viewport, reduce_key_press,
};
use crate::main_model::{is_inline_editing, visible_items, MainCommand, MainEvent, MainViewState};
use crate::main_overlays::{
    apply_context_menu_action, ContextMenuState, DetailModal, PreviewZoomMode,
};
use crate::main_preview_render::max_preview_scroll;

/// Pure state transition for the main history window.
pub fn reduce_main_event(
    state: &MainViewState,
    history: &HistoryState,
    event: MainEvent,
    table: &AppShortcutTable,
) -> (MainViewState, Option<MainCommand>) {
    let mut next = state.clone();
    let filtered = visible_items(&next, history);
    if !filtered.is_empty() && next.selected_pos >= filtered.len() {
        next.selected_pos = filtered.len() - 1;
    }

    match event {
        MainEvent::KeyPressed {
            shortcut,
            typed_char,
        } => reduce_key_press(next, history, shortcut, typed_char, table),
        MainEvent::ClickRow {
            filtered_idx,
            ctrl_held,
            shift_held,
            double_click,
        } => reduce_click_row(
            next,
            &filtered,
            filtered_idx,
            ctrl_held,
            shift_held,
            double_click,
        ),
        MainEvent::RightClickRow { filtered_idx, x, y } => {
            let Some((_, item)) = filtered.get(filtered_idx) else {
                return (next, None);
            };
            next.selected_pos = filtered_idx;
            next.multi_selected_ids = vec![item.id];
            next.context_menu = Some(ContextMenuState {
                item_id: item.id,
                x,
                y,
            });
            (next, None)
        }
        MainEvent::ImeCommit(text) => reduce_ime_commit(next, &text),
        MainEvent::FocusSearch(focused) => {
            next.filter_focused = focused;
            next.context_menu = None;
            (next, None)
        }
        MainEvent::ClearSearch => {
            next.filter_query.clear();
            next.filter_focused = false;
            next.multi_selected_ids.clear();
            next.selected_pos = 0;
            next.scroll_y = 0.0;
            next.preview_scroll_y = 0.0;
            (next, None)
        }
        MainEvent::ScrollBy(delta) => {
            let max_scroll = max_scroll_for_viewport(&next, &filtered);
            next.scroll_y = (next.scroll_y + delta).clamp(0.0, max_scroll);
            (next, None)
        }
        MainEvent::ToolbarScreenshot => (next, Some(MainCommand::TriggerScreenshot)),
        MainEvent::ToolbarRecord => (next, Some(MainCommand::ToggleVideoRecord)),
        MainEvent::ToolbarToggleStoring => (next, Some(MainCommand::ToggleStoring)),
        MainEvent::ToolbarNewItem => (enter_new_item_editor(next), None),
        MainEvent::ToolbarPreferences => (next, Some(MainCommand::OpenPreferences)),
        MainEvent::SaveInlineEdit => commit_inline_edit(next),
        MainEvent::CancelInlineEdit => (cancel_inline_edit(next), None),
        MainEvent::TogglePreviewZoom => {
            next.preview_zoom = match next.preview_zoom {
                PreviewZoomMode::Fit => PreviewZoomMode::ActualSize,
                PreviewZoomMode::ActualSize => PreviewZoomMode::Fit,
            };
            next.preview_scroll_y = 0.0;
            (next, None)
        }
        MainEvent::ScrollPreview(delta) => {
            let selected = filtered.get(next.selected_pos).map(|(_, it)| *it);
            let max_p = max_preview_scroll(&next, selected);
            next.preview_scroll_y = (next.preview_scroll_y + delta).clamp(0.0, max_p);
            (next, None)
        }
        MainEvent::SaveSelectedImagePng => {
            let cmd = filtered.get(next.selected_pos).and_then(|(_, item)| {
                matches!(item.content, ItemContent::Image { .. })
                    .then_some(MainCommand::SaveImageAsPng(item.id))
            });
            (next, cmd)
        }
        MainEvent::OpenSelectedVideo => {
            let cmd = filtered.get(next.selected_pos).and_then(|(_, item)| {
                matches!(item.content, ItemContent::Video { .. })
                    .then_some(MainCommand::OpenVideoFile(item.id))
            });
            (next, cmd)
        }
        MainEvent::CopyCurrentItem => {
            let cmd = filtered
                .get(next.selected_pos)
                .map(|(_, item)| MainCommand::CopySelected(vec![item.id]));
            (next, cmd)
        }
        MainEvent::EditCurrentItem => (enter_row_editor(next, &filtered), None),
        MainEvent::OpenClipboardModal(snapshot) => {
            next.context_menu = None;
            next.detail_modal = Some(DetailModal::CurrentClipboard(snapshot));
            (next, None)
        }
        MainEvent::CloseModal => {
            next.detail_modal = None;
            (next, None)
        }
        MainEvent::ContextMenuSelect(action) => apply_context_menu_action(next, history, action),
        MainEvent::DismissContextMenu => {
            next.context_menu = None;
            (next, None)
        }
        MainEvent::WindowResized { width, height } => {
            let w = width.clamp(320, 3840);
            let h = height.clamp(240, 2160);
            let changed = w != next.window_width || h != next.window_height;
            next.window_width = w;
            next.window_height = h;
            let selected = filtered.get(next.selected_pos).map(|(_, it)| *it);
            let max_p = max_preview_scroll(&next, selected);
            next.preview_scroll_y = next.preview_scroll_y.clamp(0.0, max_p);
            let cmd = changed.then_some(MainCommand::PersistWindowGeometry {
                width: w,
                height: h,
            });
            (next, cmd)
        }
        MainEvent::WindowUnfocused => {
            if next.close_on_unfocus && !is_inline_editing(&next) && next.detail_modal.is_none() {
                next.context_menu = None;
                (next, Some(MainCommand::HideWindow))
            } else {
                (next, None)
            }
        }
    }
}

fn reduce_click_row(
    mut next: MainViewState,
    filtered: &[(usize, &ClipboardItem)],
    filtered_idx: usize,
    ctrl_held: bool,
    shift_held: bool,
    double_click: bool,
) -> (MainViewState, Option<MainCommand>) {
    next.context_menu = None;
    let Some((_, item)) = filtered.get(filtered_idx) else {
        return (next, None);
    };
    let prev_pos = next.selected_pos.min(filtered.len().saturating_sub(1));
    if next.selected_pos != filtered_idx {
        next.preview_scroll_y = 0.0;
    }
    next.selected_pos = filtered_idx;
    next.filter_focused = false;
    if shift_held {
        let (lo, hi) = if prev_pos <= filtered_idx {
            (prev_pos, filtered_idx)
        } else {
            (filtered_idx, prev_pos)
        };
        next.multi_selected_ids = filtered[lo..=hi].iter().map(|(_, it)| it.id).collect();
    } else if ctrl_held {
        if let Some(pos) = next.multi_selected_ids.iter().position(|&id| id == item.id) {
            next.multi_selected_ids.remove(pos);
        } else {
            next.multi_selected_ids.push(item.id);
        }
    } else {
        next.multi_selected_ids = vec![item.id];
    }
    if double_click || (next.activate_single_click && !ctrl_held && !shift_held) {
        return (next, Some(MainCommand::ActivateItem(item.id)));
    }
    (next, None)
}

fn reduce_ime_commit(mut next: MainViewState, text: &str) -> (MainViewState, Option<MainCommand>) {
    if text.is_empty() || next.detail_modal.is_some() {
        return (next, None);
    }
    if is_inline_editing(&next) {
        next.edit_buffer.push_str(text);
    } else {
        next.filter_focused = true;
        next.filter_query.push_str(text);
        next.multi_selected_ids.clear();
        next.selected_pos = 0;
        next.scroll_y = 0.0;
        next.preview_scroll_y = 0.0;
    }
    (next, None)
}

#[cfg(test)]
mod bug_regression_tests {
    use super::*;
    use crate::main_model::init_main_view_state;
    use copyr_core::{default_history_policy, empty_history, push_item, text_draft, ItemSource};
    use copyr_hotkeys::{default_app_shortcut_table, parse_shortcut};

    #[test]
    fn search_clear_exits_focus_preview_scroll_clamps_and_f2_scrolls_bottom_row() {
        let policy = default_history_policy();
        let mut h = empty_history();
        for i in 0..16u64 {
            h = push_item(
                &h,
                text_draft(format!("line {i}"), ItemSource::Clipboard),
                &policy,
                i,
            )
            .state;
        }
        let table = default_app_shortcut_table();
        let mut st = init_main_view_state(&copyr_config::default_config());
        st.window_width = 900;
        st.window_height = 420;

        // Bug #3: type-to-search enters focus; Esc or empty Backspace exits focus so 1..9 works again.
        let (st2, _) = reduce_main_event(
            &st,
            &h,
            MainEvent::KeyPressed {
                shortcut: parse_shortcut("L").unwrap(),
                typed_char: Some('l'),
            },
            &table,
        );
        assert!(st2.filter_focused && st2.filter_query == "l");
        let (st3, _) = reduce_main_event(
            &st2,
            &h,
            MainEvent::KeyPressed {
                shortcut: parse_shortcut("Backspace").unwrap(),
                typed_char: None,
            },
            &table,
        );
        assert!(!st3.filter_focused && st3.filter_query.is_empty());

        // Bug #6: F7 preview_scroll_y clamps to real content max (short text -> 0.0).
        let mut pst = st3.clone();
        pst.show_preview = true;
        let (pst2, _) = reduce_main_event(&pst, &h, MainEvent::ScrollPreview(5000.0), &table);
        assert_eq!(pst2.preview_scroll_y, 0.0);

        // Bug #13: F2 on bottom row expands editor and scrolls it into view.
        let mut bst = st3;
        bst.selected_pos = h.items.len() - 1;
        let (bst2, _) = reduce_main_event(&bst, &h, MainEvent::EditCurrentItem, &table);
        assert!(bst2.editing_item_id.is_some());
        assert!(bst2.scroll_y > 0.0);
    }
}
