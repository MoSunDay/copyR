//! Normalized keyboard shortcut value types, CopyQ-compatible parsing/formatting, and XKB keysym mapping.

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Keyboard modifier bitflags represented as an immutable value record.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub struct Modifiers {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub super_key: bool,
}

pub const MOD_NONE: Modifiers = Modifiers {
    ctrl: false,
    alt: false,
    shift: false,
    super_key: false,
};

pub const MOD_CTRL: Modifiers = Modifiers {
    ctrl: true,
    alt: false,
    shift: false,
    super_key: false,
};

pub const MOD_ALT: Modifiers = Modifiers {
    ctrl: false,
    alt: true,
    shift: false,
    super_key: false,
};

pub const MOD_SHIFT: Modifiers = Modifiers {
    ctrl: false,
    alt: false,
    shift: true,
    super_key: false,
};

pub const MOD_SUPER: Modifiers = Modifiers {
    ctrl: false,
    alt: false,
    shift: false,
    super_key: true,
};

/// Return true if no modifier key is held.
pub fn modifiers_empty(m: Modifiers) -> bool {
    !m.ctrl && !m.alt && !m.shift && !m.super_key
}

/// Canonical non-modifier key identifier covering all CopyQ & Wayland shortcuts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum KeyCode {
    Char(char),
    F1,
    F2,
    F3,
    F4,
    F5,
    F6,
    F7,
    F8,
    F9,
    F10,
    F11,
    F12,
    Enter,
    Esc,
    Tab,
    Backspace,
    Space,
    Del,
    Ins,
    Home,
    End,
    PageUp,
    PageDown,
    Up,
    Down,
    Left,
    Right,
    Print,
}

/// Immutable combination of modifier keys plus a single primary [`KeyCode`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Shortcut {
    pub modifiers: Modifiers,
    pub key: KeyCode,
}

/// Unified error type for shortcut parsing and synchronization.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum HotkeyError {
    #[error("empty shortcut string")]
    Empty,
    #[error("shortcut '{0}' is missing a non-modifier primary key")]
    MissingPrimaryKey(String),
    #[error("shortcut '{0}' contains multiple primary keys")]
    MultiplePrimaryKeys(String),
    #[error("unknown key token '{0}'")]
    UnknownKey(String),
    #[error("unsupported key for Wayfire export: '{0}'")]
    UnsupportedWayfireKey(String),
    #[error("I/O error: {0}")]
    Io(String),
}

/// Parse a CopyQ-style shortcut string (e.g. `Ctrl+Shift+X`, `alt+s`, `Shift+F10`, `Del`, `Ctrl+Plus`).
pub fn parse_shortcut(raw: &str) -> Result<Shortcut, HotkeyError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(HotkeyError::Empty);
    }
    if trimmed == "+" {
        return Ok(Shortcut {
            modifiers: MOD_NONE,
            key: KeyCode::Char('+'),
        });
    }
    let normalized = if let Some(prefix) = trimmed.strip_suffix("++") {
        format!("{prefix}+Plus")
    } else {
        trimmed.to_string()
    };

    let mut mods = MOD_NONE;
    let mut primary: Option<KeyCode> = None;

    for token in normalized.split('+').map(str::trim) {
        if token.is_empty() {
            continue;
        }
        match token.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => mods.ctrl = true,
            "alt" => mods.alt = true,
            "shift" => mods.shift = true,
            "super" | "meta" | "win" | "logo" => mods.super_key = true,
            _ => {
                let code = parse_key_code(token)?;
                if primary.replace(code).is_some() {
                    return Err(HotkeyError::MultiplePrimaryKeys(trimmed.to_string()));
                }
            }
        }
    }

    let key = primary.ok_or_else(|| HotkeyError::MissingPrimaryKey(trimmed.to_string()))?;
    Ok(Shortcut {
        modifiers: mods,
        key,
    })
}

/// Format a [`Shortcut`] into canonical CopyQ display order (`Ctrl+Alt+Shift+Super+Key`).
pub fn format_shortcut(shortcut: &Shortcut) -> String {
    let mut parts: Vec<String> = Vec::with_capacity(5);
    if shortcut.modifiers.ctrl {
        parts.push(String::from("Ctrl"));
    }
    if shortcut.modifiers.alt {
        parts.push(String::from("Alt"));
    }
    if shortcut.modifiers.shift {
        parts.push(String::from("Shift"));
    }
    if shortcut.modifiers.super_key {
        parts.push(String::from("Super"));
    }
    parts.push(format_key_code(shortcut.key));
    parts.join("+")
}

