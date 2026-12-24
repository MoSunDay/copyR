use super::*;

fn sample_png(tag: u8) -> Vec<u8> {
    vec![
        0x89,
        b'P',
        b'N',
        b'G',
        0x0d,
        0x0a,
        0x1a,
        0x0a,
        tag,
        tag ^ 0x55,
    ]
}

#[test]
fn domain_separated_hashes_never_collide() {
    let raw = "same-payload";
    assert_eq!(hash_text(raw).len(), 64);
    assert_eq!(hash_image_png(raw.as_bytes()).len(), 64);
    assert_ne!(hash_text(raw), hash_image_png(raw.as_bytes()));
    assert_eq!(hash_text(raw), hash_text(raw));
}

#[test]
fn ignores_empty_text_and_invalid_images() {
    let policy = default_history_policy();
    let state = empty_history();

    let out_empty = push_item(&state, text_draft("", ItemSource::Clipboard), &policy, 100);
    assert_eq!(out_empty.effect, PushEffect::Ignored);
    assert!(out_empty.state.items.is_empty());

    let out_zero_img = push_item(
        &state,
        image_draft_from_png(&[], 100, 100, ItemSource::Screenshot),
        &policy,
        101,
    );
    assert_eq!(out_zero_img.effect, PushEffect::Ignored);

    let out_zero_dim = push_item(
        &state,
        image_draft_from_png(&sample_png(1), 0, 100, ItemSource::Screenshot),
        &policy,
        102,
    );
    assert_eq!(out_zero_dim.effect, PushEffect::Ignored);
}

#[test]
fn deduplicates_and_promotes_to_top_preserving_pin_and_id() {
    let policy = default_history_policy();
    let s0 = empty_history();
    let o1 = push_item(&s0, text_draft("alpha", ItemSource::Clipboard), &policy, 10);
    let id_alpha = match o1.effect {
        PushEffect::Inserted { id, .. } => id,
        other => panic!("expected Inserted, got {other:?}"),
    };
    let s1 = toggle_pin(&o1.state, id_alpha);
    let o2 = push_item(&s1, text_draft("beta", ItemSource::Clipboard), &policy, 20);
    assert_eq!(o2.state.items[0].id, 2);
    assert_eq!(o2.state.items[1].id, id_alpha);

    let o3 = push_item(
        &o2.state,
        text_draft("alpha", ItemSource::Clipboard),
        &policy,
        30,
    );
    assert_eq!(o3.effect, PushEffect::MovedToTop { id: id_alpha });
    assert_eq!(o3.state.items.len(), 2);
    assert_eq!(o3.state.items[0].id, id_alpha);
    assert!(o3.state.items[0].pinned);
    assert_eq!(o3.state.items[0].created_at_ms, 10);
    assert_eq!(o3.state.items[0].updated_at_ms, 30);
}

#[test]
fn deduplicates_in_place_when_move_to_top_is_disabled() {
    let policy = HistoryPolicy {
        max_items: 10,
        move_to_top: false,
    };
    let s1 = push_item(
        &empty_history(),
        image_draft_from_png(&sample_png(7), 640, 480, ItemSource::Clipboard),
        &policy,
        100,
    )
    .state;
    let s2 = push_item(
        &s1,
        text_draft("newer", ItemSource::Clipboard),
        &policy,
        200,
    )
    .state;
    let o3 = push_item(
        &s2,
        image_draft_from_png(&sample_png(7), 640, 480, ItemSource::Screenshot),
        &policy,
        300,
    );
    assert_eq!(o3.effect, PushEffect::UpdatedInPlace { id: 1 });
    assert_eq!(o3.state.items[0].id, 2);
    assert_eq!(o3.state.items[1].id, 1);
    assert_eq!(o3.state.items[1].updated_at_ms, 300);
    assert_eq!(o3.state.items[1].source, ItemSource::Screenshot);
}

