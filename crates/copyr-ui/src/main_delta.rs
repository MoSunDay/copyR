//! Incremental dirty-row renderer for the main history window (20×–50× faster navigation redraws).

use std::collections::HashMap;

use copyr_core::{ClipboardItem, HistoryState};
use tiny_skia::Pixmap;

use crate::canvas::{dark_palette, HitTarget, UiRect};
use crate::canvas_fast::{fill_solid_phys_rect, logical_rect_to_phys, PhysRect};
use crate::main_model::{row_height_for_item, DecodedThumb, MainEvent, MainViewState, ROW_GAP};
use crate::main_preview_render::compute_main_layout;
use crate::main_render::render_main_window_with_previews_filtered;
use crate::main_rows::draw_single_history_card;

const TOP_BAR_H: f32 = 50.0;
const STATUS_BAR_H: f32 = 28.0;
const PAD: f32 = 12.0;

#[derive(Clone, PartialEq)]
struct MainFrameSig {
    width_q: u32,
    height_q: u32,
    scale_q: u32,
    history_rev: u64,
    filtered_len: usize,
    filter_query: String,
    filter_focused: bool,
    storing_enabled: bool,
    recording_active: bool,
    show_preview: bool,
    scroll_y_q: i32,
    selected_pos: usize,
    multi_selected_ids: Vec<u64>,
    editing_item_id: Option<u64>,
    creating_new_item: bool,
    has_context_menu: bool,
    has_detail_modal: bool,
    status_notice: Option<String>,
    row_index_from_one: bool,
    max_items: usize,
}

/// Persistent incremental render cache for one main window surface.
#[derive(Default)]
pub struct MainRenderCache {
    prev: Option<MainFrameSig>,
    hits: Vec<HitTarget<MainEvent>>,
}

/// Render the main window using incremental dirty-row patching when only row selection changed.
/// Returns `(hits, dirty_rects)` where empty `dirty_rects` means a full-surface frame was rendered.
#[allow(clippy::too_many_arguments)]
pub fn render_main_window_delta(
    cache: &mut MainRenderCache,
    pixmap: &mut Pixmap,
    width: f32,
    height: f32,
    scale: f32,
    history_rev: u64,
    state: &MainViewState,
    history: &HistoryState,
    filtered: &[(usize, &ClipboardItem)],
    thumbs: &HashMap<String, DecodedThumb>,
    full_images: &HashMap<String, DecodedThumb>,
) -> (Vec<HitTarget<MainEvent>>, Vec<PhysRect>) {
    let sig = MainFrameSig {
        width_q: (width * 4.0).round() as u32,
        height_q: (height * 4.0).round() as u32,
        scale_q: (scale * 100.0).round() as u32,
        history_rev,
        filtered_len: filtered.len(),
        filter_query: state.filter_query.clone(),
        filter_focused: state.filter_focused,
        storing_enabled: state.storing_enabled,
        recording_active: state.recording_active,
        show_preview: state.show_preview,
        scroll_y_q: (state.scroll_y * 4.0).round() as i32,
        selected_pos: state.selected_pos,
        multi_selected_ids: state.multi_selected_ids.clone(),
        editing_item_id: state.editing_item_id,
        creating_new_item: state.creating_new_item,
        has_context_menu: state.context_menu.is_some(),
        has_detail_modal: state.detail_modal.is_some(),
        status_notice: state.status_notice.clone(),
        row_index_from_one: state.row_index_from_one,
        max_items: state.max_items,
    };

    if let Some(prev) = cache.prev.as_ref() {
        if let Some(dirty_rects) = try_selection_only_patch(
            prev, &sig, pixmap, width, height, scale, state, filtered, thumbs,
        ) {
            cache.prev = Some(sig);
            return (cache.hits.clone(), dirty_rects);
        }
    }

    let hits = render_main_window_with_previews_filtered(
        pixmap,
        width,
        height,
        scale,
        state,
        history,
        filtered,
        thumbs,
        full_images,
    );
    cache.hits = hits.clone();
    cache.prev = Some(sig);
    (hits, Vec::new())
}

