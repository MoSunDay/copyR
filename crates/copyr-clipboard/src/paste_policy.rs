//! Pure paste-shortcut selection policy, timing plan, and minimal XKB v1 keymap definition.

/// Evdev keycode for Left Control (`KEY_LEFTCTRL`).
pub const EVDEV_KEY_LEFTCTRL: u32 = 29;

/// Evdev keycode for Left Shift (`KEY_LEFTSHIFT`).
pub const EVDEV_KEY_LEFTSHIFT: u32 = 42;

/// Evdev keycode for `V` (`KEY_V`).
pub const EVDEV_KEY_V: u32 = 47;

/// XKB modifier mask bit for Shift.
pub const XKB_MOD_SHIFT: u32 = 1 << 0;

/// XKB modifier mask bit for Control.
pub const XKB_MOD_CTRL: u32 = 1 << 2;

/// Wayland `wl_keyboard::KeymapFormat::XkbV1` numeric value.
pub const WL_KEYMAP_FORMAT_XKB_V1: u32 = 1;

/// Metadata of the currently focused Wayland toplevel window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToplevelInfo {
    pub app_id: String,
    pub title: String,
}

/// Key combination injected to paste into the restored target window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasteShortcut {
    CtrlV,
    CtrlShiftV,
}

/// Pure configuration plan governing CopyQ-compatible auto-paste timing and terminal matching.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PastePlan {
    pub activate_pastes: bool,
    pub wait_after_raised_ms: u64,
    pub key_press_time_ms: u64,
    pub paste_ctrl_shift_v_apps: Vec<String>,
}

/// Outcome of executing an auto-paste sequence.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PasteOutcome {
    SkippedDisabled,
    Sent {
        shortcut: PasteShortcut,
        target_app_id: Option<String>,
    },
}

/// Default CopyQ-aligned auto-paste timing plan.
pub fn default_paste_plan() -> PastePlan {
    PastePlan {
        activate_pastes: true,
        wait_after_raised_ms: 50,
        key_press_time_ms: 25,
        paste_ctrl_shift_v_apps: vec![
            String::from("terminator-rust"),
            String::from("foot"),
            String::from("alacritty"),
            String::from("kitty"),
            String::from("wezterm"),
            String::from("gnome-terminal"),
            String::from("konsole"),
        ],
    }
}

/// Choose `Ctrl+Shift+V` for terminal windows and `Ctrl+V` for standard applications.
pub fn choose_paste_shortcut(
    active: Option<&ToplevelInfo>,
    ctrl_shift_v_apps: &[String],
) -> PasteShortcut {
    let Some(info) = active else {
        return PasteShortcut::CtrlV;
    };
    let app_lower = info.app_id.trim().to_ascii_lowercase();
    if app_lower.is_empty() {
        return PasteShortcut::CtrlV;
    }

    let is_terminal = ctrl_shift_v_apps.iter().any(|pattern| {
        let pat = pattern.trim().to_ascii_lowercase();
        !pat.is_empty() && (app_lower == pat || app_lower.contains(&pat))
    });

    if is_terminal {
        PasteShortcut::CtrlShiftV
    } else {
        PasteShortcut::CtrlV
    }
}

/// Return `(modifier_mask, press_keycodes_in_order)` for a [`PasteShortcut`].
pub fn key_sequence_for_shortcut(shortcut: PasteShortcut) -> (u32, Vec<u32>) {
    match shortcut {
        PasteShortcut::CtrlV => (XKB_MOD_CTRL, vec![EVDEV_KEY_LEFTCTRL, EVDEV_KEY_V]),
        PasteShortcut::CtrlShiftV => (
            XKB_MOD_CTRL | XKB_MOD_SHIFT,
            vec![EVDEV_KEY_LEFTCTRL, EVDEV_KEY_LEFTSHIFT, EVDEV_KEY_V],
        ),
    }
}

/// Minimal self-contained XKB v1 keymap defining `LCTL`, `LFSH`, and `V` (evdev + 8 offsets).
/// Null-terminated as required by `zwp_virtual_keyboard_v1.keymap`.
pub fn minimal_paste_xkb_keymap() -> &'static [u8] {
    b"xkb_keymap {\n\
xkb_keycodes \"evdev\" {\n\
  minimum = 8;\n\
  maximum = 255;\n\
  <LCTL> = 37;\n\
  <LFSH> = 50;\n\
  <AB04> = 55;\n\
};\n\
xkb_types \"minimal\" {\n\
  type \"ONE_LEVEL\" {\n\
    modifiers = none;\n\
    level_name[Level1] = \"Any\";\n\
  };\n\
  type \"TWO_LEVEL\" {\n\
    modifiers = Shift;\n\
    map[Shift] = Level2;\n\
    level_name[Level1] = \"Base\";\n\
    level_name[Level2] = \"Shift\";\n\
  };\n\
};\n\
xkb_compatibility \"minimal\" {\n\
  interpret Any+AnyOf(all) {\n\
    action = SetMods(modifiers=modMapMods,clearLocks);\n\
  };\n\
};\n\
xkb_symbols \"minimal\" {\n\
  key <LCTL> { type=\"ONE_LEVEL\", [ Control_L ] };\n\
  key <LFSH> { type=\"ONE_LEVEL\", [ Shift_L ] };\n\
  key <AB04> { type=\"TWO_LEVEL\", [ v, V ] };\n\
  modifier_map Control { <LCTL> };\n\
  modifier_map Shift { <LFSH> };\n\
};\n\
};\n\0"
}
