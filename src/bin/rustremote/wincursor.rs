//! The Mac's pointer shape as a real Windows cursor. Windows moves it itself,
//! so it never trails behind the mouse the way a drawn one does.

use std::sync::{Mutex, MutexGuard};

use rustremote::decode::Cursor;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{CreateBitmap, CreateDIBSection, DeleteObject, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS};
use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows_sys::Win32::UI::WindowsAndMessaging::{CreateIconIndirect, DestroyCursor, GetCursor, LoadCursorW, SetCursor, HTCLIENT, ICONINFO, IDC_ARROW, WM_NCDESTROY, WM_SETCURSOR};

/// The cursor to show over the content of these windows; the others have the
/// app's usual one.
static ACTIVE: Mutex<Vec<(HWND, isize)>> = Mutex::new(Vec::new());
const SUBCLASS_ID: usize = 0x5252;
const MAX_SIDE: usize = 256;

fn active() -> MutexGuard<'static, Vec<(HWND, isize)>> {
    ACTIVE.lock().unwrap_or_else(|e| e.into_inner())
}

pub struct NativeCursor {
    handle: isize,
    pub scale: f32,
}

/// The shape at `scale`, as BGRA with separate alpha, and its size.
fn pixels(c: &Cursor, scale: f32) -> (Vec<u32>, usize, usize) {
    let side = |n: usize| ((n as f32 * scale).round() as usize).clamp(1, MAX_SIDE);
    let (w, h) = (side(c.w), side(c.h));
    let at = |x: i32, y: i32| -> [f32; 4] {
        if x < 0 || y < 0 || x as usize >= c.w || y as usize >= c.h || !c.mask[y as usize * c.w + x as usize] {
            return [0.0; 4];
        }
        let p = c.pixels[y as usize * c.w + x as usize];
        [(p >> 16 & 255) as f32, (p >> 8 & 255) as f32, (p & 255) as f32, 1.0]
    };
    let mut out = Vec::with_capacity(w * h);
    for y in 0..h {
        for x in 0..w {
            let fx = (x as f32 + 0.5) * c.w as f32 / w as f32 - 0.5;
            let fy = (y as f32 + 0.5) * c.h as f32 / h as f32 - 0.5;
            let (x0, y0) = (fx.floor(), fy.floor());
            let (dx, dy) = (fx - x0, fy - y0);
            let mut s = [0f32; 4];
            for (ox, oy, k) in [(0, 0, (1.0 - dx) * (1.0 - dy)), (1, 0, dx * (1.0 - dy)), (0, 1, (1.0 - dx) * dy), (1, 1, dx * dy)] {
                let p = at(x0 as i32 + ox, y0 as i32 + oy);
                for i in 0..4 {
                    s[i] += p[i] * k;
                }
            }
            let ch = |i: usize| if s[3] > 0.0 { (s[i] / s[3]).round().min(255.0) as u32 } else { 0 };
            out.push(((s[3] * 255.0).round() as u32) << 24 | ch(0) << 16 | ch(1) << 8 | ch(2));
        }
    }
    (out, w, h)
}

impl NativeCursor {
    pub fn new(c: &Cursor, scale: f32) -> Option<Self> {
        let (px, w, h) = pixels(c, scale);
        let hot = |v: usize, side: usize| ((v as f32 * scale).round() as usize).min(side - 1) as u32;
        // SAFETY: plain GDI calls; `bits` holds w*h 32-bit pixels while the
        // bitmap lives, and both bitmaps are copied before they are deleted.
        unsafe {
            let mut info: BITMAPINFO = std::mem::zeroed();
            info.bmiHeader = BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                biHeight: -(h as i32),
                biPlanes: 1,
                biBitCount: 32,
                ..std::mem::zeroed()
            };
            let mut bits = std::ptr::null_mut();
            let color = CreateDIBSection(0, &info, DIB_RGB_COLORS, &mut bits, 0, 0);
            if color == 0 || bits.is_null() {
                return None;
            }
            std::ptr::copy_nonoverlapping(px.as_ptr(), bits.cast::<u32>(), px.len());
            let and = vec![0u8; w.div_ceil(16) * 2 * h];
            let mask = CreateBitmap(w as i32, h as i32, 1, 1, and.as_ptr().cast());
            let ii = ICONINFO { fIcon: 0, xHotspot: hot(c.hot_x, w), yHotspot: hot(c.hot_y, h), hbmMask: mask, hbmColor: color };
            let handle = CreateIconIndirect(&ii);
            DeleteObject(mask);
            DeleteObject(color);
            (handle != 0).then_some(Self { handle, scale })
        }
    }

    /// Use it over the content of `window` until `release`.
    pub fn show(&self, window: HWND) {
        release(window);
        active().push((window, self.handle));
        // SAFETY: called on the window's own (UI) thread; adding the same
        // procedure and id again has no effect.
        unsafe {
            SetWindowSubclass(window, Some(on_message), SUBCLASS_ID, 0);
            SetCursor(self.handle);
        }
    }
}