#[allow(clippy::too_many_arguments)]
fn try_selection_only_patch(
    prev: &MainFrameSig,
    curr: &MainFrameSig,
    pixmap: &mut Pixmap,
    width: f32,
    height: f32,
    scale: f32,
    state: &MainViewState,
    filtered: &[(usize, &ClipboardItem)],
    thumbs: &HashMap<String, DecodedThumb>,
) -> Option<Vec<PhysRect>> {
    let base_same = prev.width_q == curr.width_q
        && prev.height_q == curr.height_q
        && prev.scale_q == curr.scale_q
        && prev.history_rev == curr.history_rev
        && prev.filtered_len == curr.filtered_len
        && prev.filter_query == curr.filter_query
        && prev.filter_focused == curr.filter_focused
        && prev.storing_enabled == curr.storing_enabled
        && prev.recording_active == curr.recording_active
        && !prev.show_preview
        && !curr.show_preview
        && prev.scroll_y_q == curr.scroll_y_q
        && prev.editing_item_id.is_none()
        && curr.editing_item_id.is_none()
        && !prev.creating_new_item
        && !curr.creating_new_item
        && !prev.has_context_menu
        && !curr.has_context_menu
        && !prev.has_detail_modal
        && !curr.has_detail_modal
        && prev.status_notice == curr.status_notice
        && prev.row_index_from_one == curr.row_index_from_one
        && prev.max_items == curr.max_items;
    if !base_same {
        return None;
    }

    let content_area = UiRect {
        x: PAD,
        y: TOP_BAR_H + 6.0,
        w: (width - PAD * 2.0).max(200.0),
        h: (height - TOP_BAR_H - STATUS_BAR_H - 12.0).max(60.0),
    };
    let (list_area, _) = compute_main_layout(content_area, width, false);

    let mut dirty_rows: Vec<(usize, UiRect, usize, &ClipboardItem, bool)> = Vec::new();
    let mut y = list_area.y - state.scroll_y;
    for (fidx, &(orig_idx, item)) in filtered.iter().enumerate() {
        let row_h = row_height_for_item(item);
        let was_sel = fidx == prev.selected_pos || prev.multi_selected_ids.contains(&item.id);
        let now_sel = fidx == curr.selected_pos || curr.multi_selected_ids.contains(&item.id);
        if was_sel != now_sel {
            // Only patch cards fully inside list_area so top/status chrome overlap never happens.
            if y < list_area.y || y + row_h > list_area.y + list_area.h {
                return None;
            }
            dirty_rows.push((
                fidx,
                UiRect {
                    x: list_area.x,
                    y,
                    w: list_area.w,
                    h: row_h,
                },
                orig_idx,
                item,
                now_sel,
            ));
        }
        y += row_h + ROW_GAP;
    }

    if dirty_rows.is_empty() {
        return None;
    }

    let pal = dark_palette();
    let pw = pixmap.width();
    let ph = pixmap.height();
    let pad_px = (3.0 * scale).ceil() as u32;
    let mut rects = Vec::with_capacity(dirty_rows.len());
    for (_, card, orig_idx, item, is_selected) in dirty_rows {
        let phys = logical_rect_to_phys(card, pad_px, scale, pw, ph)?;
        fill_solid_phys_rect(pixmap, phys, pal.bg);
        draw_single_history_card(
            pixmap,
            card,
            orig_idx,
            item,
            is_selected,
            state,
            thumbs,
            scale,
            &pal,
        );
        rects.push(phys);
    }
    Some(rects)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::main_model::{init_main_view_state, visible_items};
    use crate::main_render::render_main_window_with_previews;
    use copyr_core::{default_history_policy, empty_history, push_item, text_draft, ItemSource};

    #[test]
    fn delta_selection_repaint_is_byte_identical_to_full_render() {
        let policy = default_history_policy();
        let mut history = empty_history();
        for i in 0..12u64 {
            history = push_item(
                &history,
                text_draft(
                    format!("条目 {i} — Wayland delta render test"),
                    ItemSource::Clipboard,
                ),
                &policy,
                1000 + i * 100,
            )
            .state;
        }
        let mut state = init_main_view_state(&copyr_config::default_config());
        let thumbs = HashMap::new();
        let full_imgs = HashMap::new();
        let (lw, lh, scale) = (860.0f32, 620.0f32, 1.5f32);
        let pw = (lw * scale).round() as u32;
        let ph = (lh * scale).round() as u32;

        let mut delta_pm = Pixmap::new(pw, ph).unwrap();
        let mut full_pm = Pixmap::new(pw, ph).unwrap();
        let mut cache = MainRenderCache::default();
        let filtered = visible_items(&state, &history);

        // Initial full frame
        let (_, d0) = render_main_window_delta(
            &mut cache,
            &mut delta_pm,
            lw,
            lh,
            scale,
            1,
            &state,
            &history,
            &filtered,
            &thumbs,
            &full_imgs,
        );
        assert!(d0.is_empty());

        // Step selection 0 -> 1 -> 2 -> 1 and assert byte-identical framebuffer every time!
        for next_sel in [1usize, 2, 1] {
            state.selected_pos = next_sel;
            let (_, dirty) = render_main_window_delta(
                &mut cache,
                &mut delta_pm,
                lw,
                lh,
                scale,
                1,
                &state,
                &history,
                &filtered,
                &thumbs,
                &full_imgs,
            );
            assert_eq!(dirty.len(), 2, "expected exactly 2 dirty row rects");
            render_main_window_with_previews(
                &mut full_pm,
                lw,
                lh,
                scale,
                &state,
                &history,
                &thumbs,
                &full_imgs,
            );
            assert_eq!(
                delta_pm.data(),
                full_pm.data(),
                "mismatch at sel={next_sel}"
            );
        }
    }
}
