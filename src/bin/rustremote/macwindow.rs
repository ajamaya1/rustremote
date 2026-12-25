//! The Mac's own window buttons, moved into the session list.

use objc2::rc::Retained;
use objc2_app_kit::{NSView, NSWindowButton};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

/// Where the first button's middle goes, from the window's top left.
pub const MIDDLE: (f64, f64) = (26.0, 27.0);

/// Called with every picture: macOS puts them back when the window changes.
pub fn place_buttons(frame: &impl HasWindowHandle) {
    let Ok(RawWindowHandle::AppKit(h)) = frame.window_handle().map(|h| h.as_raw()) else { return };
    // SAFETY: the window's own view, alive while its frame is, on the main thread.
    let Some(view) = (unsafe { Retained::retain(h.ns_view.as_ptr().cast::<NSView>()) }) else { return };
    let Some(window) = view.window() else { return };
    let kinds = [NSWindowButton::CloseButton, NSWindowButton::MiniaturizeButton, NSWindowButton::ZoomButton];
    let buttons: Vec<_> = kinds.into_iter().filter_map(|k| window.standardWindowButton(k)).collect();
    let [first, second, _] = &buttons[..] else { return };
    // SAFETY: plain questions about live views.
    let Some(bar) = (unsafe { first.superview().and_then(|v| v.superview()) }) else { return };
    let (size, step) = (first.frame().size, second.frame().origin.x - first.frame().origin.x);
    // The strip that holds them has to be tall enough, or they can't be clicked.
    let height = MIDDLE.1 * 2.0;
    let mut r = bar.frame();
    let top = window.frame().size.height;
    if r.size.height != height || r.origin.y != top - height {
        r.size.height = height;
        r.origin.y = top - height;
        bar.setFrame(r);
    }
    for (i, b) in buttons.iter().enumerate() {
        let mut at = b.frame().origin;
        let want = (MIDDLE.0 - size.width / 2.0 + step * i as f64, MIDDLE.1 - size.height / 2.0);
        if (at.x, at.y) != want {
            (at.x, at.y) = want;
            b.setFrameOrigin(at);
        }
    }
}