/// Map a standard XKB keysym (`u32`) received from Wayland `wl_keyboard` to a [`KeyCode`].
pub fn key_from_xkb_keysym(keysym: u32) -> Option<KeyCode> {
    match keysym {
        0xFF0D | 0xFF8D => Some(KeyCode::Enter),
        0xFF1B => Some(KeyCode::Esc),
        0xFF09 | 0xFE20 => Some(KeyCode::Tab),
        0xFF08 => Some(KeyCode::Backspace),
        0x0020 => Some(KeyCode::Space),
        0xFFFF | 0xFF9F => Some(KeyCode::Del),
        0xFF63 | 0xFF9E => Some(KeyCode::Ins),
        0xFF50 | 0xFF95 => Some(KeyCode::Home),
        0xFF57 | 0xFF9C => Some(KeyCode::End),
        0xFF55 | 0xFF9A => Some(KeyCode::PageUp),
        0xFF56 | 0xFF9B => Some(KeyCode::PageDown),
        0xFF52 | 0xFF97 => Some(KeyCode::Up),
        0xFF54 | 0xFF99 => Some(KeyCode::Down),
        0xFF51 | 0xFF96 => Some(KeyCode::Left),
        0xFF53 | 0xFF98 => Some(KeyCode::Right),
        0xFF61 | 0xFD1D => Some(KeyCode::Print),
        0xFFBE => Some(KeyCode::F1),
        0xFFBF => Some(KeyCode::F2),
        0xFFC0 => Some(KeyCode::F3),
        0xFFC1 => Some(KeyCode::F4),
        0xFFC2 => Some(KeyCode::F5),
        0xFFC3 => Some(KeyCode::F6),
        0xFFC4 => Some(KeyCode::F7),
        0xFFC5 => Some(KeyCode::F8),
        0xFFC6 => Some(KeyCode::F9),
        0xFFC7 => Some(KeyCode::F10),
        0xFFC8 => Some(KeyCode::F11),
        0xFFC9 => Some(KeyCode::F12),
        0x0021..=0x007E => {
            let ch = char::from_u32(keysym)?.to_ascii_uppercase();
            Some(KeyCode::Char(ch))
        }
        _ => None,
    }
}

fn parse_key_code(token: &str) -> Result<KeyCode, HotkeyError> {
    match token.to_ascii_lowercase().as_str() {
        "f1" => Ok(KeyCode::F1),
        "f2" => Ok(KeyCode::F2),
        "f3" => Ok(KeyCode::F3),
        "f4" => Ok(KeyCode::F4),
        "f5" => Ok(KeyCode::F5),
        "f6" => Ok(KeyCode::F6),
        "f7" => Ok(KeyCode::F7),
        "f8" => Ok(KeyCode::F8),
        "f9" => Ok(KeyCode::F9),
        "f10" => Ok(KeyCode::F10),
        "f11" => Ok(KeyCode::F11),
        "f12" => Ok(KeyCode::F12),
        "enter" | "return" => Ok(KeyCode::Enter),
        "esc" | "escape" => Ok(KeyCode::Esc),
        "tab" => Ok(KeyCode::Tab),
        "backspace" | "bksp" => Ok(KeyCode::Backspace),
        "space" => Ok(KeyCode::Space),
        "del" | "delete" => Ok(KeyCode::Del),
        "ins" | "insert" => Ok(KeyCode::Ins),
        "home" => Ok(KeyCode::Home),
        "end" => Ok(KeyCode::End),
        "pgup" | "pageup" | "page_up" => Ok(KeyCode::PageUp),
        "pgdown" | "pagedown" | "page_down" => Ok(KeyCode::PageDown),
        "up" => Ok(KeyCode::Up),
        "down" => Ok(KeyCode::Down),
        "left" => Ok(KeyCode::Left),
        "right" => Ok(KeyCode::Right),
        "print" | "sysrq" | "printscreen" => Ok(KeyCode::Print),
        "plus" | "+" => Ok(KeyCode::Char('+')),
        other => {
            let mut chars = other.chars();
            match (chars.next(), chars.next()) {
                (Some(ch), None) if ch.is_ascii_graphic() => {
                    Ok(KeyCode::Char(ch.to_ascii_uppercase()))
                }
                _ => Err(HotkeyError::UnknownKey(token.to_string())),
            }
        }
    }
}

fn format_key_code(code: KeyCode) -> String {
    match code {
        KeyCode::Char('+') => String::from("Plus"),
        KeyCode::Char(ch) => ch.to_ascii_uppercase().to_string(),
        KeyCode::F1 => String::from("F1"),
        KeyCode::F2 => String::from("F2"),
        KeyCode::F3 => String::from("F3"),
        KeyCode::F4 => String::from("F4"),
        KeyCode::F5 => String::from("F5"),
        KeyCode::F6 => String::from("F6"),
        KeyCode::F7 => String::from("F7"),
        KeyCode::F8 => String::from("F8"),
        KeyCode::F9 => String::from("F9"),
        KeyCode::F10 => String::from("F10"),
        KeyCode::F11 => String::from("F11"),
        KeyCode::F12 => String::from("F12"),
        KeyCode::Enter => String::from("Enter"),
        KeyCode::Esc => String::from("Esc"),
        KeyCode::Tab => String::from("Tab"),
        KeyCode::Backspace => String::from("Backspace"),
        KeyCode::Space => String::from("Space"),
        KeyCode::Del => String::from("Del"),
        KeyCode::Ins => String::from("Ins"),
        KeyCode::Home => String::from("Home"),
        KeyCode::End => String::from("End"),
        KeyCode::PageUp => String::from("PageUp"),
        KeyCode::PageDown => String::from("PageDown"),
        KeyCode::Up => String::from("Up"),
        KeyCode::Down => String::from("Down"),
        KeyCode::Left => String::from("Left"),
        KeyCode::Right => String::from("Right"),
        KeyCode::Print => String::from("Print"),
    }
}
