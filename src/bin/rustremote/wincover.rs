//! What Windows shows of the app's windows outside of them.
//!
//! Taskbar and Alt+Tab show a small picture of a window. For a minimised one
//! that is the last thing it drew, maybe a session, also when the vault has
//! locked since. So while the vault is locked, Windows gets a picture from
//! here instead: the app's icon.
//!
//! And, if the user wants it, screenshots and screen sharing leave the windows
//! out.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

use eframe::egui::Color32;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::{
    DwmInvalidateIconicBitmaps, DwmSetIconicLivePreviewBitmap, DwmSetIconicThumbnail, DwmSetWindowAttribute, DWMWA_FORCE_ICONIC_REPRESENTATION, DWMWA_HAS_ICONIC_BITMAP,
};
use windows_sys::Win32::Graphics::Gdi::{CreateDIBSection, DeleteObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP};
use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetClientRect, GetWindowPlacement, IsIconic, SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE, WDA_NONE, WINDOWPLACEMENT, WM_DWMSENDICONICLIVEPREVIEWBITMAP, WM_DWMSENDICONICTHUMBNAIL,
    WM_NCDESTROY,
};

const SUBCLASS_ID: usize = 0x5254;

#[derive(Clone, Copy, PartialEq)]
struct Told {
    window: HWND,
    locked: bool,
    fill: Color32,
    unseen: bool,
}

thread_local! {
    /// What Windows was last told, by window. All on the windows' thread.
    static TOLD: RefCell<Vec<Told>> = const { RefCell::new(Vec::new()) };
}

/// What the user chose, also while the vault with the settings is locked.
static LEAVE_OUT: AtomicBool = AtomicBool::new(false);

/// Leave the app's windows out of screenshots and screen sharing?
pub fn leave_out(yes: bool) {
    LEAVE_OUT.store(yes, Ordering::Relaxed);
}

/// Called with every picture of a window. `fill`: the colour behind the icon.
pub fn set(window: HWND, locked: bool, fill: Color32) {
    if window == 0 {
        return;
    }
    let unseen = LEAVE_OUT.load(Ordering::Relaxed);
    let now = Told { window, locked, fill, unseen };
    let before = TOLD.with_borrow_mut(|t| match t.iter_mut().find(|t| t.window == window) {
        Some(t) => Some(std::mem::replace(t, now)),
        None => {
            t.push(now);
            None
        }
    });
    // SAFETY: the window is ours and this is its thread; the flag outlives the
    // calls. An older Windows refuses what it doesn't know.
    unsafe {
        if before.is_none() {
            SetWindowSubclass(window, Some(on_message), SUBCLASS_ID, 0);
        }
        if before.map_or(locked, |b| b.locked != locked) {
            let on = i32::from(locked);
            for what in [DWMWA_HAS_ICONIC_BITMAP, DWMWA_FORCE_ICONIC_REPRESENTATION] {
                DwmSetWindowAttribute(window, what as u32, std::ptr::from_ref(&on).cast(), 4);
            }
        }
        if locked && before != Some(now) {
            DwmInvalidateIconicBitmaps(window);
        }
        if before.map_or(unseen, |b| b.unseen != unseen) {
            SetWindowDisplayAffinity(window, if unseen { WDA_EXCLUDEFROMCAPTURE } else { WDA_NONE });
        }
    }
}

/// The icon as red, green, blue and how solid, 256 pixels wide.
fn icon() -> &'static eframe::egui::IconData {
    static ICON: OnceLock<eframe::egui::IconData> = OnceLock::new();
    ICON.get_or_init(|| eframe::icon_data::from_png_bytes(include_bytes!("../../../assets/icon-256.png")).unwrap_or_default())
}

/// The icon in the middle of a plain area, as Windows wants its pixels.
fn picture(w: usize, h: usize, fill: Color32) -> Vec<u32> {
    let mut out = vec![0xff00_0000 | u32::from(fill.r()) << 16 | u32::from(fill.g()) << 8 | u32::from(fill.b()); w * h];
    let i = icon();
    let side = (w.min(h) / 2).min(i.width as usize);
    if side == 0 || i.width != i.height {
        return out;
    }
    let (left, top, from) = ((w - side) / 2, (h - side) / 2, i.width as usize);
    for y in 0..side {
        for x in 0..side {
            // The average of the icon's pixels that fall on this one.
            let span = |n: usize| n * from / side..((n + 1) * from).div_ceil(side).min(from);
            let (mut sum, mut n) = ([0u32; 4], 0);
            for (sy, sx) in span(y).flat_map(|sy| span(x).map(move |sx| (sy, sx))) {
                let p = &i.rgba[(sy * from + sx) * 4..][..4];
                let a = u32::from(p[3]);
                (0..3).for_each(|c| sum[c] += u32::from(p[c]) * a / 255);
                sum[3] += a;
                n += 1;
            }
            let a = sum[3] / n;
            let mix = |c: usize, under: u8| sum[c] / n + u32::from(under) * (255 - a) / 255;
            out[(top + y) * w + left + x] = 0xff00_0000 | mix(0, fill.r()).min(255) << 16 | mix(1, fill.g()).min(255) << 8 | mix(2, fill.b()).min(255);
        }
    }
    out
}