#[test]
fn evicts_oldest_unpinned_while_protecting_pinned_items() {
    let policy = HistoryPolicy {
        max_items: 2,
        move_to_top: true,
    };
    let s1 = push_item(
        &empty_history(),
        text_draft("oldest-pinned", ItemSource::Clipboard),
        &policy,
        1,
    )
    .state;
    let s1 = toggle_pin(&s1, 1);
    let s2 = push_item(&s1, text_draft("middle", ItemSource::Clipboard), &policy, 2).state;
    let o3 = push_item(&s2, text_draft("newest", ItemSource::Clipboard), &policy, 3);

    assert_eq!(
        o3.effect,
        PushEffect::Inserted {
            id: 3,
            evicted_ids: vec![2],
        }
    );
    let ids: Vec<u64> = o3.state.items.iter().map(|i| i.id).collect();
    assert_eq!(ids, vec![3, 1]);

    // Even if pinned items reach max_items, a freshly copied item is never immediately dropped;
    // the next push then evicts the previous unpinned item while keeping all pinned items safe.
    let all_pinned = toggle_pin(&o3.state, 3);
    let o4 = push_item(
        &all_pinned,
        text_draft("fresh-unpinned", ItemSource::Clipboard),
        &policy,
        4,
    );
    assert_eq!(
        o4.effect,
        PushEffect::Inserted {
            id: 4,
            evicted_ids: vec![],
        }
    );
    assert_eq!(o4.state.items[0].id, 4);

    let o5 = push_item(
        &o4.state,
        text_draft("fresher-unpinned", ItemSource::Clipboard),
        &policy,
        5,
    );
    assert_eq!(
        o5.effect,
        PushEffect::Inserted {
            id: 5,
            evicted_ids: vec![4],
        }
    );
    assert_eq!(
        o5.state.items.iter().map(|i| i.id).collect::<Vec<_>>(),
        vec![5, 3, 1]
    );
}

#[test]
fn activate_remove_and_clear_respect_pin_semantics() {
    let policy = default_history_policy();
    let s1 = push_item(
        &empty_history(),
        text_draft("one", ItemSource::Clipboard),
        &policy,
        1,
    )
    .state;
    let s1 = toggle_pin(&s1, 1);
    let s2 = push_item(&s1, text_draft("two", ItemSource::Clipboard), &policy, 2).state;
    let s3 = push_item(
        &s2,
        image_draft_from_png(&sample_png(3), 800, 600, ItemSource::Screenshot),
        &policy,
        3,
    )
    .state;

    let (s_act, activated) = activate_item(&s3, 2, true, 50);
    assert_eq!(activated.as_ref().map(|i| i.id), Some(2));
    assert_eq!(s_act.items[0].id, 2);
    assert_eq!(s_act.items[0].updated_at_ms, 50);

    let (s_rem, removed) = remove_items(&s_act, &[1, 2], false);
    assert_eq!(removed, vec![2]);
    assert_eq!(s_rem.items.len(), 2);

    let hashes = referenced_image_hashes(&s_rem);
    assert_eq!(hashes.len(), 1);
    assert!(hashes.contains(&hash_image_png(&sample_png(3))));

    let (s_cleared, cleared_ids) = clear_unpinned(&s_rem);
    assert_eq!(cleared_ids, vec![3]);
    assert_eq!(s_cleared.items.len(), 1);
    assert_eq!(s_cleared.items[0].id, 1);
    assert!(referenced_image_hashes(&s_cleared).is_empty());
}

#[test]
fn edit_text_updates_hash_and_merges_duplicate_cleanly() {
    let policy = default_history_policy();
    let s1 = push_item(
        &empty_history(),
        text_draft("foo", ItemSource::Clipboard),
        &policy,
        1,
    )
    .state;
    let s1 = toggle_pin(&s1, 1);
    let s2 = push_item(&s1, text_draft("bar", ItemSource::Clipboard), &policy, 2).state;
    let s3 = push_item(
        &s2,
        image_draft_from_png(&sample_png(9), 100, 100, ItemSource::Screenshot),
        &policy,
        3,
    )
    .state;

    // Cannot edit image item or set empty text.
    assert!(edit_text_item(&s3, 3, "txt".into(), 10).is_none());
    assert!(edit_text_item(&s3, 2, String::new(), 10).is_none());

    // Editing item 2 to "foo" merges with pinned item 1 and inherits pin.
    let edited = edit_text_item(&s3, 2, "foo".into(), 20).expect("text edit should succeed");
    assert_eq!(edited.items.len(), 2);
    let item2 = edited
        .items
        .iter()
        .find(|i| i.id == 2)
        .expect("item 2 kept");
    assert!(item2.pinned);
    assert_eq!(item2.content_hash, hash_text("foo"));
    assert_eq!(item2.source, ItemSource::Manual);
    assert_eq!(item2.updated_at_ms, 20);
}

