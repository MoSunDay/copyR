//! Pure cached and incremental search filter state backed by `Arc<Vec<usize>>`.

use std::sync::Arc;

use crate::filter::{item_matches_all, normalize_token};
use crate::model::{ClipboardItem, HistoryState};

/// Reusable search index cache for a single UI view (main window or quick menu).
#[derive(Clone, Debug, Default)]
pub struct FilterCache {
    history_rev: u64,
    query: String,
    case_insensitive: bool,
    tokens: Vec<String>,
    indices: Arc<Vec<usize>>,
    valid: bool,
}

/// Construct an empty [`FilterCache`].
pub fn new_filter_cache() -> FilterCache {
    FilterCache::default()
}

/// Filter history items with exact-key `Arc<Vec<usize>>` hit and monotonic incremental narrowing.
pub fn filter_items_cached(
    cache: &mut FilterCache,
    history_rev: u64,
    state: &HistoryState,
    query: &str,
    case_insensitive: bool,
) -> Arc<Vec<usize>> {
    if cache.valid
        && cache.history_rev == history_rev
        && cache.case_insensitive == case_insensitive
        && cache.query == query
    {
        return Arc::clone(&cache.indices);
    }

    let tokens: Vec<String> = query
        .split_whitespace()
        .map(|tok| normalize_token(tok, case_insensitive))
        .collect();

    let next_indices = if tokens.is_empty() {
        (0..state.items.len()).collect()
    } else if let Some(delta_start) =
        can_narrow_incrementally(cache, history_rev, case_insensitive, &tokens)
    {
        let delta_tokens = &tokens[delta_start..];
        cache
            .indices
            .iter()
            .copied()
            .filter(|&idx| {
                state
                    .items
                    .get(idx)
                    .is_some_and(|item| item_matches_all(item, delta_tokens, case_insensitive))
            })
            .collect()
    } else {
        state
            .items
            .iter()
            .enumerate()
            .filter_map(|(idx, item)| {
                item_matches_all(item, &tokens, case_insensitive).then_some(idx)
            })
            .collect()
    };

    cache.history_rev = history_rev;
    cache.query.clear();
    cache.query.push_str(query);
    cache.case_insensitive = case_insensitive;
    cache.tokens = tokens;
    cache.indices = Arc::new(next_indices);
    cache.valid = true;
    Arc::clone(&cache.indices)
}

/// Materialize `(index, &ClipboardItem)` tuples from cached indices for legacy UI call sites.
pub fn materialize_filtered_items<'a>(
    state: &'a HistoryState,
    indices: &[usize],
) -> Vec<(usize, &'a ClipboardItem)> {
    indices
        .iter()
        .filter_map(|&idx| state.items.get(idx).map(|item| (idx, item)))
        .collect()
}

/// Returns the first token index in `new_tokens` that must be checked against `cache.indices`
/// when `new_tokens` monotonically refines `cache.tokens` on the same `history_rev`.
fn can_narrow_incrementally(
    cache: &FilterCache,
    history_rev: u64,
    case_insensitive: bool,
    new_tokens: &[String],
) -> Option<usize> {
    if !cache.valid
        || cache.history_rev != history_rev
        || cache.case_insensitive != case_insensitive
        || cache.tokens.is_empty()
        || new_tokens.len() < cache.tokens.len()
    {
        return None;
    }
    let prev_len = cache.tokens.len();
    for i in 0..(prev_len - 1) {
        if new_tokens[i] != cache.tokens[i] {
            return None;
        }
    }
    let last_prev = &cache.tokens[prev_len - 1];
    let last_new = &new_tokens[prev_len - 1];
    if last_new == last_prev {
        if new_tokens.len() == prev_len {
            return None;
        }
        return Some(prev_len);
    }
    if last_new.starts_with(last_prev.as_str()) {
        return Some(prev_len - 1);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::filter::filter_items;
    use crate::history::{empty_history, push_item};
    use crate::model::{default_history_policy, text_draft, ItemSource};

    #[test]
    fn filter_cache_exact_hit_incremental_narrowing_and_cjk_match_full_scan() {
        let policy = default_history_policy();
        let mut h = empty_history();
        for (i, text) in [
            "剪贴板配置 alpha-01",
            "剪贴板配置 alpha-012",
            "剪贴板列表 beta-99",
            "Pure ASCII Gamma-7",
        ]
        .iter()
        .enumerate()
        {
            h = push_item(
                &h,
                text_draft(*text, ItemSource::Clipboard),
                &policy,
                i as u64,
            )
            .state;
        }
        let mut cache = new_filter_cache();
        for q in [
            "",
            "剪贴板",
            "剪贴板 alpha",
            "剪贴板 alpha-01",
            "剪贴板 alpha-012",
            "未命中查询",
            "gamma",
        ] {
            let expected: Vec<usize> = filter_items(&h, q, true)
                .into_iter()
                .map(|(i, _)| i)
                .collect();
            let got = filter_items_cached(&mut cache, 7, &h, q, true);
            assert_eq!(*got, expected, "query={q}");
            let hit = filter_items_cached(&mut cache, 7, &h, q, true);
            assert!(Arc::ptr_eq(&got, &hit));
        }
        let next_rev = filter_items_cached(&mut cache, 8, &h, "gamma", true);
        assert_eq!(next_rev.len(), 1);
    }
}
