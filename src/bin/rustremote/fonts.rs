//! The computer's own font, read when the app starts: Segoe UI on Windows,
//! San Francisco on the Mac. Nothing is shipped. egui's built-in fonts stay
//! behind it for symbols it lacks, and take over if it can't be used.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use eframe::egui::{self, FontData, FontDefinitions, FontFamily};
use ttf_parser::{Face, GlyphId, OutlineBuilder, Tag};

/// The heavier cut, for titles. Only there if the computer has one.
pub const STRONG: &str = "strong";

/// Far more than any system font needs.
const MAX_FILE: u64 = 64 << 20;

/// What the app writes: Latin, Greek, Cyrillic, Hebrew and Arabic letters, and
/// common signs. Other characters come from egui's own fonts.
const LETTERS: [std::ops::RangeInclusive<u32>; 5] = [0x20..=0x6ff, 0x1e00..=0x1fff, 0x2000..=0x23ff, 0x2460..=0x25ff, 0xfb00..=0xfb06];

/// egui's fonts with the system's in front. Never fails.
pub fn definitions() -> FontDefinitions {
    let (regular, strong) = system();
    with(regular, strong).filter(works).unwrap_or_else(|| with(None, None).unwrap_or_default())
}

fn with(regular: Option<Vec<u8>>, strong: Option<Vec<u8>>) -> Option<FontDefinitions> {
    let mut d = FontDefinitions::default();
    let plain = d.families.get(&FontFamily::Proportional)?.clone();
    let mut add = |name: &str, bytes: Option<Vec<u8>>, list: &mut Vec<String>| {
        if let Some(b) = bytes {
            // egui puts these a little low in buttons and boxes.
            let up = egui::FontTweak { y_offset_factor: -0.05, ..Default::default() };
            d.font_data.insert(name.into(), Arc::new(FontData::from_owned(b).tweak(up)));
            list.insert(0, name.into());
        }
    };
    let mut list = plain;
    add("system", regular, &mut list);
    let mut heavy = list.clone();
    add("system-strong", strong, &mut heavy);
    d.families.insert(FontFamily::Proportional, list);
    d.families.insert(FontFamily::Name(STRONG.into()), heavy);
    Some(d)
}

/// The regular and the semibold font, each only if it can be read and used.
fn system() -> (Option<Vec<u8>>, Option<Vec<u8>>) {
    if cfg!(target_os = "macos") {
        let file = read(Path::new("/System/Library/Fonts/SFNS.ttf"));
        // An odd file may do anything; the app must start all the same.
        let cut = |weight| std::panic::catch_unwind(|| file.as_deref().and_then(|f| instance(f, weight)).filter(|f| usable(f))).ok()?;
        return (cut(400.0), cut(600.0));
    }
    let dir = std::env::var_os("WINDIR").map_or_else(|| PathBuf::from("C:\\Windows"), PathBuf::from).join("Fonts");
    let file = |name| read(&dir.join(name)).filter(|f| usable(f));
    (file("segoeui.ttf"), file("seguisb.ttf"))
}

fn read(path: &Path) -> Option<Vec<u8>> {
    let m = std::fs::metadata(path).ok()?;
    (m.is_file() && m.len() <= MAX_FILE).then(|| std::fs::read(path).ok())?
}

/// Has letters of a normal size. egui stops the program on a font it can't
/// read, so this is asked first, with the reader egui uses.
fn usable(bytes: &[u8]) -> bool {
    let Ok(f) = Face::parse(bytes, 0) else { return false };
    let (em, height) = (f32::from(f.units_per_em()), f32::from(f.height()));
    let drawn = |c| f.glyph_index(c).is_some_and(|g| f.glyph_hor_advance(g).is_some_and(|a| a > 0) && f.glyph_bounding_box(g).is_some());
    (0.5..3.0).contains(&(height / em)) && f.ascender() > 0 && ['a', 'M', '0', '.'].into_iter().all(drawn)
}

/// A rehearsal: egui loads the fonts and draws a line with them. A font that
/// makes it panic is left out.
fn works(d: &FontDefinitions) -> bool {
    let d = d.clone();
    std::panic::catch_unwind(move || {
        let ctx = egui::Context::default();
        ctx.set_fonts(d);
        let mut wide = false;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            let line = |family| ctx.fonts(|f| f.layout_no_wrap("RustRemote 0123 (äöü) • …".into(), egui::FontId::new(14.0, family), egui::Color32::PLACEHOLDER).size());
            wide = [FontFamily::Proportional, FontFamily::Name(STRONG.into())].into_iter().all(|f| (60.0..600.0).contains(&line(f).x));
        });
        wide
    })
    .unwrap_or(false)
}

