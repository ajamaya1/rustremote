//! Our copy of the remote screen, and which parts of it are new.

/// Longest side of a remote screen: Remote Desktop's own limit.
pub const MAX_SIDE: usize = 8192;
/// More changed areas than this are joined, to keep drawing simple.
const MAX_RECTS: usize = 16;

/// A changed area in pixels.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Rect {
    pub x: usize,
    pub y: usize,
    pub width: usize,
    pub height: usize,
}

impl Rect {
    fn join(self, o: Rect) -> Rect {
        let (x, y) = (self.x.min(o.x), self.y.min(o.y));
        Rect {
            x,
            y,
            width: (self.x + self.width).max(o.x + o.width) - x,
            height: (self.y + self.height).max(o.y + o.height) - y,
        }
    }
    fn area(self) -> usize {
        self.width * self.height
    }
    /// Joining them wastes little: at most a quarter more pixels to draw.
    fn near(self, o: Rect) -> bool {
        self.join(o).area() * 4 <= (self.area() + o.area()) * 5
    }
}

/// What there is to draw.
pub struct Frame<'a> {
    pub width: usize,
    pub height: usize,
    /// Row by row without gaps, 0xFFRRGGBB: in memory that is blue, green,
    /// red, 255 (Metal's bgra8Unorm).
    pub pixels: &'a [u32],
    /// All within the screen. They may overlap.
    pub dirty: &'a [Rect],
    /// The size changed; `dirty` is then the whole screen.
    pub resized: bool,
}

#[derive(Default)]
pub struct Screen {
    w: usize,
    h: usize,
    px: Vec<u32>,
    dirty: Vec<Rect>,
    resized: bool,
}

/// Whether a screen of this size is accepted. It is the server's choice, so it
/// must not be able to use up the memory.
pub fn size_ok(w: usize, h: usize) -> bool {
    (1..=MAX_SIDE).contains(&w) && (1..=MAX_SIDE).contains(&h)
}

impl Screen {
    /// Draws the area `r` of a `w` x `h` screen. Returns whether the app must
    /// be told, which is when nothing else was waiting to be drawn. Anything
    /// that doesn't add up is ignored.
    pub fn update(&mut self, w: usize, h: usize, r: Rect, px: &[u32]) -> bool {
        let fits = |at: usize, len: usize, max: usize| len > 0 && at.checked_add(len).is_some_and(|end| end <= max);
        if !size_ok(w, h) || !fits(r.x, r.width, w) || !fits(r.y, r.height, h) || px.len() < r.area() {
            return false;
        }
        let quiet = self.dirty.is_empty();
        if (w, h) != (self.w, self.h) {
            (self.w, self.h) = (w, h);
            self.px = Vec::new(); // the old picture first, then the new one
            self.px.resize(w * h, 0xFF00_0000);
            self.resized = true;
            self.dirty.clear();
            self.dirty.push(Rect { x: 0, y: 0, width: w, height: h });
        }
        for (row, line) in px.chunks_exact(r.width).take(r.height).enumerate() {
            let at = (r.y + row) * w + r.x;
            for (to, from) in self.px[at..at + r.width].iter_mut().zip(line) {
                *to = from | 0xFF00_0000;
            }
        }
        self.add(r);
        quiet
    }

    fn add(&mut self, mut r: Rect) {
        // Joined with a neighbour, it may now touch another one.
        while let Some(i) = self.dirty.iter().position(|d| d.near(r)) {
            r = r.join(self.dirty.swap_remove(i));
        }
        self.dirty.push(r);
        if self.dirty.len() > MAX_RECTS {
            let all = self.dirty.drain(..).reduce(Rect::join);
            self.dirty.extend(all);
        }
    }

    /// Marks everything as new. Returns whether the app must be told.
    pub fn damage_all(&mut self) -> bool {
        if self.px.is_empty() {
            return false;
        }
        let quiet = self.dirty.is_empty();
        self.dirty.clear();
        self.dirty.push(Rect { x: 0, y: 0, width: self.w, height: self.h });
        quiet
    }

    pub fn take<R>(&mut self, f: impl FnOnce(Frame<'_>) -> R) -> Option<R> {
        if self.dirty.is_empty() {
            return None;
        }
        let out = f(Frame { width: self.w, height: self.h, pixels: &self.px, dirty: &self.dirty, resized: self.resized });
        self.dirty.clear();
        self.resized = false;
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(x: usize, y: usize, width: usize, height: usize) -> Rect {
        Rect { x, y, width, height }
    }
    fn dirty(s: &mut Screen) -> (bool, Vec<Rect>) {
        s.take(|f| (f.resized, f.dirty.to_vec())).unwrap_or_default()
    }

    #[test]
    fn only_what_changed_is_handed_out() {
        let mut s = Screen::default();
        assert!(s.take(|_| ()).is_none());
        assert!(!s.damage_all(), "nothing to redraw yet");
        assert!(s.update(100, 80, r(0, 0, 100, 80), &[1; 8000]));
        assert_eq!(dirty(&mut s), (true, vec![r(0, 0, 100, 80)]));
        assert!(s.take(|_| ()).is_none());

        assert!(s.update(100, 80, r(1, 1, 2, 1), &[7, 8]));
        assert!(!s.update(100, 80, r(3, 1, 2, 1), &[9, 9]), "the app was already told");
        assert!(!s.update(100, 80, r(90, 70, 1, 1), &[5]));
        s.take(|f| {
            assert_eq!(f.pixels[101..105], [0xFF000007, 0xFF000008, 0xFF000009, 0xFF000009]);
            assert_eq!((f.width, f.height, f.resized), (100, 80, false));
            let mut d = f.dirty.to_vec();
            d.sort_by_key(|r| r.x);
            assert_eq!(d, [r(1, 1, 4, 1), r(90, 70, 1, 1)], "neighbours joined, the far one apart");
        });
        assert!(s.damage_all());
        assert_eq!(dirty(&mut s), (false, vec![r(0, 0, 100, 80)]));
    }

    #[test]
    fn many_small_changes_become_one() {
        let mut s = Screen::default();
        s.update(100, 100, r(0, 0, 1, 1), &[0]);
        dirty(&mut s);
        for i in 0..40 {
            s.update(100, 100, r(i * 2, (i * 37) % 100, 1, 1), &[0]);
        }
        let (_, d) = dirty(&mut s);
        assert!(d.len() <= MAX_RECTS, "{d:?}");
        for i in 0..40 {
            let (x, y) = (i * 2, (i * 37) % 100);
            assert!(d.iter().any(|r| x >= r.x && x < r.x + r.width && y >= r.y && y < r.y + r.height), "{x},{y} is covered");
        }
    }

    #[test]
    fn hostile_sizes_are_ignored() {
        let mut s = Screen::default();
        for (w, h) in [(65535, 65535), (MAX_SIDE + 1, 10), (0, 4), (4, 0)] {
            assert!(!s.update(w, h, r(0, 0, 1, 1), &[1]), "{w}x{h}");
        }
        assert!(!s.update(4, 4, r(3, 0, 2, 1), &[1, 1]), "sticks out");
        assert!(!s.update(4, 4, r(usize::MAX, 0, 2, 1), &[1, 1]), "overflows");
        assert!(!s.update(4, 4, r(0, 0, 4, 4), &[1]), "too few pixels");
        assert!(!s.update(4, 4, r(0, 0, 0, 1), &[]), "empty");
        assert!(s.px.is_empty());
        assert!(s.update(4, 4, r(3, 3, 1, 1), &[7]));
        assert_eq!((s.px[15], s.px[0]), (0xFF000007, 0xFF000000));
    }
}
