//! Where the main window was when the app closed, for the next start. On a Mac
//! AppKit reads and writes the text; here it is done for Windows.

use std::path::PathBuf;

fn file() -> PathBuf {
    crate::store::data_dir().join("window.txt")
}

pub fn load() -> Option<String> {
    std::fs::read_to_string(file()).ok().map(|t| t.trim().to_string()).filter(|t| t.len() < 200)
}

pub fn save(place: &str) {
    let _ = std::fs::write(file(), place);
}

#[cfg(windows)]
pub use win::{follow, remember, start};

#[cfg(windows)]
mod win {
    use std::cell::Cell;

    use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM, RECT};
    use windows_sys::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_CLOAK};
    use windows_sys::Win32::Graphics::Gdi::{EnumDisplayMonitors, GetMonitorInfoW, MonitorFromRect, MonitorFromWindow, HDC, HMONITOR, MONITORINFO, MONITOR_DEFAULTTONEAREST};
    use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, GetDpiForWindow, GetSystemMetricsForDpi, MDT_EFFECTIVE_DPI};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetWindowPlacement, GetWindowRect, IsIconic, IsZoomed, SetWindowPlacement, SetWindowPos, ShowWindow, MONITORINFOF_PRIMARY, SM_CXPADDEDBORDER, SM_CXSIZEFRAME, SWP_NOACTIVATE, SWP_NOZORDER,
        SW_HIDE, SW_SHOWMAXIMIZED, WINDOWPLACEMENT, WPF_RESTORETOMAXIMIZED,
    };

    /// Pictures in which the window is put right again: moving it to a screen
    /// with another scaling makes Windows and the toolkit resize it.
    const PLACING: u8 = 10;

    /// In pixels of the whole desktop.
    #[derive(Clone, Copy, Debug, PartialEq)]
    struct Area {
        x: i32,
        y: i32,
        w: i32,
        h: i32,
    }

    impl Area {
        fn of(r: &RECT) -> Self {
            Self { x: r.left, y: r.top, w: r.right - r.left, h: r.bottom - r.top }
        }
        fn rect(self) -> RECT {
            RECT { left: self.x, top: self.y, right: self.x + self.w, bottom: self.y + self.h }
        }
        fn moved(self, x: i32, y: i32) -> Self {
            Self { x: self.x + x, y: self.y + y, ..self }
        }
        /// How many pixels both have in common.
        fn shared(&self, o: &Area) -> i64 {
            let side = |a: i32, al: i32, b: i32, bl: i32| ((a + al).min(b + bl) - a.max(b)).max(0) as i64;
            side(self.x, self.w, o.x, o.w) * side(self.y, self.h, o.y, o.h)
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    struct Place {
        /// The window when it isn't maximised, with its invisible frame.
        area: Area,
        /// The scaling it was measured with; 96 is 100%.
        dpi: u32,
        maximized: bool,
    }

    impl Place {
        fn text(&self) -> String {
            let a = self.area;
            format!("{} {} {} {} {} {}", a.x, a.y, a.w, a.h, self.dpi, u8::from(self.maximized))
        }
        fn parse(text: &str) -> Option<Self> {
            let n: Vec<i32> = text.split(' ').map(|n| n.parse().ok()).collect::<Option<_>>()?;
            let [x, y, w, h, dpi, max] = n[..] else { return None };
            let sane = [x, y].iter().all(|v| (-100_000..100_000).contains(v)) && [w, h].iter().all(|v| (100..50_000).contains(v)) && (48..2000).contains(&dpi) && (0..2).contains(&max);
            sane.then_some(Self { area: Area { x, y, w, h }, dpi: dpi as u32, maximized: max == 1 })
        }
    }

    #[derive(Clone, Copy, Debug)]
    struct Screen {
        /// Without the taskbar.
        work: Area,
        dpi: u32,
        /// The invisible frame left, right and below a window.
        edge: i32,
    }

    /// The same place, or if the window wouldn't be all visible there or the
    /// scaling changed, one where it is. The main screen comes first.
    fn fit(p: Place, screens: &[Screen]) -> Place {
        let seen = |s: &Screen| Area { x: p.area.x + s.edge, w: p.area.w - 2 * s.edge, h: p.area.h - s.edge, ..p.area };
        let on = |s: &&Screen| s.work.shared(&seen(s));
        let Some(most) = screens.iter().rev().max_by_key(on) else { return p };
        let (all, known) = (seen(most), on(&most) > 0);
        let visible: i64 = screens.iter().map(|s| s.work.shared(&all)).sum();
        if visible >= all.w as i64 * all.h as i64 && most.dpi == p.dpi {
            return p;
        }
        let (s, e) = (most.work, most.edge);
        let scaled = |v: i32| (v as i64 * most.dpi as i64 / p.dpi as i64) as i32;
        let (w, h) = (scaled(p.area.w).min(s.w + 2 * e), scaled(p.area.h).min(s.h + e));
        let (left, right) = (s.x - e, s.x + s.w + e - w);
        let (top, bottom) = (s.y, s.y + s.h + e - h);
        let (x, y) = if known { (p.area.x.clamp(left, right), p.area.y.clamp(top, bottom)) } else { ((left + right) / 2, (top + bottom) / 2) };
        Place { area: Area { x, y, w, h }, dpi: most.dpi, ..p }
    }

    fn info(m: HMONITOR) -> Option<MONITORINFO> {
        // SAFETY: a plain struct that says how big it is.
        unsafe {
            let mut i: MONITORINFO = std::mem::zeroed();
            i.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            (GetMonitorInfoW(m, &mut i) != 0).then_some(i)
        }
    }

    fn screens() -> Vec<Screen> {
        // SAFETY: only called below, with a Vec that outlives the call.
        unsafe extern "system" fn add(m: HMONITOR, _: HDC, _: *mut RECT, all: LPARAM) -> BOOL {
            (*(all as *mut Vec<HMONITOR>)).push(m);
            1
        }
        let mut all: Vec<HMONITOR> = Vec::new();
        // SAFETY: see `add`.
        unsafe { EnumDisplayMonitors(0, std::ptr::null(), Some(add), std::ptr::addr_of_mut!(all) as LPARAM) };
        let mut found: Vec<(bool, Screen)> = all
            .into_iter()
            .filter_map(|m| {
                let i = info(m)?;
                let (mut dpi, mut same) = (96, 96);
                // SAFETY: writes two numbers.
                let edge = unsafe {
                    GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut dpi, &mut same);
                    GetSystemMetricsForDpi(SM_CXSIZEFRAME, dpi) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi)
                };
                Some((i.dwFlags & MONITORINFOF_PRIMARY != 0, Screen { work: Area::of(&i.rcWork), dpi, edge }))
            })
            .collect();
        found.sort_by_key(|(main, _)| !main);
        found.into_iter().map(|(_, s)| s).collect()
    }

    /// Windows counts a maximised window's normal place from the corner of the
    /// work area, not of the screen.
    fn offset(normal: &RECT) -> (HMONITOR, i32, i32) {
        // SAFETY: reads a plain struct.
        let m = unsafe { MonitorFromRect(normal, MONITOR_DEFAULTTONEAREST) };
        info(m).map_or((m, 0, 0), |i| (m, i.rcWork.left - i.rcMonitor.left, i.rcWork.top - i.rcMonitor.top))
    }

    fn placement(w: HWND) -> Option<WINDOWPLACEMENT> {
        // SAFETY: a plain struct that says how big it is.
        unsafe {
            let mut p: WINDOWPLACEMENT = std::mem::zeroed();
            p.length = std::mem::size_of::<WINDOWPLACEMENT>() as u32;
            (GetWindowPlacement(w, &mut p) != 0).then_some(p)
        }
    }

    fn now(w: HWND) -> Option<Place> {
        // SAFETY: plain questions about a window; a dead one gives errors.
        unsafe {
            let (zoomed, iconic) = (IsZoomed(w) != 0, IsIconic(w) != 0);
            let mut r: RECT = std::mem::zeroed();
            if GetWindowRect(w, &mut r) == 0 {
                return None;
            }
            let dpi = GetDpiForWindow(w);
            if !zoomed && !iconic {
                return Some(Place { area: Area::of(&r), dpi, maximized: false });
            }
            let p = placement(w)?;
            let (from, x, y) = offset(&p.rcNormalPosition);
            let mut area = Area::of(&p.rcNormalPosition).moved(x, y);
            // Maximised on another screen than it was on before: it belongs there.
            let to = MonitorFromWindow(w, MONITOR_DEFAULTTONEAREST);
            if let (true, Some(a), Some(b)) = (zoomed && from != to, info(from), info(to)) {
                area = area.moved(b.rcWork.left - a.rcWork.left, b.rcWork.top - a.rcWork.top);
            }
            Some(Place { area, dpi, maximized: zoomed || p.flags & WPF_RESTORETOMAXIMIZED != 0 })
        }
    }

    fn put(w: HWND, p: Place) {
        let r = p.area.rect();
        // SAFETY: a window of this thread and a plain struct.
        unsafe {
            if !p.maximized {
                SetWindowPos(w, 0, p.area.x, p.area.y, p.area.w, p.area.h, SWP_NOZORDER | SWP_NOACTIVATE);
            } else if let Some(mut place) = placement(w) {
                let (_, x, y) = offset(&r);
                place.flags = 0;
                place.showCmd = SW_SHOWMAXIMIZED as u32;
                place.rcNormalPosition = p.area.moved(-x, -y).rect();
                SetWindowPlacement(w, &place);
            }
        }
    }

    thread_local! {
        static WANTED: Cell<Option<(Place, u8)>> = const { Cell::new(None) };
        static LAST: Cell<Option<Place>> = const { Cell::new(None) };
    }

    /// Puts the window where it was. Before the first picture, while the
    /// window is still hidden.
    pub fn start(w: HWND) {
        let Some(p) = super::load().and_then(|t| Place::parse(&t)) else { return };
        let p = fit(p, &screens());
        WANTED.set(Some((p, PLACING)));
        if !p.maximized {
            return put(w, p);
        }
        // Maximising shows the window, so keep it off the screen until it has
        // something to show.
        let cloak = |on: BOOL| {
            // SAFETY: passes one number and its size.
            unsafe { DwmSetWindowAttribute(w, DWMWA_CLOAK as u32, std::ptr::addr_of!(on).cast(), 4) };
        };
        cloak(1);
        put(w, p);
        // SAFETY: a window of this thread.
        unsafe { ShowWindow(w, SW_HIDE) };
        cloak(0);
    }

    /// With every picture. True: not in its place yet, draw again.
    pub fn follow(w: HWND, full_screen: bool) -> bool {
        if full_screen {
            return false; // keep the place it had before
        }
        let Some(is) = now(w) else { return false };
        if let Some((want, left)) = WANTED.get() {
            if (is.area, is.maximized) != (want.area, want.maximized) {
                put(w, want);
            }
            WANTED.set((left > 1).then_some((want, left - 1)));
            return true;
        }
        LAST.set(Some(is));
        false
    }

    pub fn remember() {
        if let Some(p) = LAST.get() {
            super::save(&p.text());
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        const fn area(x: i32, y: i32, w: i32, h: i32) -> Area {
            Area { x, y, w, h }
        }
        const fn screen(x: i32, y: i32, w: i32, h: i32, dpi: u32) -> Screen {
            Screen { work: area(x, y, w, h), dpi, edge: 8 * dpi as i32 / 96 }
        }
        const MAIN: Screen = screen(0, 0, 1920, 1040, 96);
        const RIGHT: Screen = screen(1920, 0, 1920, 1040, 96);
        fn fitted(a: Area, dpi: u32, screens: &[Screen]) -> Area {
            fit(Place { area: a, dpi, maximized: false }, screens).area
        }

        #[test]
        fn a_place_survives_being_saved() {
            let p = Place { area: area(-1500, 20, 900, 600), dpi: 144, maximized: true };
            assert_eq!(Place::parse(&p.text()), Some(p));
            for bad in ["", "1 2 3 4 5", "1 2 900 600 96 7", "1 2 900 600 0 0", "1 2 0 600 96 0", "9999999 2 900 600 96 0", "x 2 900 600 96 0", "210 160 900 600 0 0 1920 1050"] {
                assert_eq!(Place::parse(bad), None, "{bad}");
            }
        }

        #[test]
        fn a_visible_window_stays_where_it_was() {
            // In the middle, snapped to the left half, and across two screens.
            for a in [area(200, 100, 900, 600), area(-8, 0, 976, 1048), area(1500, 100, 900, 600)] {
                assert_eq!(fitted(a, 96, &[MAIN, RIGHT]), a);
            }
        }

        #[test]
        fn a_window_never_opens_out_of_sight() {
            // Its screen is gone: the middle of the main one.
            assert_eq!(fitted(area(2500, 100, 900, 600), 96, &[MAIN]), area(510, 224, 900, 600));
            // Partly out of sight: moved just far enough.
            assert_eq!(fitted(area(1500, 900, 900, 600), 96, &[MAIN]), area(1028, 448, 900, 600));
            // Larger than the screen that is left.
            assert_eq!(fitted(area(0, 0, 3000, 2000), 96, &[MAIN]), area(-8, 0, 1936, 1048));
            assert_eq!(fitted(area(5, 5, 900, 600), 96, &[]), area(5, 5, 900, 600));
        }

        #[test]
        fn another_scaling_keeps_the_size_people_see() {
            let big = screen(0, 0, 3840, 2080, 192);
            assert_eq!(fitted(area(200, 100, 900, 600), 96, &[big]), area(200, 100, 1800, 1200));
            // What doesn't fit any more is made smaller and moved.
            assert_eq!(fitted(area(1000, 500, 900, 600), 96, &[screen(0, 0, 1920, 1040, 192)]), area(136, 0, 1800, 1056));
        }

        /// Whatever was saved and whatever is connected, all of it can be seen.
        #[test]
        fn always_on_a_screen() {
            let sets: [&[Screen]; 4] = [&[MAIN], &[MAIN, RIGHT], &[MAIN, screen(-2560, -300, 2560, 1400, 144)], &[screen(0, 40, 1366, 728, 120)]];
            for screens in sets {
                for x in (-6000..6000).step_by(730) {
                    for y in (-3000..3000).step_by(410) {
                        for (w, h, dpi) in [(760, 480, 96), (1150, 720, 144), (4000, 3000, 96)] {
                            let a = fitted(area(x, y, w, h), dpi, screens);
                            let s = screens.iter().max_by_key(|s| s.work.shared(&a)).unwrap();
                            let seen = Area { x: a.x + s.edge, w: a.w - 2 * s.edge, h: a.h - s.edge, ..a };
                            assert_eq!(screens.iter().map(|s| s.work.shared(&seen)).sum::<i64>(), seen.w as i64 * seen.h as i64, "{x} {y} {w} {h} {dpi}: {a:?}");
                        }
                    }
                }
            }
        }
    }
}
