//! Keeps a server from filling the memory with an endless window title. The
//! terminal parser collects a title (any "OSC" text) until its end mark, with
//! no limit of its own.

/// Longest title text let through; real ones are much shorter.
const MAX: usize = 4096;

/// Filters what a server sends, before the terminal parser sees it.
#[derive(Default)]
pub struct OscCap {
    escape: bool,
    /// Length so far, inside a title.
    osc: Option<usize>,
}

impl OscCap {
    /// Passes the text on, in pieces, without what is too long in a title.
    pub fn feed(&mut self, data: &[u8], mut out: impl FnMut(&[u8])) {
        let mut start = 0;
        for (i, &b) in data.iter().enumerate() {
            let mut keep = true;
            match b {
                0x1b => (self.escape, self.osc) = (true, None),
                0x07 | 0x18 | 0x1a => (self.escape, self.osc) = (self.escape && b == 0x07, None),
                b']' if self.escape => (self.escape, self.osc) = (false, Some(0)),
                _ => {
                    // Only these end an escape: the parser skips control
                    // codes, 0x7f and everything above it, and goes on waiting.
                    self.escape &= !(0x20..0x7f).contains(&b);
                    if let Some(n) = &mut self.osc {
                        keep = *n < MAX;
                        *n += keep as usize;
                    }
                }
            }
            if !keep {
                if start < i {
                    out(&data[start..i]);
                }
                start = i + 1;
            }
        }
        if start < data.len() {
            out(&data[start..]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(pieces: &[&[u8]]) -> Vec<u8> {
        let (mut cap, mut all) = (OscCap::default(), Vec::new());
        for p in pieces {
            cap.feed(p, |d| all.extend_from_slice(d));
        }
        all
    }

    #[test]
    fn an_endless_title_is_cut() {
        let chunk = [b'a'; 1000];
        let mut pieces: Vec<&[u8]> = vec![b"hi\x1b", b"]0;"];
        pieces.extend(std::iter::repeat_n(&chunk[..], 500));
        assert_eq!(run(&pieces).len(), 4 + MAX);
        // The text after it is whole again, whichever way the title ends.
        for end in [&b"\x07"[..], b"\x1b\\", b"\x18", b"\x1a", b"\x1b[1m"] {
            let mut p = pieces.clone();
            p.extend([end, &chunk[..], &chunk, &chunk, &chunk, &chunk]);
            assert_eq!(run(&p).len(), 4 + MAX + end.len() + 5000);
        }
        // A control code between the escape and its bracket changes nothing.
        pieces[0] = b"hi\x1b\x07\n";
        assert_eq!(run(&pieces).len(), 6 + MAX);
    }

    #[test]
    fn everything_else_passes_unchanged() {
        let text = b"\x1b]0;title\x07 ]plain [text] \x1b[31mred\x1b]8;;http://x\x1b\\link \xc3\xa9 \x1b(B]".repeat(200);
        for size in [1, 2, 3, 7, 4096, text.len()] {
            assert_eq!(run(&text.chunks(size).collect::<Vec<_>>()), text);
        }
    }

    /// Titles as the real parser saw them.
    #[derive(Default)]
    struct Titles(Vec<usize>);
    impl vt100::Callbacks for Titles {
        fn set_window_title(&mut self, _: &mut vt100::Screen, title: &[u8]) {
            self.0.push(title.len());
        }
    }

    /// Whatever comes before it, no long title gets to the parser. The bytes
    /// are the ones that mean something around an escape.
    #[test]
    fn no_way_around_the_limit() {
        use rand::{Rng, SeedableRng};
        const BYTES: &[u8] = b"\x00\x07\x0a\x18\x1a\x1b\x1b\x1b\x1b\x20(02;]]]]P[X^_\\m\x7f\x80\x9b\x9c\x9d\xc2\xc3\xe2\xff";
        let mut rng = rand::rngs::StdRng::seed_from_u64(1);
        let (mut long, end) = (vec![b'a'; 2 * MAX], b"\x07");
        long.splice(0..0, *b"0;");
        let size = |n| std::num::NonZeroU16::new(n).unwrap();
        let mut seen = 0;
        let runs = std::env::var("RR_FUZZ").ok().and_then(|n| n.parse().ok()).unwrap_or(20_000);
        for _ in 0..runs {
            let n = rng.gen_range(0..8);
            let mut start: Vec<u8> = (0..n).map(|_| BYTES[rng.gen_range(0..BYTES.len())]).collect();
            start.extend([&b"\x1b]"[..], b"\x1b\x7f]", b"\x1b\xff\x80]", b"]"][rng.gen_range(0..4)]);
            let (mut cap, mut parser) = (OscCap::default(), vt100::Parser::new_with_callbacks(size(4), size(20), 0, Titles::default()));
            let cut = rng.gen_range(0..=start.len());
            for piece in [&start[..cut], &start[cut..], &long, end] {
                cap.feed(piece, |d| parser.process(d));
            }
            let titles = &parser.callbacks().0;
            seen += titles.iter().filter(|n| **n > 100).count();
            assert!(titles.iter().all(|n| *n <= MAX), "{titles:?} after {start:x?}");
        }
        assert!(seen > runs / 4, "only {seen} long titles");
    }
}
