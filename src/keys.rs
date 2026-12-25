//! X11 keysyms, and the mapping from the viewer window's keys to them.

#[cfg(not(target_os = "ios"))]
use minifb::Key;

pub const SHIFT_L: u32 = 0xffe1;
pub const SHIFT_R: u32 = 0xffe2;
pub const CONTROL_L: u32 = 0xffe3;
pub const CONTROL_R: u32 = 0xffe4;
pub const ALT_L: u32 = 0xffe9; // Option on the Mac
pub const ALT_R: u32 = 0xffea;
pub const SUPER_L: u32 = 0xffeb; // Command on the Mac
pub const SUPER_R: u32 = 0xffec;

#[cfg(not(target_os = "ios"))]
pub fn is_modifier(k: Key) -> bool {
    matches!(
        k,
        Key::LeftShift
            | Key::RightShift
            | Key::LeftCtrl
            | Key::RightCtrl
            | Key::LeftAlt
            | Key::RightAlt
            | Key::LeftSuper
            | Key::RightSuper
    )
}

/// Modifier keysym. With `swap`, Windows Ctrl acts as Command and the Windows
/// key acts as Control, so Ctrl+C / Ctrl+V / Ctrl+Tab behave like on a Mac.
#[cfg(not(target_os = "ios"))]
pub fn modifier_keysym(k: Key, swap: bool) -> Option<u32> {
    Some(match (k, swap) {
        (Key::LeftShift, _) => SHIFT_L,
        (Key::RightShift, _) => SHIFT_R,
        (Key::LeftCtrl, false) => CONTROL_L,
        (Key::RightCtrl, false) => CONTROL_R,
        (Key::LeftCtrl, true) => SUPER_L,
        (Key::RightCtrl, true) => SUPER_R,
        (Key::LeftSuper, false) => SUPER_L,
        (Key::RightSuper, false) => SUPER_R,
        (Key::LeftSuper, true) => CONTROL_L,
        (Key::RightSuper, true) => CONTROL_R,
        (Key::LeftAlt, _) => ALT_L,
        (Key::RightAlt, _) => ALT_R,
        _ => return None,
    })
}

/// Keys that produce text. Normally their characters arrive through the
/// window's character callback (so Shift/layout are respected); this unshifted
/// keysym is only used when Ctrl/Alt/Cmd is held, e.g. Cmd+C.
#[cfg(not(target_os = "ios"))]
pub fn printable_keysym(k: Key) -> Option<u32> {
    use Key::*;
    let c = match k {
        A => 'a', B => 'b', C => 'c', D => 'd', E => 'e', F => 'f', G => 'g', H => 'h',
        I => 'i', J => 'j', K => 'k', L => 'l', M => 'm', N => 'n', O => 'o', P => 'p',
        Q => 'q', R => 'r', S => 's', T => 't', U => 'u', V => 'v', W => 'w', X => 'x',
        Y => 'y', Z => 'z',
        Key0 => '0', Key1 => '1', Key2 => '2', Key3 => '3', Key4 => '4',
        Key5 => '5', Key6 => '6', Key7 => '7', Key8 => '8', Key9 => '9',
        Space => ' ', Apostrophe => '\'', Backquote => '`', Backslash => '\\', Comma => ',',
        Equal => '=', LeftBracket => '[', Minus => '-', Period => '.', RightBracket => ']',
        Semicolon => ';', Slash => '/',
        NumPad0 => return Some(0xffb0), NumPad1 => return Some(0xffb1),
        NumPad2 => return Some(0xffb2), NumPad3 => return Some(0xffb3),
        NumPad4 => return Some(0xffb4), NumPad5 => return Some(0xffb5),
        NumPad6 => return Some(0xffb6), NumPad7 => return Some(0xffb7),
        NumPad8 => return Some(0xffb8), NumPad9 => return Some(0xffb9),
        NumPadDot => return Some(0xffae), NumPadSlash => return Some(0xffaf),
        NumPadAsterisk => return Some(0xffaa), NumPadMinus => return Some(0xffad),
        NumPadPlus => return Some(0xffab),
        _ => return None,
    };
    Some(c as u32)
}

/// Non-text keys: sent directly as press/release.
#[cfg(not(target_os = "ios"))]
pub fn special_keysym(k: Key) -> Option<u32> {
    use Key::*;
    Some(match k {
        Backspace => 0xff08,
        Tab => 0xff09,
        Enter => 0xff0d,
        NumPadEnter => 0xff8d,
        Escape => 0xff1b,
        Insert => 0xff63,
        Delete => 0xffff,
        Home => 0xff50,
        End => 0xff57,
        PageUp => 0xff55,
        PageDown => 0xff56,
        Left => 0xff51,
        Up => 0xff52,
        Right => 0xff53,
        Down => 0xff54,
        F1 => 0xffbe, F2 => 0xffbf, F3 => 0xffc0, F4 => 0xffc1, F5 => 0xffc2,
        F6 => 0xffc3, F7 => 0xffc4, F8 => 0xffc5, F9 => 0xffc6, F10 => 0xffc7,
        F11 => 0xffc8, F12 => 0xffc9, F13 => 0xffca, F14 => 0xffcb, F15 => 0xffcc,
        CapsLock => 0xffe5,
        NumLock => 0xff7f,
        ScrollLock => 0xff14,
        Pause => 0xff13,
        Menu => 0xff67,
        _ => return None,
    })
}

/// Keysym for a Unicode character from the text callback.
pub fn char_keysym(c: u32) -> Option<u32> {
    if c < 0x20 || c == 0x7f || (0x80..0xa0).contains(&c) {
        return None;
    }
    Some(if c < 0x100 { c } else { 0x0100_0000 | c })
}
