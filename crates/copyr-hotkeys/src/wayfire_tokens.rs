//! Pure Wayfire binding token normalizer, shell bin quoting, and `KeyCode -> KEY_*` mapper.

use std::collections::BTreeSet;

use crate::key::{HotkeyError, KeyCode};

/// Shell-quote `copyr_bin` when it contains whitespace or quote characters.
pub(crate) fn quote_wayfire_bin(bin: &str) -> String {
    if bin
        .bytes()
        .any(|b| b.is_ascii_whitespace() || b == b'\'' || b == b'"')
    {
        format!("'{}'", bin.replace('\'', "'\\''"))
    } else {
        bin.to_string()
    }
}

/// Normalize Wayfire binding atoms: strips `# comments`, splits adjacent `<ctrl><alt>` groups,
/// and sorts modifiers canonically for order-independent conflict detection.
pub(crate) fn split_wayfire_binding_atoms(raw: &str) -> BTreeSet<String> {
    let no_comment = raw.split('#').next().unwrap_or("");
    no_comment
        .split('|')
        .map(|part| {
            let expanded = part.replace("><", "> <");
            let mut mods = Vec::new();
            let mut keys = Vec::new();
            for tok in expanded.split_whitespace().map(|t| t.to_ascii_lowercase()) {
                if tok.starts_with('<') && tok.ends_with('>') {
                    mods.push(tok);
                } else {
                    keys.push(tok);
                }
            }
            mods.sort();
            mods.extend(keys);
            mods.join(" ")
        })
        .filter(|s| !s.is_empty())
        .collect()
}

pub(crate) fn key_to_wayfire_token(key: KeyCode) -> Result<String, HotkeyError> {
    if let KeyCode::Char(c) = key {
        if c.is_ascii_alphanumeric() {
            return Ok(format!("KEY_{}", c.to_ascii_uppercase()));
        }
    }
    let name = match key {
        KeyCode::Char('-') => "KEY_MINUS",
        KeyCode::Char('=') => "KEY_EQUAL",
        KeyCode::Char('[') => "KEY_LEFTBRACE",
        KeyCode::Char(']') => "KEY_RIGHTBRACE",
        KeyCode::Char(';') => "KEY_SEMICOLON",
        KeyCode::Char('\'') => "KEY_APOSTROPHE",
        KeyCode::Char(',') => "KEY_COMMA",
        KeyCode::Char('.') => "KEY_DOT",
        KeyCode::Char('/') => "KEY_SLASH",
        KeyCode::Char('\\') => "KEY_BACKSLASH",
        KeyCode::Char('`') => "KEY_GRAVE",
        KeyCode::F1 => "KEY_F1",
        KeyCode::F2 => "KEY_F2",
        KeyCode::F3 => "KEY_F3",
        KeyCode::F4 => "KEY_F4",
        KeyCode::F5 => "KEY_F5",
        KeyCode::F6 => "KEY_F6",
        KeyCode::F7 => "KEY_F7",
        KeyCode::F8 => "KEY_F8",
        KeyCode::F9 => "KEY_F9",
        KeyCode::F10 => "KEY_F10",
        KeyCode::F11 => "KEY_F11",
        KeyCode::F12 => "KEY_F12",
        KeyCode::Enter => "KEY_ENTER",
        KeyCode::Esc => "KEY_ESC",
        KeyCode::Tab => "KEY_TAB",
        KeyCode::Backspace => "KEY_BACKSPACE",
        KeyCode::Space => "KEY_SPACE",
        KeyCode::Del => "KEY_DELETE",
        KeyCode::Ins => "KEY_INSERT",
        KeyCode::Home => "KEY_HOME",
        KeyCode::End => "KEY_END",
        KeyCode::PageUp => "KEY_PAGEUP",
        KeyCode::PageDown => "KEY_PAGEDOWN",
        KeyCode::Up => "KEY_UP",
        KeyCode::Down => "KEY_DOWN",
        KeyCode::Left => "KEY_LEFT",
        KeyCode::Right => "KEY_RIGHT",
        KeyCode::Print => "KEY_PRINT",
        KeyCode::Char(other) => return Err(HotkeyError::UnsupportedWayfireKey(other.to_string())),
    };
    Ok(String::from(name))
}
