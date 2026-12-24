//! Pure Wayland main history window host wired to copyR daemon state.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::Duration;

use copyr_core::{filter_items_cached, materialize_filtered_items, new_filter_cache, ItemContent};
use copyr_hotkeys::app_table_from_config;
use copyr_ui::{
    compute_main_layout, create_window_close_pair, hit_test, init_main_view_state, rect_contains,
    reduce_main_event, render_main_window_delta, run_wayland_window_dirty, MainEvent,
    MainRenderCache, UiRect, WindowControl, WindowInputEvent,
};

use crate::daemon_state::{activate_item_by_id, run_daemon_screenshot, DaemonState};
use crate::popup_host::spawn_prefs_window;
use crate::thumb_lru::{ensure_full_image_lru, sync_visible_thumbs_via_lru, visible_media_hashes};
use crate::ui_commands::{handle_main_command, MainWindowCtx};
use crate::video_flow::{start_or_toggle_daemon_recording, RecordRequestParams};

struct MainOpenGuard(Arc<Mutex<DaemonState>>);

impl Drop for MainOpenGuard {
    fn drop(&mut self) {
        if let Ok(mut st) = self.0.lock() {
            st.main_open = false;
            st.main_close = None;
        }
    }
}

/// Open the CopyQ-style pure Wayland main history window on a dedicated UI thread.
pub fn spawn_main_window(shared: Arc<Mutex<DaemonState>>, shutdown_tx: mpsc::Sender<()>) {
    let close_rx = {
        let Ok(mut st) = shared.lock() else {
            return;
        };
        if st.main_open {
            return;
        }
        st.main_open = true;
        match create_window_close_pair() {
            Ok((handle, rx)) => {
                st.main_close = Some(handle);
                Some(rx)
            }
            Err(_) => None,
        }
    };

    let shared_spawn = Arc::clone(&shared);
    if thread::Builder::new()
        .name(String::from("copyr-main-ui"))
        .spawn(move || {
            let _guard = MainOpenGuard(Arc::clone(&shared_spawn));
            let (cfg, init_w, init_h, init_cfg_rev) = {
                let Ok(st) = shared_spawn.lock() else {
                    return;
                };
                (
                    st.config.clone(),
                    st.config.behavior.window_width,
                    st.config.behavior.window_height,
                    st.config_rev,
                )
            };
            let ctx = RefCell::new(MainWindowCtx {
                ui_state: init_main_view_state(&cfg),
                app_table: app_table_from_config(&cfg.shortcuts.app).0,
                hits: Vec::new(),
                thumbs: HashMap::new(),
                last_config_rev: init_cfg_rev,
                filter_cache: new_filter_cache(),
                render_cache: MainRenderCache::default(),
                full_images: HashMap::new(),
                full_image_order: VecDeque::new(),
                deferred_activate: None,
                deferred_screenshot: false,
                deferred_record: false,
                deferred_prefs: false,
            });

            let shared_render = Arc::clone(&shared_spawn);
            let shared_ev = Arc::clone(&shared_spawn);
            let shutdown_ev = shutdown_tx.clone();
            let unfocus_delay = cfg.behavior.close_on_unfocus_delay_ms;

            let _ = run_wayland_window_dirty(
                "copyR",
                "copyR",
                init_w,
                init_h,
                close_rx,
                unfocus_delay,
                |pixmap, w, h, scale| {
                    let mut c_guard = ctx.borrow_mut();
                    let c = &mut *c_guard;
                    // Bug #9/#14: zero disk I/O under DaemonState lock; grab Arc<HistoryState> in ~5ns
                    // and sync hot-reloaded config fields when `config_rev` advances.
                    let (
                        history,
                        store_paths,
                        history_rev,
                        config_rev,
                        storing_enabled,
                        rec_active,
                        reloaded_cfg,
                    ) = {
                        let Ok(st) = shared_render.lock() else {
                            return Vec::new();
                        };
                        let cfg_opt =
                            (st.config_rev != c.last_config_rev).then(|| st.config.clone());
                        (
                            Arc::clone(&st.history),
                            st.store_paths.clone(),
                            st.history_rev,
                            st.config_rev,
                            st.pipeline.storing_enabled,
                            st.active_recording.is_some(),
                            cfg_opt,
                        )
                    };
                    if let Some(new_cfg) = reloaded_cfg {
                        c.last_config_rev = config_rev;
                        c.ui_state.max_items = new_cfg.history.max_items;
                        c.ui_state.row_index_from_one = new_cfg.behavior.row_index_from_one;
                        c.ui_state.filter_case_insensitive =
                            new_cfg.behavior.filter_case_insensitive;
                        c.ui_state.activate_single_click = new_cfg.behavior.activate_single_click;
                        c.ui_state.close_on_unfocus = new_cfg.behavior.close_on_unfocus;
                        c.app_table = app_table_from_config(&new_cfg.shortcuts.app).0;
                    }
                    c.ui_state.storing_enabled = storing_enabled;
                    c.ui_state.recording_active = rec_active;

                    let filtered_indices = filter_items_cached(
                        &mut c.filter_cache,
                        history_rev,
                        &history,
                        &c.ui_state.filter_query,
                        c.ui_state.filter_case_insensitive,
                    );
                    let filtered = materialize_filtered_items(&history, &filtered_indices);
                    if filtered.is_empty() {
                        c.ui_state.selected_pos = 0;
                    } else if c.ui_state.selected_pos >= filtered.len() {
                        c.ui_state.selected_pos = filtered.len() - 1;
                    }

                    // R3-2: viewport-lazy thumbnail sync via shared 64-slot DaemonState.thumb_cache.
                    let needed = visible_media_hashes(&filtered, c.ui_state.scroll_y, h, 2);
                    sync_visible_thumbs_via_lru(
                        &shared_render,
                        &store_paths,
                        &needed,
                        &mut c.thumbs,
                    );

                    if c.ui_state.show_preview {
                        if let Some((_, item)) = filtered.get(c.ui_state.selected_pos) {
                            if matches!(item.content, ItemContent::Image { .. }) {
                                ensure_full_image_lru(
                                    &mut c.full_images,
                                    &mut c.full_image_order,
                                    &store_paths,
                                    &item.content_hash,
                                );
                            }
                        }
                    } else if !c.full_images.is_empty() {
                        c.full_images.clear();
                        c.full_image_order.clear();
                    }

                    let (hits, dirty) = render_main_window_delta(
                        &mut c.render_cache,
                        pixmap,
                        w,
                        h,
                        scale,
                        history_rev,
                        &c.ui_state,
                        &history,
                        &filtered,
                        &c.thumbs,
                        &c.full_images,
                    );
                    c.hits = hits;
                    dirty
                },
                |win_ev| {
                    let mut c_guard = ctx.borrow_mut();
                    let c = &mut *c_guard;
                    let ev = match win_ev {
                        WindowInputEvent::CloseRequested => return WindowControl::Close,
                        WindowInputEvent::Focused => return WindowControl::Continue,
                        WindowInputEvent::KeyPress {
                            shortcut,
                            typed_char,
                        } => MainEvent::KeyPressed {
                            shortcut,
                            typed_char,
                        },
                        WindowInputEvent::TextInputCommit(text) => MainEvent::ImeCommit(text),
                        WindowInputEvent::ScrollVertical { delta, x, y } => {
                            let content = UiRect {
                                x: 12.0,
                                y: 56.0,
                                w: (c.ui_state.window_width as f32 - 24.0).max(200.0),
                                h: (c.ui_state.window_height as f32 - 90.0).max(60.0),
                            };
                            let (_, preview_area) = compute_main_layout(
                                content,
                                c.ui_state.window_width as f32,
                                c.ui_state.show_preview,
                            );
                            if preview_area.is_some_and(|r| rect_contains(r, x, y)) {
                                MainEvent::ScrollPreview(delta)
                            } else {
                                MainEvent::ScrollBy(delta)
                            }
                        }
                        WindowInputEvent::Resized { width, height } => {
                            MainEvent::WindowResized { width, height }
                        }
                        WindowInputEvent::Unfocused => MainEvent::WindowUnfocused,
                        WindowInputEvent::PointerLeftClick {
                            x,
                            y,
                            ctrl_held,
                            shift_held,
                            double_click,
                        } => match hit_test(&c.hits, x, y) {
                            Some(MainEvent::ClickRow { filtered_idx, .. }) => MainEvent::ClickRow {
                                filtered_idx,
                                ctrl_held,
                                shift_held,
                                double_click,
                            },
                            Some(other) => other,
                            None => return WindowControl::Continue,
                        },
                        WindowInputEvent::PointerRightClick { x, y } => {
                            match hit_test(&c.hits, x, y) {
                                Some(MainEvent::ClickRow { filtered_idx, .. }) => {
                                    MainEvent::RightClickRow { filtered_idx, x, y }
                                }
                                _ => return WindowControl::Continue,
                            }
                        }
                    };

                    let (next_ui, cmd) = {
                        let Ok(st) = shared_ev.lock() else {
                            return WindowControl::Close;
                        };
                        reduce_main_event(&c.ui_state, &st.history, ev, &c.app_table)
                    };
                    let state_changed = next_ui != c.ui_state;
                    c.ui_state = next_ui;
                    handle_main_command(&shared_ev, c, cmd, state_changed, &shutdown_ev)
                },
            );

            drop(_guard);
            let c = ctx.into_inner();
            if let Some((item_id, paste)) = c.deferred_activate {
                thread::sleep(Duration::from_millis(35));
                let _ = activate_item_by_id(&shared_spawn, item_id, paste);
            }
            if c.deferred_screenshot {
                thread::sleep(Duration::from_millis(50));
                let _ = run_daemon_screenshot(&shared_spawn, false);
            }
            if c.deferred_record {
                thread::sleep(Duration::from_millis(50));
                let _ =
                    start_or_toggle_daemon_recording(&shared_spawn, RecordRequestParams::default());
            }
            if c.deferred_prefs {
                spawn_prefs_window(Arc::clone(&shared_spawn));
            }
        })
        .is_err()
    {
        if let Ok(mut st) = shared.lock() {
            st.main_open = false;
            st.main_close = None;
        }
    }
}