/// The size of the content, also while minimised.
fn content(w: HWND) -> (usize, usize) {
    // SAFETY: questions about our own window into plain structs.
    unsafe {
        let mut r: RECT = std::mem::zeroed();
        GetClientRect(w, &mut r);
        if IsIconic(w) != 0 || r.right <= 0 || r.bottom <= 0 {
            let mut p: WINDOWPLACEMENT = std::mem::zeroed();
            p.length = std::mem::size_of::<WINDOWPLACEMENT>() as u32;
            GetWindowPlacement(w, &mut p);
            let n = p.rcNormalPosition;
            return ((n.right - n.left).clamp(1, 8192) as usize, (n.bottom - n.top).clamp(1, 8192) as usize);
        }
        (r.right.min(8192) as usize, r.bottom.min(8192) as usize)
    }
}

/// As large as fits, in the shape of the window.
fn small((w, h): (usize, usize), (max_w, max_h): (usize, usize)) -> (usize, usize) {
    let k = (max_w as f64 / w as f64).min(max_h as f64 / h as f64).min(1.0);
    (((w as f64 * k) as usize).max(1), ((h as f64 * k) as usize).max(1))
}

/// Hands `give` the picture as a bitmap of this size.
unsafe fn with_bitmap((w, h): (usize, usize), fill: Color32, give: impl FnOnce(HBITMAP) -> i32) -> i32 {
    let mut info: BITMAPINFO = std::mem::zeroed();
    info.bmiHeader = BITMAPINFOHEADER { biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32, biWidth: w as i32, biHeight: -(h as i32), biPlanes: 1, biBitCount: 32, biCompression: BI_RGB, ..std::mem::zeroed() };
    let mut bits = std::ptr::null_mut();
    let bitmap = CreateDIBSection(0, &info, DIB_RGB_COLORS, &mut bits, 0, 0);
    if bitmap == 0 || bits.is_null() {
        return -1;
    }
    let p = picture(w, h, fill);
    std::ptr::copy_nonoverlapping(p.as_ptr(), bits.cast::<u32>(), p.len());
    let r = give(bitmap); // Windows makes a copy
    DeleteObject(bitmap);
    r
}

/// Answers Windows' request for a picture. Returns what Windows said about it.
unsafe fn answer(w: HWND, msg: u32, lp: LPARAM) -> i32 {
    let fill = TOLD.with_borrow(|t| t.iter().find(|t| t.window == w).map(|t| t.fill)).unwrap_or(Color32::GRAY);
    if msg == WM_DWMSENDICONICTHUMBNAIL {
        let most = ((lp >> 16 & 0xffff) as usize, (lp & 0xffff) as usize);
        with_bitmap(small(content(w), most), fill, |b| DwmSetIconicThumbnail(w, b, 0))
    } else {
        with_bitmap(content(w), fill, |b| DwmSetIconicLivePreviewBitmap(w, b, std::ptr::null(), 0))
    }
}

// SAFETY: only Windows calls this, for the window it was installed on.
unsafe extern "system" fn on_message(w: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _: usize, _: usize) -> LRESULT {
    match msg {
        WM_DWMSENDICONICTHUMBNAIL | WM_DWMSENDICONICLIVEPREVIEWBITMAP => {
            answer(w, msg, lp);
            return 0;
        }
        WM_NCDESTROY => {
            TOLD.with_borrow_mut(|t| t.retain(|t| t.window != w));
            RemoveWindowSubclass(w, Some(on_message), SUBCLASS_ID);
        }
        _ => {}
    }
    DefSubclassProc(w, msg, wp, lp)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_picture_is_only_the_icon() {
        let fill = Color32::from_rgb(10, 20, 30);
        for (w, h) in [(200, 120), (120, 200), (31, 17), (1, 1)] {
            let p = picture(w, h, fill);
            assert_eq!((p.len(), p[0], p[w * h - 1]), (w * h, 0xff0a_141e, 0xff0a_141e));
        }
        let p = picture(200, 120, fill);
        assert!(p.iter().any(|c| *c != 0xff0a_141e), "the icon");
        assert!(p.chunks(200).all(|l| l[..60].iter().all(|c| *c == 0xff0a_141e)), "in the middle");
        assert_eq!(small((1600, 900), (200, 120)), (200, 112));
        assert_eq!(small((100, 50), (200, 120)), (100, 50));
    }
}