#[test]
fn reordering_operations_match_copyq_shortcuts() {
    let policy = default_history_policy();
    let s = push_item(
        &empty_history(),
        text_draft("a", ItemSource::Clipboard),
        &policy,
        1,
    )
    .state;
    let s = push_item(&s, text_draft("b", ItemSource::Clipboard), &policy, 2).state;
    let s = push_item(&s, text_draft("c", ItemSource::Clipboard), &policy, 3).state;
    // Order: [3(c), 2(b), 1(a)]
    let s = move_up(&s, 1);
    assert_eq!(
        s.items.iter().map(|i| i.id).collect::<Vec<_>>(),
        vec![3, 1, 2]
    );
    let s = move_to_top(&s, 2);
    assert_eq!(
        s.items.iter().map(|i| i.id).collect::<Vec<_>>(),
        vec![2, 3, 1]
    );
    let s = move_down(&s, 2);
    assert_eq!(
        s.items.iter().map(|i| i.id).collect::<Vec<_>>(),
        vec![3, 2, 1]
    );
    let s = move_to_bottom(&s, 3);
    assert_eq!(
        s.items.iter().map(|i| i.id).collect::<Vec<_>>(),
        vec![2, 1, 3]
    );
}

#[test]
fn filter_and_indexing_support_text_images_screenshots_and_row_index() {
    let policy = default_history_policy();
    let s = push_item(
        &empty_history(),
        text_draft("Hello Wayland CopyR\nline2", ItemSource::Clipboard),
        &policy,
        1,
    )
    .state;
    let s = push_item(
        &s,
        image_draft_from_png(&sample_png(4), 1920, 1080, ItemSource::Screenshot),
        &policy,
        2,
    )
    .state;
    let s = toggle_pin(&s, 2);

    assert_eq!(filter_items(&s, "wayland copyr", true).len(), 1);
    assert_eq!(filter_items(&s, "wayland copyr", false).len(), 0);
    assert_eq!(filter_items(&s, "截图 1920x1080", true).len(), 1);
    assert_eq!(filter_items(&s, "置顶 png", true).len(), 1);
    assert_eq!(recent_items(&s, 1).len(), 1);

    assert_eq!(item_at_display_index(&s, 1, true).map(|i| i.id), Some(2));
    assert_eq!(item_at_display_index(&s, 0, true), None);
    assert_eq!(item_at_display_index(&s, 0, false).map(|i| i.id), Some(2));

    assert_eq!(step_index(3, Some(0), 1), Some(1));
    assert_eq!(step_index(3, Some(0), -1), Some(2));
    assert_eq!(step_index(0, None, 1), None);

    assert_eq!(make_text_preview("abcdef", 4, 2), "abcd…");
    assert_eq!(make_text_preview("l1\nl2\nl3", 50, 2), "l1\nl2…");

    let hydrated = from_items(s.items.clone());
    assert_eq!(hydrated.next_id, 3);
}

#[test]
fn video_items_dedup_search_and_protect_thumbs() {
    let policy = default_history_policy();
    let hash = hash_video_mp4(b"fake-mp4-bytes-1");
    let meta = VideoMeta {
        width: 1280,
        height: 720,
        duration_ms: 4_500,
        frame_count: 135,
        fps: 30,
        byte_len: 524_288,
        mime: SharedStr::from("video/mp4"),
        file_path: SharedStr::from("/home/m/Videos/clip-demo.mp4"),
    };
    let s = push_item(
        &empty_history(),
        video_draft_from_mp4(hash.clone(), meta.clone(), ItemSource::VideoCapture),
        &policy,
        100,
    )
    .state;
    assert_eq!(s.items.len(), 1);
    assert_eq!(referenced_image_hashes(&s).len(), 0);
    assert!(referenced_thumb_hashes(&s).contains(&hash));

    assert_eq!(filter_items(&s, "mp4 1280x720", true).len(), 1);
    assert_eq!(filter_items(&s, "录屏 clip-demo", true).len(), 1);

    let dup = push_item(
        &s,
        video_draft_from_mp4(hash, meta, ItemSource::VideoCapture),
        &policy,
        200,
    );
    assert_eq!(dup.state.items.len(), 1);
    assert!(matches!(dup.effect, PushEffect::MovedToTop { id: 1 }));
}