/// The points of one letter, as a TrueType file stores them.
#[derive(Default)]
struct Points {
    points: Vec<(i16, i16, bool)>,
    /// Index of the last point of each closed line.
    ends: Vec<u16>,
    start: usize,
    bad: bool,
}

impl Points {
    fn add(&mut self, x: f32, y: f32, on: bool) {
        self.points.push((x.round() as i16, y.round() as i16, on));
    }
}

impl OutlineBuilder for Points {
    fn move_to(&mut self, x: f32, y: f32) {
        self.start = self.points.len();
        self.add(x, y, true);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.add(x, y, true);
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.add(x1, y1, false);
        self.add(x, y, true);
    }
    fn curve_to(&mut self, _: f32, _: f32, _: f32, _: f32, _: f32, _: f32) {
        self.bad = true; // not in TrueType outlines
    }
    fn close(&mut self) {
        if self.points.len() > self.start + 1 && self.points.last() == self.points.get(self.start) {
            self.points.pop();
        }
        match u16::try_from(self.points.len()) {
            Ok(n) if n > 0 => self.ends.push(n - 1),
            _ => self.bad = true,
        }
    }
}

/// One weight of a variable font as a plain font. egui always shows the
/// default weight of a variable font, so the app cuts its own.
fn instance(bytes: &[u8], weight: f32) -> Option<Vec<u8>> {
    let mut face = Face::parse(bytes, 0).ok()?;
    face.set_variation(Tag::from_bytes(b"wght"), weight)?;
    // The drawing meant for small text, if the font has several.
    let small = face.variation_axes().into_iter().find(|a| a.tag == Tag::from_bytes(b"opsz")).map(|a| a.min_value);
    if let Some(size) = small {
        face.set_variation(Tag::from_bytes(b"opsz"), size)?;
    }

    let mut ids = vec![GlyphId(0)];
    let mut map: Vec<(u32, u32)> = Vec::new();
    let mut seen = std::collections::HashMap::from([(0u16, 0u32)]);
    for c in LETTERS.into_iter().flatten() {
        let Some(g) = char::from_u32(c).and_then(|c| face.glyph_index(c)).filter(|g| g.0 != 0) else { continue };
        let new = *seen.entry(g.0).or_insert_with(|| {
            ids.push(g);
            ids.len() as u32 - 1
        });
        map.push((c, new));
    }
    let count = u16::try_from(ids.len()).ok()?;

    let (mut glyf, mut loca, mut hmtx, mut widest) = (Vec::new(), Vec::new(), Vec::new(), 0);
    for g in ids {
        put(&mut loca, &[glyf.len() as u32]);
        let mut p = Points::default();
        let shape = face.outline_glyph(g, &mut p);
        if p.bad {
            return None;
        }
        let advance = face.glyph_hor_advance(g).unwrap_or(0);
        widest = widest.max(advance);
        put16(&mut hmtx, &[advance as i16, shape.map_or(0, |b| b.x_min)]);
        if shape.is_none() || p.ends.is_empty() {
            continue; // a space
        }
        let range = |v: &mut dyn Iterator<Item = i16>| v.fold((i16::MAX, i16::MIN), |(lo, hi), n| (lo.min(n), hi.max(n)));
        let (x0, x1) = range(&mut p.points.iter().map(|p| p.0));
        let (y0, y1) = range(&mut p.points.iter().map(|p| p.1));
        put16(&mut glyf, &[p.ends.len() as i16, x0, y0, x1, y1]);
        p.ends.iter().for_each(|e| put16(&mut glyf, &[*e as i16]));
        put16(&mut glyf, &[0]); // no instructions
        glyf.extend(p.points.iter().map(|p| u8::from(p.2)));
        for axis in [|p: &(i16, i16, bool)| p.0, |p: &(i16, i16, bool)| p.1] {
            let mut last = 0i16;
            for v in p.points.iter().map(axis) {
                put16(&mut glyf, &[v.checked_sub(last)?]);
                last = v;
            }
        }
        glyf.resize(glyf.len().next_multiple_of(4), 0);
    }
    put(&mut loca, &[glyf.len() as u32]);

    let mut cmap = Vec::new();
    put16(&mut cmap, &[0, 1, 3, 10, 0, 12, 12, 0]);
    put(&mut cmap, &[16 + 12 * map.len() as u32, 0, map.len() as u32]);
    map.iter().for_each(|(c, g)| put(&mut cmap, &[*c, *c, *g]));

    let mut head = Vec::new();
    put(&mut head, &[0x0001_0000, 0x0001_0000, 0, 0x5f0f_3cf5]);
    put16(&mut head, &[0, face.units_per_em() as i16]);
    put(&mut head, &[0; 4]); // dates
    let b = face.global_bounding_box();
    put16(&mut head, &[b.x_min, b.y_min, b.x_max, b.y_max, 0, 8, 2, 1, 0]);

    let mut hhea = Vec::new();
    put(&mut hhea, &[0x0001_0000]);
    put16(&mut hhea, &[face.ascender(), face.descender(), face.line_gap(), widest as i16, 0, 0, 0, 1]);
    put16(&mut hhea, &[0, 0, 0, 0, 0, 0, 0, count as i16]);

    let mut maxp = Vec::new();
    put(&mut maxp, &[0x0001_0000]);
    put16(&mut maxp, &[count as i16]);
    maxp.resize(32, 0);

    // In the order of their names, as the format asks.
    let tables = [(b"cmap", cmap), (b"glyf", glyf), (b"head", head), (b"hhea", hhea), (b"hmtx", hmtx), (b"loca", loca), (b"maxp", maxp)];
    let mut out = Vec::new();
    put(&mut out, &[0x0001_0000]);
    put16(&mut out, &[tables.len() as i16, 64, 2, 48]);
    let mut at = 12 + 16 * tables.len();
    for (name, data) in &tables {
        out.extend_from_slice(*name);
        put(&mut out, &[0, at as u32, data.len() as u32]);
        at += data.len().next_multiple_of(4);
    }
    for (_, data) in tables {
        out.extend(data);
        out.resize(out.len().next_multiple_of(4), 0);
    }
    Some(out)
}

