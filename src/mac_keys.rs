//! The "Mac commands" menu and its keys, for every version of the app.

use crate::keys;

pub const CMD: u32 = keys::SUPER_L;
pub const OPT: u32 = keys::ALT_L;
pub const CTRL: u32 = keys::CONTROL_L;
pub const SHIFT: u32 = keys::SHIFT_L;
pub const K_TAB: u32 = 0xff09;
pub const K_RETURN: u32 = 0xff0d;
pub const K_ESC: u32 = 0xff1b;
pub const K_LEFT: u32 = 0xff51;
pub const K_UP: u32 = 0xff52;
pub const K_RIGHT: u32 = 0xff53;
pub const K_DOWN: u32 = 0xff54;
pub const K_F3: u32 = 0xffc0;

/// A Mac keyboard shortcut: modifiers held while `key` is tapped.
pub struct MacCombo {
    pub label: &'static str,
    pub keys: &'static str,
    pub mods: &'static [u32],
    pub key: u32,
}

const fn mc(label: &'static str, keys: &'static str, mods: &'static [u32], key: u32) -> MacCombo {
    MacCombo { label, keys, mods, key }
}

/// The "Mac" menu, in groups.
pub const MAC_MENU: &[(&str, &[MacCombo])] = &[
    (
        "Apps & windows",
        &[
            mc("App switcher", "⌘ Tab", &[CMD], K_TAB),
            mc("Next window of this app", "⌘ `", &[CMD], '`' as u32),
            mc("Close window", "⌘ W", &[CMD], 'w' as u32),
            mc("Minimize window", "⌘ M", &[CMD], 'm' as u32),
            mc("Hide app", "⌘ H", &[CMD], 'h' as u32),
            mc("Quit app", "⌘ Q", &[CMD], 'q' as u32),
            mc("Full screen on/off", "⌃ ⌘ F", &[CTRL, CMD], 'f' as u32),
            mc("Force Quit…", "⌥ ⌘ Esc", &[OPT, CMD], K_ESC),
        ],
    ),
    (
        "System",
        &[
            mc("Spotlight search", "⌘ Space", &[CMD], ' ' as u32),
            mc("Mission Control", "⌃ ↑", &[CTRL], K_UP),
            mc("App windows (App Exposé)", "⌃ ↓", &[CTRL], K_DOWN),
            mc("Show desktop", "⌘ F3", &[CMD], K_F3),
            mc("Previous desktop (Space)", "⌃ ←", &[CTRL], K_LEFT),
            mc("Next desktop (Space)", "⌃ →", &[CTRL], K_RIGHT),
            mc("Emoji & symbols", "⌃ ⌘ Space", &[CTRL, CMD], ' ' as u32),
            mc("Lock screen", "⌃ ⌘ Q", &[CTRL, CMD], 'q' as u32),
            mc("Log out…", "⇧ ⌘ Q", &[SHIFT, CMD], 'q' as u32),
        ],
    ),
    (
        "Screenshots (saved on the Mac)",
        &[
            mc("Whole screen", "⇧ ⌘ 3", &[SHIFT, CMD], '3' as u32),
            mc("Selected area", "⇧ ⌘ 4", &[SHIFT, CMD], '4' as u32),
            mc("Screenshot / recording toolbar", "⇧ ⌘ 5", &[SHIFT, CMD], '5' as u32),
        ],
    ),
    (
        "Control key (Terminal and editors)",
        &[
            mc("Interrupt", "⌃ C", &[CTRL], 'c' as u32),
            mc("End of input / exit shell", "⌃ D", &[CTRL], 'd' as u32),
            mc("Suspend", "⌃ Z", &[CTRL], 'z' as u32),
            mc("Clear screen", "⌃ L", &[CTRL], 'l' as u32),
            mc("Start of line", "⌃ A", &[CTRL], 'a' as u32),
            mc("End of line", "⌃ E", &[CTRL], 'e' as u32),
        ],
    ),
];

/// Keysym for a key name typed in the custom-shortcut box.
pub fn parse_key_name(name: &str) -> Option<u32> {
    let n = name.trim().to_lowercase();
    let mut chars = n.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        return keys::char_keysym(c as u32);
    }
    if let Some(f) = n.strip_prefix('f').and_then(|d| d.parse::<u32>().ok()) {
        if (1..=19).contains(&f) {
            return Some(0xffbe + f - 1);
        }
    }
    Some(match n.as_str() {
        "tab" => K_TAB,
        "space" => ' ' as u32,
        "esc" | "escape" => K_ESC,
        "return" | "enter" => K_RETURN,
        "delete" | "backspace" => 0xff08,
        "fwddelete" | "forwarddelete" | "del" => 0xffff,
        "up" => K_UP,
        "down" => K_DOWN,
        "left" => K_LEFT,
        "right" => K_RIGHT,
        "home" => 0xff50,
        "end" => 0xff57,
        "pageup" | "pgup" => 0xff55,
        "pagedown" | "pgdn" => 0xff56,
        _ => return None,
    })
}
