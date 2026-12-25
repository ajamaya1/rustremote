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
                    // Other control codes don't end an escape.
                    self.escape &= b < 0x20;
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
}
