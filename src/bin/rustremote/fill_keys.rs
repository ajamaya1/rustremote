//! Which keys make a text, for Microsoft's Remote Desktop control: it takes
//! key positions, not characters. The other PC uses the keyboard layout this
//! one had when the connection started, so that one is used here too. Anything
//! that can't be made with certainty is refused.

use rustremote::fill::{Fill, Press};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyState, GetKeyboardLayout, MapVirtualKeyExW, ToUnicodeEx, VkKeyScanExW, MAPVK_VK_TO_VSC_EX,
};

/// A keyboard layout, as Windows names it.
type Hkl = isize;

/// (extended, scan code)
type ScanKey = (bool, u8);

const SHIFT: (ScanKey, usize) = ((false, 0x2a), 0x10);
const CTRL: (ScanKey, usize) = ((false, 0x1d), 0x11);
const ALT: (ScanKey, usize) = ((false, 0x38), 0x12);

/// The keyboard layout in use now.
pub fn layout() -> Hkl {
    // SAFETY: no pointers; 0 means this thread.
    unsafe { GetKeyboardLayout(0) }
}

pub fn caps_lock() -> bool {
    // SAFETY: no pointers.
    unsafe { GetKeyState(0x14) & 1 != 0 }
}

/// Shift, Ctrl, Alt or a Windows key is held: it would change what is typed.
pub fn holding() -> bool {
    // SAFETY: no pointers.
    [0x10, 0x11, 0x12, 0x5b, 0x5c].iter().any(|k| unsafe { GetAsyncKeyState(*k) } < 0)
}

/// The keys to hold down together for one character, the last one being the
/// character's own. None if this keyboard doesn't have it.
fn keys_for(c: char, layout: Hkl) -> Option<Vec<ScanKey>> {
    let mut unit = [0u16; 2];
    let [unit] = *c.encode_utf16(&mut unit) else { return None };
    // SAFETY: no pointers; an unknown layout only gives "not there".
    let found = unsafe { VkKeyScanExW(unit, layout) };
    let (vk, state) = (u32::from(found as u16 & 0xff), found as u16 >> 8);
    if found == -1 || !matches!(state, 0 | 1 | 6 | 7) {
        return None;
    }
    // SAFETY: no pointers.
    let code = unsafe { MapVirtualKeyExW(vk, MAPVK_VK_TO_VSC_EX, layout) };
    let (ext, code) = (code >> 8 == 0xe0, (code & 0xff) as u8);
    if code == 0 {
        return None;
    }
    let mods = [(state & 2 != 0, CTRL), (state & 4 != 0, ALT), (state & 1 != 0, SHIFT)];
    // Ask the other way round: accent keys wait for a letter, and some layouts lie.
    let mut held = [0u8; 256];
    for (_, (_, vk)) in mods.iter().filter(|m| m.0) {
        held[*vk] = 0x80;
    }
    let mut out = [0u16; 8];
    // SAFETY: `held` has the 256 entries this reads, `out` the length passed.
    // Flag 4: leaves the state of the real keyboard alone.
    let n = unsafe { ToUnicodeEx(vk, code.into(), held.as_ptr(), out.as_mut_ptr(), out.len() as i32, 4, layout) };
    if n != 1 || out[0] != unit {
        return None;
    }
    Some(mods.iter().filter(|m| m.0).map(|(_, (k, _))| *k).chain([(ext, code)]).collect())
}

/// Every key press for this login, or why it can't be typed.
pub fn strokes(fill: &Fill, layout: Hkl) -> Result<Vec<Vec<ScanKey>>, String> {
    fill.presses()
        .map(|p| match p {
            Press::Tab => Some(vec![(false, 0x0f)]),
            Press::Enter => Some(vec![(false, 0x1c)]),
            Press::Char(c) => keys_for(c, layout),
        })
        .collect::<Option<_>>()
        .ok_or_else(|| "This has a character that isn't on this PC's keyboard layout, so nothing was typed. Type it by hand.".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetKeyboardLayoutList;

    #[test]
    fn every_key_makes_its_character() {
        // The layouts this PC has loaded; none is added.
        let mut list = [0; 32];
        // SAFETY: the length passed is the list's.
        let n = unsafe { GetKeyboardLayoutList(list.len() as i32, list.as_mut_ptr()) };
        assert!(n > 0);
        for l in &list[..n as usize] {
            let all: String = (' '..='~').collect();
            let fill = |t: &str| Fill::one(t.to_string().into(), true);
            let us = *l as u32 >> 16 == 0x0409;
            match strokes(&fill(&all), *l) {
                Ok(k) => {
                    assert_eq!(k.len(), all.len() + 1);
                    assert_eq!(k.last().unwrap(), &[(false, 0x1c)]);
                    if us {
                        assert_eq!(k[0], [(false, 0x39)]);
                        assert_eq!(k['a' as usize - 32], [(false, 0x1e)]);
                        assert_eq!(k['A' as usize - 32], [(false, 0x2a), (false, 0x1e)]);
                        assert_eq!(k['@' as usize - 32], [(false, 0x2a), (false, 0x03)]);
                    }
                }
                Err(_) => assert!(!us, "a US keyboard has them all"),
            }
            assert!(strokes(&fill("a\u{1f511}"), *l).is_err());
            assert!(strokes(&fill("漢"), *l).is_err());
        }
    }
}