fn put(out: &mut Vec<u8>, values: &[u32]) {
    values.iter().for_each(|v| out.extend(v.to_be_bytes()));
}

fn put16(out: &mut Vec<u8>, values: &[i16]) {
    values.iter().for_each(|v| out.extend(v.to_be_bytes()));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn variable_font() -> Option<Vec<u8>> {
        read(Path::new(if cfg!(windows) { "C:\\Windows\\Fonts\\SegUIVar.ttf" } else { "/System/Library/Fonts/SFNS.ttf" }))
    }

    #[test]
    fn the_system_font_is_used() {
        if !cfg!(any(windows, target_os = "macos")) {
            return;
        }
        let d = definitions();
        assert_eq!(d.families[&FontFamily::Proportional][0], "system");
        assert_eq!(d.families[&FontFamily::Name(STRONG.into())][0], "system-strong");
    }

    /// The cut weights are real: same letters, and the heavy one is wider.
    #[test]
    fn weights_of_a_variable_font() {
        let Some(file) = variable_font() else { return };
        let (thin, thick) = (instance(&file, 400.0).unwrap(), instance(&file, 600.0).unwrap());
        assert!(usable(&thin) && usable(&thick));
        let width = |f: &[u8]| {
            let f = Face::parse(f, 0).unwrap();
            "Connected".chars().map(|c| u32::from(f.glyph_hor_advance(f.glyph_index(c).unwrap()).unwrap())).sum::<u32>()
        };
        assert!(width(&thick) > width(&thin), "{} {}", width(&thick), width(&thin));
        assert!(with(Some(thin), Some(thick)).is_some_and(|d| works(&d)));
    }

    #[test]
    fn a_missing_or_broken_font_is_harmless() {
        assert!(read(Path::new("/no/such/font.ttf")).is_none());
        assert!(!usable(b"") && !usable(b"not a font at all"));
        let d = with(None, None).unwrap();
        assert!(works(&d), "egui's own fonts");
        assert!(d.families.contains_key(&FontFamily::Name(STRONG.into())));
        // What egui would stop the program over is caught in the rehearsal.
        assert!(!works(&with(Some(vec![1; 100]), None).unwrap()));
        let Some(file) = variable_font() else { return };
        for n in [10, 100, 5000, file.len() / 2, file.len() - 1] {
            let cut = &file[..n];
            if usable(cut) {
                works(&with(Some(cut.to_vec()), None).unwrap());
            }
            let _ = instance(cut, 600.0);
        }
        // Bytes changed all over the file.
        for step in [97, 1009, 7919] {
            let mut odd = file.clone();
            odd.iter_mut().step_by(step).for_each(|b| *b ^= 0x5a);
            if usable(&odd) {
                works(&with(Some(odd.clone()), None).unwrap());
            }
            let _ = std::panic::catch_unwind(|| instance(&odd, 400.0));
        }
    }
}
