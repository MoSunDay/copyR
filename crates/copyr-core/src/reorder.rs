//! Pure functional item reordering transitions aligned with CopyQ shortcuts.

use crate::model::HistoryState;

/// Move a single item one slot up (`Ctrl+Up`).
pub fn move_up(state: &HistoryState, id: u64) -> HistoryState {
    let Some(idx) = state.items.iter().position(|item| item.id == id) else {
        return state.clone();
    };
    if idx == 0 {
        return state.clone();
    }
    let mut items = state.items.clone();
    items.swap(idx - 1, idx);
    HistoryState {
        items,
        next_id: state.next_id,
    }
}

/// Move a single item one slot down (`Ctrl+Down`).
pub fn move_down(state: &HistoryState, id: u64) -> HistoryState {
    let Some(idx) = state.items.iter().position(|item| item.id == id) else {
        return state.clone();
    };
    if idx + 1 >= state.items.len() {
        return state.clone();
    }
    let mut items = state.items.clone();
    items.swap(idx, idx + 1);
    HistoryState {
        items,
        next_id: state.next_id,
    }
}

/// Move a single item to the top of history (`Ctrl+Home`).
pub fn move_to_top(state: &HistoryState, id: u64) -> HistoryState {
    let Some(idx) = state.items.iter().position(|item| item.id == id) else {
        return state.clone();
    };
    if idx == 0 {
        return state.clone();
    }
    let mut items = state.items.clone();
    let item = items.remove(idx);
    items.insert(0, item);
    HistoryState {
        items,
        next_id: state.next_id,
    }
}

/// Move a single item to the bottom of history (`Ctrl+End`).
pub fn move_to_bottom(state: &HistoryState, id: u64) -> HistoryState {
    let Some(idx) = state.items.iter().position(|item| item.id == id) else {
        return state.clone();
    };
    if idx + 1 >= state.items.len() {
        return state.clone();
    }
    let mut items = state.items.clone();
    let item = items.remove(idx);
    items.push(item);
    HistoryState {
        items,
        next_id: state.next_id,
    }
}
