//! Headless regression suite for `copyr-core` pure history transitions, pinning, and filtering.

use copyr_core::{
    activate_item, clear_unpinned, default_history_policy, edit_text_item, empty_history,
    filter_items, from_items, hash_image_png, hash_text, image_draft_from_png,
    item_at_display_index, move_down, move_to_bottom, move_to_top, move_up, push_item,
    recent_items, referenced_image_hashes, remove_items, step_index, text_draft, toggle_pin,
    HistoryPolicy, ItemContent, ItemSource, PushEffect,
};

#[test]
fn all_pinned_capacity_overflow_never_evicts_new_item_or_pinned_items() {
    let policy = HistoryPolicy {
        max_items: 2,
        move_to_top: true,
    };
    let h = push_item(
        &empty_history(),
        text_draft("pin-1", ItemSource::Clipboard),
        &policy,
        10,
    )
    .state;
    let h = toggle_pin(&h, 1);
    let h = push_item(&h, text_draft("pin-2", ItemSource::Clipboard), &policy, 20).state;
    let h = toggle_pin(&h, 2);

    // Capacity is 2 and both existing entries are pinned: inserting a 3rd must retain all 3
    // rather than dropping the brand-new index 0 item or violating pin protection.
    let out = push_item(
        &h,
        text_draft("new-top", ItemSource::Clipboard),
        &policy,
        30,
    );
    assert_eq!(out.state.items.len(), 3);
    assert_eq!(out.state.items[0].id, 3);
    assert!(out.state.items[1].pinned);
    assert!(out.state.items[2].pinned);
    assert!(matches!(
        out.effect,
        PushEffect::Inserted {
            id: 3,
            evicted_ids
        } if evicted_ids.is_empty()
    ));

    // Adding a 4th unpinned entry evicts the older unpinned entry (id=3), still protecting pins.
    let out2 = push_item(
        &out.state,
        text_draft("newer-top", ItemSource::Clipboard),
        &policy,
        40,
    );
    assert_eq!(out2.state.items.len(), 3);
    assert_eq!(out2.state.items[0].id, 4);
    assert!(out2.state.items.iter().any(|i| i.id == 1 && i.pinned));
    assert!(out2.state.items.iter().any(|i| i.id == 2 && i.pinned));
}

#[test]
fn screenshot_source_preserved_and_dedup_respects_move_to_top_flag() {
    let png = vec![0x89, b'P', b'N', b'G', 1, 2, 3, 4];
    let policy_stay = HistoryPolicy {
        max_items: 10,
        move_to_top: false,
    };
    let h = push_item(
        &empty_history(),
        image_draft_from_png(&png, 1920, 1080, ItemSource::Screenshot),
        &policy_stay,
        100,
    )
    .state;
    let h = push_item(
        &h,
        text_draft("middle text", ItemSource::Clipboard),
        &policy_stay,
        200,
    )
    .state;

    // Re-copying identical PNG bytes with move_to_top=false keeps index 1 and Screenshot tag.
    let out = push_item(
        &h,
        image_draft_from_png(&png, 1920, 1080, ItemSource::Clipboard),
        &policy_stay,
        300,
    );
    assert_eq!(out.state.items.len(), 2);
    assert_eq!(out.state.items[1].id, 1);
    assert_eq!(out.state.items[1].source, ItemSource::Screenshot);
    assert_eq!(out.state.items[1].updated_at_ms, 300);
    assert_eq!(referenced_image_hashes(&out.state).len(), 1);
    assert_ne!(hash_text("abc"), hash_image_png(b"abc"));
}