/// Back to the app's usual cursor in this window with the next mouse movement.
pub fn release(window: HWND) {
    active().retain(|(w, _)| *w != window);
}

impl Drop for NativeCursor {
    fn drop(&mut self) {
        active().retain(|(_, c)| *c != self.handle);
        // SAFETY: the handle is ours. Windows refuses to destroy the cursor
        // on screen, which would leak it, so that one is swapped out first.
        unsafe {
            if GetCursor() == self.handle {
                SetCursor(LoadCursorW(0, IDC_ARROW));
            }
            DestroyCursor(self.handle);
        }
    }
}

// SAFETY: only Windows calls this, for the window it was installed on.
unsafe extern "system" fn on_message(w: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _: usize, _: usize) -> LRESULT {
    if msg == WM_NCDESTROY {
        RemoveWindowSubclass(w, Some(on_message), SUBCLASS_ID);
        release(w);
    }
    if msg == WM_SETCURSOR && (lp & 0xffff) as u32 == HTCLIENT {
        let c = active().iter().find(|(x, _)| *x == w).map(|(_, c)| *c);
        if let Some(c) = c {
            SetCursor(c);
            return 1;
        }
    }
    DefSubclassProc(w, msg, wp, lp)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::UI::WindowsAndMessaging::GetIconInfo;

    #[test]
    fn each_window_has_its_own() {
        let c = Cursor { w: 1, h: 1, hot_x: 0, hot_y: 0, pixels: vec![0], mask: vec![true] };
        let shown = |w: HWND| active().iter().find(|(x, _)| *x == w).map(|(_, c)| *c);
        let (a, b) = (NativeCursor::new(&c, 1.0).unwrap(), NativeCursor::new(&c, 1.0).unwrap());
        // No windows have these handles, so nothing on screen changes.
        a.show(-11);
        b.show(-12);
        assert_eq!((shown(-11), shown(-12)), (Some(a.handle), Some(b.handle)));
        // One session drawing again leaves the pointer over the other alone.
        release(-11);
        assert_eq!((shown(-11), shown(-12)), (None, Some(b.handle)));
        drop(b);
        assert_eq!(shown(-12), None);
    }

    #[test]
    fn keeps_shape_and_hotspot() {
        let c = Cursor { w: 4, h: 2, hot_x: 3, hot_y: 1, pixels: vec![0x112233; 8], mask: vec![true, false, true, true, true, true, true, true] };
        let (px, w, h) = pixels(&c, 1.0);
        assert_eq!((w, h, px[0], px[1]), (4, 2, 0xff112233, 0));
        let (px, w, h) = pixels(&c, 2.0);
        assert_eq!((w, h), (8, 4));
        assert!(px.iter().all(|p| p >> 24 == 0 || p & 0xffffff == 0x112233), "no dark edges");
        let n = NativeCursor::new(&c, 2.0).unwrap();
        // Dropping the cursor on screen still destroys it.
        let on_screen = NativeCursor::new(&c, 1.0).unwrap();
        let handle = on_screen.handle;
        // SAFETY: a live cursor handle, then only a query about it.
        unsafe {
            SetCursor(handle);
            drop(on_screen);
            let mut ii: ICONINFO = std::mem::zeroed();
            assert_eq!(GetIconInfo(handle, &mut ii), 0, "destroyed, not leaked");
        }
        // SAFETY: fills a plain struct; the bitmaps it returns are ours to delete.
        unsafe {
            let mut ii: ICONINFO = std::mem::zeroed();
            assert_ne!(GetIconInfo(n.handle, &mut ii), 0);
            assert_eq!((ii.fIcon, ii.xHotspot, ii.yHotspot), (0, 6, 2));
            DeleteObject(ii.hbmMask);
            DeleteObject(ii.hbmColor);
        }
    }
}