#[test]
fn reorder_boundaries_clear_unpinned_and_step_index_behave_deterministically() {
    let policy = default_history_policy();
    let h = push_item(
        &empty_history(),
        text_draft("a", ItemSource::Manual),
        &policy,
        1,
    )
    .state;
    let h = push_item(&h, text_draft("b", ItemSource::Manual), &policy, 2).state;
    let h = push_item(&h, text_draft("c", ItemSource::Manual), &policy, 3).state;
    // Order: [3:"c", 2:"b", 1:"a"]
    assert_eq!(
        move_up(&h, 3)
            .items
            .iter()
            .map(|i| i.id)
            .collect::<Vec<_>>(),
        vec![3, 2, 1]
    );
    assert_eq!(
        move_down(&h, 1)
            .items
            .iter()
            .map(|i| i.id)
            .collect::<Vec<_>>(),
        vec![3, 2, 1]
    );
    assert_eq!(move_to_top(&h, 999), h);
    assert_eq!(move_to_bottom(&h, 999), h);

    let moved = move_to_top(&move_to_bottom(&h, 3), 1);
    assert_eq!(
        moved.items.iter().map(|i| i.id).collect::<Vec<_>>(),
        vec![1, 2, 3]
    );

    let pinned = toggle_pin(&moved, 2);
    let (after_clear, cleared_ids) = clear_unpinned(&pinned);
    assert_eq!(cleared_ids.len(), 2);
    assert_eq!(after_clear.items.len(), 1);
    assert_eq!(after_clear.items[0].id, 2);

    // remove_items with allow_pinned=false protects pinned; allow_pinned=true deletes it.
    let (still_there, removed_none) = remove_items(&after_clear, &[2], false);
    assert!(removed_none.is_empty());
    assert_eq!(still_there.items.len(), 1);
    let (gone, removed_one) = remove_items(&after_clear, &[2], true);
    assert_eq!(removed_one, vec![2]);
    assert!(gone.items.is_empty());

    assert_eq!(step_index(3, Some(0), 1), Some(1));
    assert_eq!(step_index(3, Some(2), 1), Some(0));
    assert_eq!(step_index(3, Some(0), -1), Some(2));
    assert_eq!(step_index(0, None, 1), None);
}

#[test]
fn inline_edit_rejects_empty_and_images_and_inherits_pin_on_duplicate_merge() {
    let policy = default_history_policy();
    let png = vec![1u8, 2, 3, 4];
    let h = push_item(
        &empty_history(),
        text_draft("target", ItemSource::Clipboard),
        &policy,
        1,
    )
    .state;
    let h = toggle_pin(&h, 1);
    let h = push_item(&h, text_draft("draft", ItemSource::Clipboard), &policy, 2).state;
    let h = push_item(
        &h,
        image_draft_from_png(&png, 10, 10, ItemSource::Screenshot),
        &policy,
        3,
    )
    .state;

    assert!(edit_text_item(&h, 2, String::new(), 10).is_none());
    assert!(edit_text_item(&h, 3, String::from("not text"), 10).is_none());
    assert!(edit_text_item(&h, 999, String::from("missing"), 10).is_none());

    // Editing item #2 to match pinned item #1 merges duplicates and preserves pinned=true.
    let merged = edit_text_item(&h, 2, String::from("target"), 20).expect("merge");
    assert_eq!(merged.items.len(), 2);
    let text_item = merged
        .items
        .iter()
        .find(|i| matches!(i.content, ItemContent::Text { .. }))
        .expect("merged text item");
    assert!(text_item.pinned);
}

#[test]
fn unicode_cjk_dimension_filter_display_index_and_from_items_roundtrip() {
    let policy = default_history_policy();
    let png = vec![9u8; 32];
    let h = push_item(
        &empty_history(),
        text_draft("纯 Wayland 剪贴板 Rust 🚀", ItemSource::Clipboard),
        &policy,
        10,
    )
    .state;
    let h = push_item(
        &h,
        image_draft_from_png(&png, 2880, 1920, ItemSource::Screenshot),
        &policy,
        20,
    )
    .state;

    assert_eq!(filter_items(&h, "wayland", true).len(), 1);
    assert_eq!(filter_items(&h, "WAYLAND", false).len(), 0);
    assert_eq!(filter_items(&h, "2880x1920", true).len(), 1);
    assert_eq!(filter_items(&h, "截图", true).len(), 1);
    assert_eq!(filter_items(&h, "🚀", true).len(), 1);
    assert_eq!(recent_items(&h, 1).len(), 1);

    assert_eq!(item_at_display_index(&h, 1, true).unwrap().id, 2);
    assert_eq!(item_at_display_index(&h, 0, true), None);
    assert_eq!(item_at_display_index(&h, 0, false).unwrap().id, 2);

    let (act_h, activated) = activate_item(&h, 1, true, 50);
    assert_eq!(activated.unwrap().id, 1);
    assert_eq!(act_h.items[0].id, 1);

    let rebuilt = from_items(act_h.items.clone());
    assert_eq!(rebuilt.next_id, 3);
    assert_eq!(rebuilt.items, act_h.items);
}
