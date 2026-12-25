//! The look of the app: every colour, size and corner, for Windows and the
//! Mac, light and dark, and the pieces the screens are made of. Nothing else
//! in the app names a colour.

use std::sync::Arc;

use eframe::egui::{
    self, pos2, vec2, Align, Color32, CornerRadius, FontFamily, FontId, Id, Key, Layout, Margin, Modifiers, Pos2, Rect, Response, RichText, Sense, Shape, Stroke, StrokeKind, TextStyle, TextWrapMode, Ui, UiBuilder, Vec2,
    WidgetInfo, WidgetType,
};

use crate::{fonts, store};

// ---------------------------------------------------------------- colours

/// The app's name wherever a screen says it.
pub use rustremote::NAME;

const fn rgb(v: u32) -> Color32 {
    Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}
/// Black or white at `a` of 255, for shades that work on any background.
const fn black(a: u8) -> Color32 {
    Color32::from_black_alpha(a)
}
const fn white(a: u8) -> Color32 {
    Color32::from_rgba_premultiplied(a, a, a, a)
}

pub struct Theme {
    pub mac: bool,
    /// Behind the tabs at the top of the window (Windows), or around the
    /// session list (Mac).
    pub top: Color32,
    /// The toolbar.
    pub bar: Color32,
    /// The session list.
    pub side: Color32,
    /// Forms and everything else.
    pub page: Color32,
    /// The lock screen.
    pub locked: Color32,
    /// Menus and dialogs.
    pub sheet: Color32,
    pub sheet_edge: Color32,
    pub text: Color32,
    /// Labels, hints and other quiet text.
    pub text2: Color32,
    /// The one colour: main buttons, switches, the chosen option.
    pub accent: Color32,
    pub accent_hover: Color32,
    pub accent_down: Color32,
    pub on_accent: Color32,
    /// Accent-coloured text.
    pub link: Color32,
    pub ok: Color32,
    pub warn: Color32,
    pub bad: Color32,
    /// Thin lines between rows.
    pub line: Color32,
    /// Edges that show where something is, such as a switch that is off.
    pub edge: Color32,
    pub field: Color32,
    pub field_hover: Color32,
    pub field_focus: Color32,
    pub button: Color32,
    pub button_hover: Color32,
    pub button_edge: Color32,
    pub hover: Color32,
    pub selected: Color32,
    pub switch_off: Color32,
    pub focus: Color32,
    pub mark: Color32,
}

static WIN_LIGHT: Theme = Theme {
    mac: false,
    top: rgb(0xf1f1f2),
    bar: rgb(0xfafafa),
    side: rgb(0xf4f4f5),
    page: rgb(0xfafafa),
    locked: rgb(0xf4f4f5),
    sheet: rgb(0xffffff),
    sheet_edge: black(26),
    text: rgb(0x1b1b1b),
    text2: rgb(0x606060),
    accent: rgb(0x4a6478),
    accent_hover: rgb(0x577084),
    accent_down: rgb(0x5f7687),
    on_accent: rgb(0xffffff),
    link: rgb(0x4a6478),
    ok: rgb(0x5f8a68),
    warn: rgb(0x8f5400),
    bad: rgb(0xbf2a1b),
    line: black(13),
    edge: black(120),
    field: black(8),
    field_hover: black(13),
    field_focus: rgb(0xffffff),
    button: rgb(0xfefefe),
    button_hover: rgb(0xf5f6f8),
    button_edge: black(23),
    hover: black(13),
    selected: black(13),
    switch_off: Color32::TRANSPARENT,
    focus: rgb(0x000000),
    mark: black(40),
};

static WIN_DARK: Theme = Theme {
    mac: false,
    top: rgb(0x1b1b1c),
    bar: rgb(0x212122),
    side: rgb(0x1d1d1e),
    page: rgb(0x212122),
    locked: rgb(0x1d1d1e),
    sheet: rgb(0x2a2a2b),
    sheet_edge: white(26),
    text: rgb(0xffffff),
    text2: rgb(0xcfcfcf),
    accent: rgb(0xa9bccb),
    accent_hover: rgb(0x9aaebe),
    accent_down: rgb(0x8a9dac),
    on_accent: rgb(0x000000),
    link: rgb(0xa9bccb),
    ok: rgb(0x8aae91),
    warn: rgb(0xe3c478),
    bad: rgb(0xff99a4),
    line: white(14),
    edge: white(140),
    field: white(11),
    field_hover: white(17),
    field_focus: rgb(0x1c1e21),
    button: white(17),
    button_hover: white(24),
    button_edge: white(19),
    hover: white(17),
    selected: white(17),
    switch_off: Color32::TRANSPARENT,
    focus: rgb(0xffffff),
    mark: white(50),
};

static MAC_LIGHT: Theme = Theme {
    mac: true,
    top: rgb(0xe3e7ec),
    bar: rgb(0xfafafb),
    side: rgb(0xf4f6f8),
    page: rgb(0xfafafb),
    locked: rgb(0xe3e7ec),
    sheet: rgb(0xffffff),
    sheet_edge: black(28),
    text: rgb(0x1a1b1f),
    text2: rgb(0x4d5058),
    accent: rgb(0x56718a),
    accent_hover: rgb(0x4c667e),
    accent_down: rgb(0x435b71),
    on_accent: rgb(0xffffff),
    link: rgb(0x46627b),
    ok: rgb(0x5f8a68),
    warn: rgb(0x8a5200),
    bad: rgb(0x93433d),
    line: black(15),
    edge: rgb(0x4d5058),
    field: black(9),
    field_hover: black(13),
    field_focus: black(9),
    button: black(18),
    button_hover: black(31),
    button_edge: Color32::TRANSPARENT,
    hover: black(15),
    selected: black(20),
    switch_off: black(46),
    focus: rgb(0x56718a),
    mark: black(40),
};

static MAC_DARK: Theme = Theme {
    mac: true,
    top: rgb(0x17181b),
    bar: rgb(0x1d1e21),
    side: rgb(0x212226),
    page: rgb(0x1d1e21),
    locked: rgb(0x17181b),
    sheet: rgb(0x26272b),
    sheet_edge: white(28),
    text: rgb(0xf4f5f7),
    text2: rgb(0xc4c7ce),
    accent: rgb(0x58768f),
    accent_hover: rgb(0x4d6980),
    accent_down: rgb(0x456074),
    on_accent: rgb(0xffffff),
    link: rgb(0xa9c0d4),
    ok: rgb(0x8aae91),
    warn: rgb(0xffc259),
    bad: rgb(0xd9a09a),
    line: white(18),
    edge: rgb(0xb9bcc4),
    field: white(15),
    field_hover: white(20),
    field_focus: white(15),
    button: white(33),
    button_hover: white(48),
    button_edge: Color32::TRANSPARENT,
    hover: white(23),
    selected: white(31),
    switch_off: white(56),
    focus: rgb(0xa9c0d4),
    mark: white(50),
};

/// The window's close button, as Windows draws it.
pub const CLOSE: Color32 = rgb(0xc42b1c);
pub const ON_CLOSE: Color32 = rgb(0xffffff);
/// Pictures are drawn in their own colours.
pub const AS_IS: Color32 = Color32::WHITE;
/// Around and over the picture of another computer, in light and dark alike.
#[cfg_attr(windows, allow(dead_code))]
pub const REMOTE: Color32 = rgb(0x000000);
pub const REMOTE_TEXT: Color32 = rgb(0xffffff);
pub const REMOTE_TEXT2: Color32 = rgb(0xd3d3d3);
/// Dims the last picture of a session that ended.
pub const REMOTE_SHADE: Color32 = black(160);
/// A light mark on a dark logo, and the window buttons of the Mac.
const LOGO: [Color32; 4] = [rgb(0x1b294a), rgb(0x101722), rgb(0xe7edf6), rgb(0xf07b35)];

/// The terminal keeps its dark colours, like most terminals do.
pub mod term {
    use super::{rgb, white, Color32};
    pub const TEXT: Color32 = rgb(0xcccccc);
    pub const BACK: Color32 = rgb(0x1c1c1c);
    pub const SCROLL: Color32 = white(70);
    pub fn selection() -> Color32 {
        Color32::from_rgba_unmultiplied(80, 140, 255, 90)
    }
    pub fn cursor() -> Color32 {
        Color32::from_rgba_unmultiplied(230, 230, 230, 170)
    }
    /// The 16 named colours programs can ask for.
    pub const NAMED: [Color32; 16] = [
        rgb(0x1c1c1c), rgb(0xcd3131), rgb(0x0dbc79), rgb(0xe5e510), rgb(0x2472c8), rgb(0xbc3fbc), rgb(0x11a8cd), rgb(0xe5e5e5),
        rgb(0x666666), rgb(0xf14c4c), rgb(0x23d18b), rgb(0xf5f543), rgb(0x3b8eea), rgb(0xd670d6), rgb(0x29b8db), rgb(0xffffff),
    ];
}

#[cfg(test)]
thread_local! {
    /// Tests draw both skins on either system.
    pub static MAC_SKIN: std::cell::Cell<bool> = const { std::cell::Cell::new(cfg!(target_os = "macos")) };
}

/// Does the app look like a Mac app?
pub fn mac_skin() -> bool {
    #[cfg(test)]
    return MAC_SKIN.get();
    #[cfg(not(test))]
    return cfg!(target_os = "macos");
}

fn pick(dark: bool) -> &'static Theme {
    match (mac_skin(), dark) {
        (false, false) => &WIN_LIGHT,
        (false, true) => &WIN_DARK,
        (true, false) => &MAC_LIGHT,
        (true, true) => &MAC_DARK,
    }
}

/// The colours in use now.
pub fn of(ctx: &egui::Context) -> &'static Theme {
    pick(ctx.style().visuals.dark_mode)
}

impl Theme {
    /// Corners of fields and buttons.
    pub fn corner(&self) -> CornerRadius {
        CornerRadius::same(if self.mac { 8 } else { 4 })
    }
    fn button_corner(&self) -> CornerRadius {
        CornerRadius::same(if self.mac { 99 } else { 4 })
    }
    pub fn sheet_corner(&self) -> CornerRadius {
        CornerRadius::same(if self.mac { 14 } else { 8 })
    }
    /// How wide forms get.
    pub fn column(&self) -> f32 {
        if self.mac { 600.0 } else { 624.0 }
    }
    fn control(&self) -> f32 {
        32.0
    }
}

// ---------------------------------------------------------------- light or dark

/// Light or dark, as chosen in Settings. Kept beside the vault, not in it: the
/// lock screen needs it too, and it is no secret.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum Look {
    #[default]
    System,
    Light,
    Dark,
}

impl Look {
    pub const ALL: [Look; 3] = [Look::System, Look::Light, Look::Dark];

    pub fn label(self) -> &'static str {
        match self {
            Look::System => "Follow the computer",
            Look::Light => "Light",
            Look::Dark => "Dark",
        }
    }
    fn word(self) -> &'static str {
        match self {
            Look::System => "system",
            Look::Light => "light",
            Look::Dark => "dark",
        }
    }
    fn file() -> std::path::PathBuf {
        store::data_dir().join("appearance.txt")
    }
    /// What was saved; anything unreadable means "Follow the computer".
    pub fn load() -> Look {
        use std::io::Read as _;
        let mut text = String::new();
        let read = std::fs::File::open(Self::file()).and_then(|f| f.take(16).read_to_string(&mut text));
        Self::ALL.into_iter().find(|l| read.is_ok() && l.word() == text.trim()).unwrap_or_default()
    }
    pub fn save(self) -> std::io::Result<()> {
        std::fs::write(Self::file(), self.word())
    }
    pub fn apply(self, ctx: &egui::Context) {
        // The Mac's own parts of the window follow this too (mac_app.rs).
        ctx.set_theme(match self {
            Look::System => egui::ThemePreference::System,
            Look::Light => egui::ThemePreference::Light,
            Look::Dark => egui::ThemePreference::Dark,
        });
    }
}

/// A title bar that the system draws follows the look too. `told`: what this
/// window heard last.
pub fn title_bar(ctx: &egui::Context, told: &mut Option<egui::ThemePreference>) {
    use egui::{SystemTheme, ThemePreference};
    let look = ctx.options(|o| o.theme_preference);
    if told.replace(look) != Some(look) {
        ctx.send_viewport_cmd(egui::ViewportCommand::SetTheme(match look {
            ThemePreference::Dark => SystemTheme::Dark,
            ThemePreference::Light => SystemTheme::Light,
            ThemePreference::System => SystemTheme::SystemDefault,
        }));
    }
}

/// Fonts, colours and sizes for egui. Call once, before the first picture.
pub fn install(ctx: &egui::Context) {
    ctx.set_fonts(fonts::definitions());
    for theme in [egui::Theme::Light, egui::Theme::Dark] {
        ctx.set_style_of(theme, style(theme == egui::Theme::Dark, true));
    }
}

fn style(dark: bool, heavy: bool) -> egui::Style {
    let t = pick(dark);
    let mut s = egui::Style { visuals: if dark { egui::Visuals::dark() } else { egui::Visuals::light() }, ..Default::default() };
    for (kind, size) in [(TextStyle::Small, 12.0), (TextStyle::Body, 14.0), (TextStyle::Button, 14.0), (TextStyle::Heading, 20.0)] {
        s.text_styles.insert(kind, FontId::proportional(size));
    }
    s.text_styles.insert(TextStyle::Monospace, FontId::monospace(13.0));
    if heavy {
        s.text_styles.insert(TextStyle::Name(fonts::STRONG.into()), FontId::new(14.0, FontFamily::Name(fonts::STRONG.into())));
    }

    let v = &mut s.visuals;
    let (corner, none) = (t.corner(), Stroke::NONE);
    v.widgets.noninteractive.bg_fill = t.page;
    v.widgets.noninteractive.weak_bg_fill = t.page;
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, t.line);
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, t.text);
    for (w, fill) in [
        (&mut v.widgets.inactive, t.field),
        (&mut v.widgets.hovered, t.field_hover),
        (&mut v.widgets.active, t.field_hover),
        (&mut v.widgets.open, t.field_hover),
    ] {
        (w.bg_fill, w.weak_bg_fill, w.bg_stroke, w.corner_radius, w.expansion) = (fill, fill, none, corner, 0.0);
        w.fg_stroke = Stroke::new(1.0_f32, t.text);
    }
    v.widgets.noninteractive.corner_radius = corner;
    v.selection.bg_fill = t.accent.gamma_multiply(if dark { 0.45 } else { 0.28 });
    v.selection.stroke = Stroke::new(1.0_f32, t.text);
    v.hyperlink_color = t.link;
    v.warn_fg_color = t.warn;
    v.error_fg_color = t.bad;
    v.extreme_bg_color = t.field;
    v.faint_bg_color = t.field;
    v.code_bg_color = t.field;
    v.panel_fill = t.page;
    v.window_fill = t.sheet;
    v.window_stroke = Stroke::new(1.0_f32, t.sheet_edge);
    v.window_corner_radius = t.sheet_corner();
    v.menu_corner_radius = CornerRadius::same(if t.mac { 10 } else { 8 });
    v.window_shadow = egui::Shadow { offset: [0, 10], blur: 30, spread: 0, color: black(if dark { 100 } else { 30 }) };
    v.popup_shadow = egui::Shadow { offset: [0, 6], blur: 16, spread: 0, color: black(if dark { 100 } else { 36 }) };
    v.text_cursor.stroke = Stroke::new(1.5_f32, t.text);
    v.button_frame = true;
    v.collapsing_header_frame = false;

    let p = &mut s.spacing;
    p.item_spacing = vec2(8.0, 8.0);
    p.button_padding = vec2(11.0, 5.0);
    p.interact_size = vec2(40.0, 24.0);
    p.window_margin = Margin::same(20);
    p.menu_margin = Margin::same(5);
    p.icon_width = 16.0;
    p.tooltip_width = 420.0;
    p.combo_height = 320.0;
    p.scroll = egui::style::ScrollStyle { bar_width: 8.0, floating_width: 3.0, ..egui::style::ScrollStyle::floating() };
    s.interaction.tooltip_delay = 0.4;
    s
}

/// The heavier font. A context without the app's fonts (tests) has none.
pub fn strong_font(ctx: &egui::Context, size: f32) -> FontId {
    let family = ctx.style().text_styles.get(&TextStyle::Name(fonts::STRONG.into())).map_or(FontFamily::Proportional, |f| f.family.clone());
    FontId::new(size, family)
}

// ---------------------------------------------------------------- icons

/// Line icons, as small drawing instructions in a 16 or 24 point square.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Icon {
    Menu,
    Plus,
    Key,
    Gear,
    Find,
    Down,
    Right,
    Close,
    Minimize,
    Maximize,
    Restore,
    Home,
    Power,
    Sync,
    Lock,
    Full,
    Window,
    Bolt,
    Eye,
    Back,
    Finger,
    Check,
    Warning,
}

impl Icon {
    /// The square it is drawn in, and the lines.
    fn path(self, mac: bool) -> (f32, &'static str) {
        match (self, mac) {
            (Icon::Menu, false) => (16.0, "M2 4h12M2 8h12M2 12h12"),
            (Icon::Menu, true) => (24.0, "M6.500 4.500h11a3.500 3.500 0 0 1 3.500 3.500v8a3.500 3.500 0 0 1-3.500 3.500h-11a3.500 3.500 0 0 1-3.500-3.500v-8a3.500 3.500 0 0 1 3.500-3.500zM9.500 4.500v15M5.800 8.500h1.200M5.800 11.500h1.200"),
            (Icon::Plus, false) => (16.0, "M8 2.500v11M2.500 8h11"),
            (Icon::Plus, true) => (24.0, "M12 5v14M5 12h14"),
            (Icon::Key, false) => (16.0, "M14 5.600a3.600 3.600 0 1 1-7.200 0a3.600 3.600 0 1 1 7.200 0M7.800 8.200L2.500 13.500h2.300v-1.800h1.800V10h1.600M11.800 4.600a.4.4 0 1 1-.8 0a.4.4 0 1 1 .8 0"),
            (Icon::Key, true) => (24.0, "M12.500 15a4.500 4.500 0 1 1-9 0a4.500 4.500 0 1 1 9 0M11.300 11.700L20 3M16 7l3 3M13.500 9.500l2 2"),
            (Icon::Gear, false) => (16.0, "M10.100 8a2.100 2.100 0 1 1-4.200 0a2.100 2.100 0 1 1 4.200 0M6.700 1.800h2.600l.4 1.800 1.200.7 1.800-.6 1.300 2.300-1.400 1.200v1.600l1.400 1.200-1.300 2.300-1.800-.6-1.200.7-.4 1.800h-2.600l-.4-1.800-1.200-.7-1.800.6L2 10l1.400-1.200V7.200L2 6l1.300-2.300 1.800.6 1.200-.7z"),
            (Icon::Gear, true) => (24.0, "M12.220 2h-.44a2 2 0 0 0-2 2v.18a2 2 0 0 1-1 1.730l-.43.25a2 2 0 0 1-2 0l-.15-.08a2 2 0 0 0-2.730.73l-.22.38a2 2 0 0 0 .73 2.730l.15.1a2 2 0 0 1 1 1.720v.51a2 2 0 0 1-1 1.740l-.15.09a2 2 0 0 0-.73 2.730l.22.38a2 2 0 0 0 2.730.73l.15-.08a2 2 0 0 1 2 0l.43.25a2 2 0 0 1 1 1.730V20a2 2 0 0 0 2 2h.44a2 2 0 0 0 2-2v-.18a2 2 0 0 1 1-1.730l.43-.25a2 2 0 0 1 2 0l.15.08a2 2 0 0 0 2.730-.73l.22-.39a2 2 0 0 0-.73-2.730l-.15-.08a2 2 0 0 1-1-1.740v-.5a2 2 0 0 1 1-1.740l.15-.09a2 2 0 0 0 .73-2.730l-.22-.38a2 2 0 0 0-2.730-.73l-.15.08a2 2 0 0 1-2 0l-.43-.25a2 2 0 0 1-1-1.730V4a2 2 0 0 0-2-2zM15 12a3 3 0 1 1-6 0a3 3 0 1 1 6 0"),
            (Icon::Find, false) => (16.0, "M11.100 6.800a4.300 4.300 0 1 1-8.600 0a4.300 4.300 0 1 1 8.600 0M10 10l3.700 3.700"),
            (Icon::Find, true) => (24.0, "M17.500 11a6.500 6.500 0 1 1-13 0a6.500 6.500 0 1 1 13 0M16 16l4.500 4.500"),
            (Icon::Down, _) => (12.0, "M2.500 4.300l3.500 3.500 3.500-3.500"),
            (Icon::Right, _) => (12.0, "M4.300 2.500l3.500 3.500-3.500 3.500"),
            (Icon::Close, _) => (12.0, "M2 2l8 8M10 2l-8 8"),
            (Icon::Minimize, _) => (12.0, "M1.500 6h9"),
            (Icon::Maximize, _) => (12.0, "M2.700 1.500h6.600a1.200 1.200 0 0 1 1.200 1.200v6.600a1.200 1.200 0 0 1-1.200 1.200h-6.600a1.200 1.200 0 0 1-1.200-1.200v-6.600a1.200 1.200 0 0 1 1.200-1.200z"),
            (Icon::Restore, _) => (12.0, "M2.700 3.500h4.600a1.200 1.200 0 0 1 1.200 1.200v4.600a1.200 1.200 0 0 1-1.200 1.200h-4.600a1.200 1.200 0 0 1-1.200-1.200v-4.600a1.200 1.200 0 0 1 1.200-1.200zM3.800 1.500h5.200a1.500 1.500 0 0 1 1.500 1.500v5.200"),
            (Icon::Home, _) => (16.0, "M2.500 7.200L8 2.500l5.500 4.700v5.800a.7.7 0 0 1-.7.7H9.800V9.500H6.200v4.200h-3a.7.7 0 0 1-.7-.7z"),
            (Icon::Power, _) => (16.0, "M8 2v5.500M4.700 4a5.300 5.300 0 1 0 6.600 0"),
            (Icon::Sync, false) => (16.0, "M13 6.500A5.300 5.300 0 0 0 3.500 5M3 9.500A5.300 5.300 0 0 0 12.500 11M3.200 2.300V5h2.700M12.800 13.700V11h-2.700"),
            (Icon::Sync, true) => (24.0, "M20 11a8 8 0 0 0-14.300-4L4 9M4 4v5h5M4 13a8 8 0 0 0 14.300 4L20 15M20 20v-5h-5"),
            (Icon::Lock, _) => (16.0, "M4.300 7h7.400a1.300 1.300 0 0 1 1.300 1.300v3.900a1.300 1.300 0 0 1-1.300 1.300h-7.400a1.300 1.300 0 0 1-1.300-1.300v-3.900a1.300 1.300 0 0 1 1.300-1.300zM5.300 7V5a2.700 2.700 0 0 1 5.400 0v2"),
            (Icon::Full, false) => (16.0, "M2.500 6V2.500H6M10 2.500h3.500V6M13.500 10v3.500H10M6 13.500H2.500V10"),
            (Icon::Full, true) => (24.0, "M14 4h6v6M20 4l-7 7M10 20H4v-6M4 20l7-7"),
            (Icon::Window, _) => (16.0, "M3.500 2.500h9a1.500 1.500 0 0 1 1.500 1.500v8a1.500 1.500 0 0 1-1.500 1.500h-9a1.500 1.500 0 0 1-1.500-1.500v-8a1.500 1.500 0 0 1 1.500-1.500zM2 5.500h12"),
            (Icon::Bolt, _) => (16.0, "M9 1.800L3.500 9h4L7 14.200L12.500 7h-4z"),
            (Icon::Eye, _) => (16.0, "M1.500 8C3 5.200 5.300 3.700 8 3.700S13 5.200 14.500 8C13 10.800 10.700 12.300 8 12.300S3 10.800 1.500 8zM10 8a2 2 0 1 1-4 0a2 2 0 1 1 4 0"),
            (Icon::Back, _) => (16.0, "M7 3.500L2.500 8L7 12.500M2.500 8h11"),
            (Icon::Finger, _) => (24.0, "M12 10a2 2 0 0 0-2 2c0 1.020-.1 2.510-.26 4M14 13.120c0 2.380 0 6.380-1 8.880M17.290 21.020c.12-.6.43-2.300.5-3.020M2 12a10 10 0 0 1 18-6M2 16h.01M21.800 16c.2-2 .131-5.354 0-6M5 19.500C5.500 18 6 15 6 12a6 6 0 0 1 .34-2M8.650 22c.21-.66.45-1.320.57-2M9 6.800a6 6 0 0 1 9 5.200v2"),
            (Icon::Check, _) => (12.0, "M2.500 6.300l2.500 2.500 4.700-5.300"),
            (Icon::Warning, _) => (16.0, "M8 2.500L14.500 13.500h-13zM8 6.500v3.200M8 11.600v.1"),
        }
    }

    /// Draws it `size` points wide around `center`.
    pub fn paint(self, p: &egui::Painter, center: Pos2, size: f32, color: Color32) {
        let (square, path) = self.path(mac_skin());
        let width = if square == 24.0 { 1.8 } else { 1.2 } * size / square;
        let min = center - Vec2::splat(size / 2.0);
        for line in lines(path) {
            let points: Vec<Pos2> = line.iter().map(|q| min + *q * (size / square)).collect();
            p.add(Shape::line(points, Stroke::new(width.max(1.0), color)));
        }
    }
}

/// The points along an SVG path (M, L, H, V, C, S, A and Z are enough here).
fn lines(path: &str) -> Vec<Vec<Vec2>> {
    let b = path.as_bytes();
    let mut i = 0;
    // The next number, if one follows. `flag`: a single 0 or 1.
    fn number(b: &[u8], i: &mut usize, flag: bool) -> Option<f32> {
        while *i < b.len() && (b[*i] == b' ' || b[*i] == b',') {
            *i += 1;
        }
        let from = *i;
        if flag {
            *i += 1;
        } else {
            let mut dot = false;
            while *i < b.len() && (b[*i].is_ascii_digit() || (b[*i] == b'-' && *i == from) || (b[*i] == b'.' && !dot)) {
                dot |= b[*i] == b'.';
                *i += 1;
            }
        }
        std::str::from_utf8(b.get(from..*i)?).ok()?.parse().ok()
    }
    let mut out: Vec<Vec<Vec2>> = Vec::new();
    let (mut at, mut start, mut bend) = (Vec2::ZERO, Vec2::ZERO, Vec2::ZERO);
    let mut cmd = b' ';
    while i < b.len() {
        if b[i].is_ascii_alphabetic() {
            cmd = b[i];
            i += 1;
        }
        let from = if cmd.is_ascii_lowercase() { at } else { Vec2::ZERO };
        let mut n = |flag| number(b, &mut i, flag).unwrap_or_default();
        let mut curve = |a: Vec2, c1: Vec2, c2: Vec2, z: Vec2| {
            for k in 1..=8 {
                let (t, u) = (k as f32 / 8.0, 1.0 - k as f32 / 8.0);
                push(&mut out, a * (u * u * u) + c1 * (3.0 * u * u * t) + c2 * (3.0 * u * t * t) + z * (t * t * t));
            }
        };
        match cmd.to_ascii_uppercase() {
            b'M' => {
                at = from + vec2(n(false), n(false));
                start = at;
                out.push(vec![at]);
                cmd = if cmd == b'm' { b'l' } else { b'L' };
            }
            b'L' => {
                at = from + vec2(n(false), n(false));
                push(&mut out, at);
            }
            b'H' => {
                at.x = from.x + n(false);
                push(&mut out, at);
            }
            b'V' => {
                at.y = from.y + n(false);
                push(&mut out, at);
            }
            b'C' => {
                let (c1, c2, z) = (from + vec2(n(false), n(false)), from + vec2(n(false), n(false)), from + vec2(n(false), n(false)));
                curve(at, c1, c2, z);
                (bend, at) = (z * 2.0 - c2, z);
            }
            b'S' => {
                let (c2, z) = (from + vec2(n(false), n(false)), from + vec2(n(false), n(false)));
                curve(at, bend, c2, z);
                (bend, at) = (z * 2.0 - c2, z);
            }
            b'A' => {
                // Only round arcs are used, never tilted ones.
                let r = n(false).max(n(false));
                n(false);
                let (large, sweep) = (n(true) != 0.0, n(true) != 0.0);
                let z = from + vec2(n(false), n(false));
                arc(&mut out, at, z, r, large, sweep);
                at = z;
            }
            b'Z' => {
                at = start;
                push(&mut out, at);
            }
            _ => break,
        }
    }
    out
}

fn push(out: &mut [Vec<Vec2>], p: Vec2) {
    if let Some(l) = out.last_mut() {
        l.push(p);
    }
}

fn arc(out: &mut [Vec<Vec2>], a: Vec2, z: Vec2, r: f32, large: bool, sweep: bool) {
    let half = (z - a) / 2.0;
    let r = r.max(half.length());
    let up = (r * r - half.length_sq()).max(0.0).sqrt();
    let side = if large == sweep { -1.0 } else { 1.0 };
    let center = a + half + vec2(-half.y, half.x) / half.length().max(1e-6) * up * -side * -1.0;
    let (from, to) = ((a - center).angle(), (z - center).angle());
    let mut turn = to - from;
    let full = std::f32::consts::TAU;
    if sweep && turn <= 0.0 {
        turn += full;
    } else if !sweep && turn >= 0.0 {
        turn -= full;
    }
    let steps = (turn.abs() / 0.35).ceil().max(2.0) as usize;
    for k in 1..=steps {
        push(out, center + Vec2::angled(from + turn * k as f32 / steps as f32) * r);
    }
}

/// The app's own mark.
pub fn logo(p: &egui::Painter, rect: Rect) {
    let k = rect.width() / 64.0;
    let at = |x: f32, y: f32| rect.min + vec2(x, y) * k;
    let [back, screen, light, prompt] = LOGO;
    p.rect_filled(rect, 14.0 * k, back);
    p.rect(Rect::from_min_max(at(11.5, 14.5), at(52.5, 42.5)), 3.0 * k, screen, Stroke::new(3.0 * k, light), StrokeKind::Middle);
    p.line_segment([at(32.0, 43.0), at(32.0, 49.0)], Stroke::new(4.0 * k, light));
    p.line_segment([at(22.0, 50.0), at(42.0, 50.0)], Stroke::new(4.0 * k, light));
    p.line(vec![at(19.0, 23.0), at(25.0, 28.5), at(19.0, 34.0)], Stroke::new(3.0 * k, prompt));
    p.line_segment([at(29.0, 35.0), at(38.0, 35.0)], Stroke::new(3.0 * k, prompt));
}

// ---------------------------------------------------------------- status

/// How a session is doing. Each has its own shape, not only its own colour.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Light {
    /// An empty ring.
    Off,
    /// Half filled.
    Busy,
    /// Filled.
    On,
    /// A cross.
    Failed,
}

pub fn dot(p: &egui::Painter, c: Pos2, light: Light) {
    let t = of(p.ctx());
    let r = if t.mac { 4.0 } else { 3.5 };
    match light {
        Light::On => {
            p.circle_filled(c, r, t.ok);
        }
        Light::Off => {
            let w = if t.mac { 1.5 } else { 1.0 };
            p.circle_stroke(c, r - w / 2.0, Stroke::new(w, t.edge));
        }
        Light::Busy => {
            p.circle_stroke(c, r - 0.5, Stroke::new(1.0_f32, t.warn));
            let half = (0..=8).map(|i| c + Vec2::angled(std::f32::consts::PI * (0.5 + i as f32 / 8.0)) * r).collect();
            p.add(Shape::convex_polygon(half, t.warn, Stroke::NONE));
        }
        Light::Failed => {
            let d = vec2(r, r) * 0.8;
            p.line_segment([c - d, c + d], Stroke::new(1.6_f32, t.bad));
            p.line_segment([c + vec2(-d.x, d.y), c + vec2(d.x, -d.y)], Stroke::new(1.6_f32, t.bad));
        }
    }
}

/// A dot in a line of text.
pub fn dot_label(ui: &mut Ui, light: Light) -> Response {
    let (rect, r) = ui.allocate_exact_size(vec2(9.0, 20.0), Sense::hover());
    dot(ui.painter(), rect.center(), light);
    r
}

// ---------------------------------------------------------------- text

/// The name a screen reader says for a control.
pub fn named(r: Response, name: &str) -> Response {
    r.ctx.accesskit_node_builder(r.id, |n| n.set_label(name));
    r
}

pub fn quiet(ui: &mut Ui, text: impl Into<String>) -> Response {
    let c = of(ui.ctx()).text2;
    ui.label(RichText::new(text).color(c))
}
pub fn small(ui: &mut Ui, text: impl Into<String>) -> Response {
    let c = of(ui.ctx()).text2;
    ui.label(RichText::new(text).size(12.0).color(c))
}
pub fn warn(ui: &mut Ui, text: impl Into<String>) -> Response {
    let c = of(ui.ctx()).warn;
    ui.label(RichText::new(text).color(c))
}
/// A result, read aloud when it appears.
pub fn result(ui: &mut Ui, text: impl Into<String>, failed: bool) -> Response {
    let t = of(ui.ctx());
    let r = ui.label(RichText::new(text).color(if failed { t.bad } else { t.text }));
    announce(&r);
    r
}
/// Screen readers say this text when it changes.
pub fn announce(r: &Response) {
    r.ctx.accesskit_node_builder(r.id, |n| n.set_live(egui::accesskit::Live::Polite));
}
pub fn strong(ui: &mut Ui, text: impl Into<String>, size: f32) -> Response {
    let f = strong_font(ui.ctx(), size);
    ui.label(RichText::new(text).font(f))
}
pub fn title(ui: &mut Ui, text: &str) -> Response {
    let (f, c) = (strong_font(ui.ctx(), if mac_skin() { 20.0 } else { 22.0 }), of(ui.ctx()).text);
    ui.add(egui::Label::new(RichText::new(text).font(f).color(c)).truncate())
}
/// The name of a group of settings.
pub fn section(ui: &mut Ui, text: &str) {
    let t = of(ui.ctx());
    ui.add_space(22.0);
    let f = strong_font(ui.ctx(), 14.0);
    ui.label(RichText::new(text).font(f).color(if t.mac { t.text2 } else { t.text }));
    ui.add_space(4.0);
}
/// A recovery code, large enough to copy down.
pub fn code(ui: &mut Ui, code: &str) {
    ui.add(egui::Label::new(RichText::new(code).monospace().size(17.0)).selectable(true));
}
/// A turning ring and what is being done.
pub fn working(ui: &mut Ui, text: &str) {
    ui.horizontal(|ui| {
        spinner(ui);
        announce(&ui.label(text));
    });
}
pub fn spinner(ui: &mut Ui) {
    let c = of(ui.ctx()).link;
    ui.add(egui::Spinner::new().size(14.0).color(c));
}

fn galley(ui: &Ui, text: &str, font: FontId, color: Color32, width: f32) -> Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple_singleline(text.into(), font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(width.max(0.0));
    ui.fonts(|f| f.layout_job(job))
}

/// One line of text, centred on `y` and cut off with "…" at `width`.
fn line_at(ui: &Ui, x: f32, y: f32, text: &str, font: FontId, color: Color32, width: f32) -> f32 {
    let g = galley(ui, text, font, color, width);
    let w = g.size().x;
    ui.painter().galley(pos2(x, y - g.size().y / 2.0), g, color);
    w
}

// ---------------------------------------------------------------- buttons

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    /// The one main action of a screen.
    Main,
    Normal,
    /// Only text until the mouse is over it.
    Quiet,
    /// Like `Quiet`, for deleting.
    Danger,
    Link,
}

/// Around whatever has the keyboard.
fn focus_ring(ui: &Ui, r: &Response, rect: Rect, corner: CornerRadius) {
    if r.has_focus() {
        let t = of(ui.ctx());
        ui.painter().rect_stroke(rect.expand(1.0), corner, Stroke::new(2.0_f32, t.focus), StrokeKind::Outside);
    }
}

pub struct Button<'a> {
    kind: Kind,
    text: &'a str,
    icon: Option<Icon>,
    width: f32,
    height: f32,
    size: f32,
    quiet_text: bool,
}

impl<'a> Button<'a> {
    pub fn new(kind: Kind, text: &'a str) -> Self {
        Self { kind, text, icon: None, width: 0.0, height: 32.0, size: 14.0, quiet_text: false }
    }
    pub fn icon(mut self, icon: Icon) -> Self {
        self.icon = Some(icon);
        self
    }
    pub fn min(mut self, width: f32, height: f32) -> Self {
        (self.width, self.height) = (width, height);
        self
    }
    /// Smaller grey text, for the lesser tools.
    pub fn lesser(mut self) -> Self {
        (self.size, self.quiet_text) = (if mac_skin() { 13.0 } else { 12.0 }, true);
        self
    }
    fn font(&self, ctx: &egui::Context) -> FontId {
        if self.kind == Kind::Main && mac_skin() { strong_font(ctx, self.size) } else { FontId::proportional(self.size) }
    }
    fn pad(&self) -> f32 {
        match (self.kind, mac_skin()) {
            (Kind::Link, _) => 0.0,
            (_, true) => 14.0,
            (_, false) => 12.0,
        }
    }
    pub fn wide(&self, ui: &Ui) -> f32 {
        let text = galley(ui, self.text, self.font(ui.ctx()), Color32::PLACEHOLDER, f32::INFINITY).size().x;
        (text + 2.0 * self.pad() + if self.icon.is_some() { 24.0 } else { 0.0 }).ceil().max(self.width)
    }
}

impl egui::Widget for Button<'_> {
    fn ui(self, ui: &mut Ui) -> Response {
        let t = of(ui.ctx());
        let width = self.wide(ui).min(ui.available_width().max(24.0));
        let (rect, r) = ui.allocate_exact_size(vec2(width, self.height), Sense::click());
        r.widget_info(|| WidgetInfo::labeled(if self.kind == Kind::Link { WidgetType::Link } else { WidgetType::Button }, ui.is_enabled(), self.text));
        if !ui.is_rect_visible(rect) {
            return r;
        }
        let (over, down) = (r.hovered() || r.has_focus(), r.is_pointer_button_down_on());
        let shade = |plain, hover, pressed| if down { pressed } else if over { hover } else { plain };
        let (fill, edge, text) = match self.kind {
            Kind::Main => (shade(t.accent, t.accent_hover, t.accent_down), Color32::TRANSPARENT, t.on_accent),
            Kind::Normal => (shade(t.button, t.button_hover, t.button_hover), t.button_edge, t.text),
            Kind::Quiet => (shade(Color32::TRANSPARENT, t.hover, t.hover), Color32::TRANSPARENT, if self.quiet_text { t.text2 } else { t.text }),
            Kind::Danger => (shade(Color32::TRANSPARENT, t.hover, t.hover), Color32::TRANSPARENT, t.bad),
            Kind::Link => (Color32::TRANSPARENT, Color32::TRANSPARENT, t.link),
        };
        ui.painter().rect(rect, t.button_corner(), fill, Stroke::new(1.0_f32, edge), StrokeKind::Inside);
        focus_ring(ui, &r, rect, t.button_corner());
        let mut x = rect.left() + self.pad();
        if self.kind != Kind::Link {
            x = rect.center().x - (self.wide(ui).min(width) - 2.0 * self.pad()).min(galley(ui, self.text, self.font(ui.ctx()), text, width).size().x + if self.icon.is_some() { 24.0 } else { 0.0 }) / 2.0;
        }
        if let Some(i) = self.icon {
            let c = if self.kind == Kind::Main { text } else { t.text2 };
            i.paint(ui.painter(), pos2(x + 8.0, rect.center().y), if self.quiet_text { 14.0 } else { 16.0 }, c);
            x += 24.0;
        }
        line_at(ui, x, rect.center().y, self.text, self.font(ui.ctx()), text, rect.right() - x + 1.0);
        if self.kind == Kind::Link && over {
            let y = rect.center().y + 9.0;
            ui.painter().line_segment([pos2(rect.left(), y), pos2(rect.right(), y)], Stroke::new(1.0_f32, t.link));
        }
        r
    }
}

pub fn button(ui: &mut Ui, kind: Kind, text: &str) -> Response {
    ui.add(Button::new(kind, text))
}
/// Greyed out unless `on`.
pub fn button_if(ui: &mut Ui, on: bool, kind: Kind, text: &str) -> Response {
    ui.add_enabled(on, Button::new(kind, text))
}

/// A button that is only an icon. `name` is its tooltip and what screen
/// readers say.
pub fn icon_button(ui: &mut Ui, icon: Icon, name: &str, on: bool) -> Response {
    let size = vec2(36.0, 32.0);
    let r = bare_icon(ui, icon, name, size, 16.0, on);
    r.on_hover_text(name)
}

fn bare_icon(ui: &mut Ui, icon: Icon, name: &str, size: Vec2, icon_size: f32, on: bool) -> Response {
    icon_part(ui, icon, name, size, icon_size, on, Sense::click())
}

fn icon_part(ui: &mut Ui, icon: Icon, name: &str, size: Vec2, icon_size: f32, on: bool, sense: Sense) -> Response {
    let t = of(ui.ctx());
    let (rect, r) = ui.allocate_exact_size(size, sense);
    r.widget_info(|| WidgetInfo::labeled(WidgetType::Button, ui.is_enabled(), name));
    if on || r.hovered() || r.has_focus() {
        ui.painter().rect_filled(rect, t.button_corner(), if on { t.selected } else { t.hover });
    }
    focus_ring(ui, &r, rect, t.button_corner());
    icon.paint(ui.painter(), rect.center(), icon_size, t.text2);
    r
}

// ---------------------------------------------------------------- choices

fn paint_switch(ui: &Ui, rect: Rect, on: bool, hovered: bool) {
    let t = of(ui.ctx());
    let p = ui.painter();
    if t.mac {
        p.rect_filled(rect, 99.0, if on { t.accent } else { t.page.blend(t.switch_off) });
        let x = if on { rect.right() - 11.0 } else { rect.left() + 11.0 };
        p.circle_filled(pos2(x, rect.center().y + 0.5), 9.3, black(40));
        p.circle_filled(pos2(x, rect.center().y), 9.0, ON_CLOSE);
    } else {
        let edge = if on { t.accent } else { t.page.blend(t.edge) };
        p.rect(rect, 99.0, if on { t.accent } else { t.switch_off }, Stroke::new(1.0_f32, edge), StrokeKind::Inside);
        let x = if on { rect.right() - 10.0 } else { rect.left() + 10.0 };
        p.circle_filled(pos2(x, rect.center().y), if hovered { 7.0 } else { 6.0 }, if on { t.on_accent } else { t.text2 });
    }
}

/// A small box to tick, with its text.
pub fn check(ui: &mut Ui, on: &mut bool, text: &str) -> Response {
    let mut r = choice_line(ui, text, WidgetType::Checkbox, *on, |ui, c, on| {
        let t = of(ui.ctx());
        let rect = Rect::from_center_size(c, Vec2::splat(17.0));
        if on {
            ui.painter().rect_filled(rect, 4.0, t.accent);
            Icon::Check.paint(ui.painter(), c, 12.0, t.on_accent);
        } else {
            ui.painter().rect_stroke(rect, 4.0, Stroke::new(1.0_f32, t.edge), StrokeKind::Inside);
        }
    });
    if r.clicked() {
        *on = !*on;
        r.mark_changed();
    }
    r
}

/// One of several options, with its text.
pub fn radio<T: PartialEq>(ui: &mut Ui, value: &mut T, this: T, text: &str) -> Response {
    let mut r = choice_line(ui, text, WidgetType::RadioButton, *value == this, |ui, c, on| {
        let t = of(ui.ctx());
        if on {
            ui.painter().circle_filled(c, 8.0, t.accent);
            ui.painter().circle_filled(c, 4.0, t.on_accent);
        } else {
            ui.painter().circle_stroke(c, 7.5, Stroke::new(1.0_f32, t.edge));
        }
    });
    if r.clicked() && *value != this {
        *value = this;
        r.mark_changed();
    }
    r
}

fn choice_line(ui: &mut Ui, text: &str, kind: WidgetType, on: bool, mark: impl FnOnce(&Ui, Pos2, bool)) -> Response {
    let t = of(ui.ctx());
    let room = (ui.available_width() - 26.0).max(40.0);
    let room = if ui.layout().is_horizontal() && !ui.layout().main_wrap() { f32::INFINITY } else { room };
    let g = ui.painter().layout(text.into(), FontId::proportional(14.0), t.text, room);
    let (rect, r) = ui.allocate_exact_size(vec2(g.size().x + 26.0, g.size().y.max(24.0)), Sense::click());
    r.widget_info(|| WidgetInfo::selected(kind, ui.is_enabled(), on, text));
    let c = pos2(rect.left() + 8.5, rect.top() + 12.0_f32.min(rect.height() / 2.0));
    mark(ui, c, on);
    if r.has_focus() {
        ui.painter().rect_stroke(rect.expand(2.0), t.corner(), Stroke::new(2.0_f32, t.focus), StrokeKind::Outside);
    }
    ui.painter().galley(pos2(rect.left() + 26.0, rect.center().y - g.size().y / 2.0), g, t.text);
    r
}

/// One option of `choice`: its value, its name, a tooltip (which says why, if
/// it can't be picked), and whether it can be picked.
pub type Choice<'a, T> = (T, &'a str, &'a str, bool);

/// A few options side by side: round marks on Windows, one divided field on
/// the Mac.
pub fn choice<T: PartialEq + Copy>(ui: &mut Ui, name: &str, value: &mut T, options: &[Choice<T>], width: f32) {
    let t = of(ui.ctx());
    if !t.mac {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 24.0;
            ui.set_min_height(32.0);
            for (v, text, about, can) in options {
                ui.add_enabled_ui(*can, |ui| radio(ui, value, *v, text)).inner.on_hover_text(*about).on_disabled_hover_text(*about);
            }
        });
        return;
    }
    let (rect, _) = ui.allocate_exact_size(vec2(width, 32.0), Sense::hover());
    ui.painter().rect_filled(rect, 10.0, t.field);
    let font = FontId::proportional(14.0);
    let sizes: Vec<f32> = options.iter().map(|(_, text, ..)| galley(ui, text, font.clone(), t.text, f32::INFINITY).size().x).collect();
    let spare = (width - 4.0 - sizes.iter().sum::<f32>()) / options.len() as f32;
    let mut x = rect.left() + 2.0;
    for ((v, text, about, can), size) in options.iter().zip(sizes) {
        let part = Rect::from_min_size(pos2(x, rect.top() + 2.0), vec2(size + spare, 28.0));
        x = part.right();
        let mut sub = ui.new_child(UiBuilder::new().max_rect(part).id_salt((name, text)));
        if !can {
            sub.disable();
        }
        let on = *value == *v;
        let (_, r) = sub.allocate_exact_size(part.size(), Sense::click());
        r.widget_info(|| WidgetInfo::selected(WidgetType::RadioButton, *can, on, *text));
        if on {
            sub.painter().rect_filled(part, 8.0, if t.text == MAC_DARK.text { white(56) } else { ON_CLOSE });
            sub.painter().rect_stroke(part, 8.0, Stroke::new(1.0_f32, t.line), StrokeKind::Outside);
        }
        focus_ring(&sub, &r, part, CornerRadius::same(8));
        line_at(&sub, part.center().x - size / 2.0, part.center().y, text, font.clone(), if *can { t.text } else { t.text2 }, size + 2.0);
        if r.on_hover_text(*about).on_disabled_hover_text(*about).clicked() {
            *value = *v;
        }
    }
}

// ---------------------------------------------------------------- fields

/// A text box. `name` is what screen readers call it.
pub struct Field<'a> {
    text: &'a mut dyn egui::TextBuffer,
    name: &'a str,
    hint: &'a str,
    width: f32,
    rows: usize,
    password: bool,
    /// Room kept free at the right, for something drawn there.
    right: f32,
    left: f32,
    bad: bool,
    round: bool,
    id: Option<Id>,
}

impl<'a> Field<'a> {
    pub fn new(text: &'a mut dyn egui::TextBuffer, name: &'a str) -> Self {
        Self { text, name, hint: "", width: f32::INFINITY, rows: 1, password: false, right: 0.0, left: 0.0, bad: false, round: false, id: None }
    }
    pub fn hint(mut self, hint: &'a str) -> Self {
        self.hint = hint;
        self
    }
    pub fn width(mut self, width: f32) -> Self {
        self.width = width;
        self
    }
    pub fn password(mut self, on: bool) -> Self {
        self.password = on;
        self
    }
    pub fn rows(mut self, rows: usize) -> Self {
        self.rows = rows;
        self
    }
    pub fn bad(mut self, bad: bool) -> Self {
        self.bad = bad;
        self
    }
    pub fn room(mut self, left: f32, right: f32) -> Self {
        (self.left, self.right) = (left, right);
        self
    }
    pub fn id(mut self, id: Id) -> Self {
        self.id = Some(id);
        self
    }
    pub fn show(self, ui: &mut Ui) -> Response {
        let t = of(ui.ctx());
        let width = self.width.min(ui.available_width());
        let back = ui.painter().add(Shape::Noop);
        let side = |extra: f32| (11.0 + extra).min(120.0) as i8;
        let tall = if self.rows > 1 { 6 } else { 2 }; // a single line is centred
        let margin = Margin { left: side(self.left), right: side(self.right), top: tall, bottom: tall };
        let mut e = if self.rows > 1 { egui::TextEdit::multiline(self.text).desired_rows(self.rows) } else { egui::TextEdit::singleline(self.text) };
        e = e.frame(false).password(self.password).margin(margin).desired_width(width - margin.sum().x).min_size(vec2(width, t.control()));
        if self.rows == 1 {
            e = e.vertical_align(Align::Center);
        }
        if let Some(id) = self.id {
            e = e.id(id);
        }
        let mut r = ui.add(e.hint_text(RichText::new(self.hint).color(t.text2)));
        r.rect += margin; // egui tells only where the text is
        let rect = Rect::from_min_size(r.rect.min, vec2(width, r.rect.height()));
        ui.painter().set(back, field_shape(ui, rect, r.has_focus(), r.hovered(), self.bad, self.round));
        r.ctx.accesskit_node_builder(r.id, |n| {
            n.set_label(self.name);
            if !self.hint.is_empty() {
                n.set_placeholder(self.hint);
            }
        });
        r
    }
}

/// The soft box behind a field, marked when it has the keyboard.
fn field_shape(ui: &Ui, rect: Rect, focus: bool, hover: bool, bad: bool, round: bool) -> Shape {
    let t = of(ui.ctx());
    let corner = if round { CornerRadius::same(16) } else { t.corner() };
    let mut all = vec![Shape::rect_filled(rect, corner, if focus { t.field_focus } else if hover { t.field_hover } else { t.field })];
    if t.mac {
        if focus || bad {
            all.push(Shape::rect_stroke(rect, corner, Stroke::new(if focus { 2.5_f32 } else { 1.0 }, if bad { t.bad } else { t.focus }), StrokeKind::Outside));
        }
    } else if focus || bad {
        all.push(Shape::rect_stroke(rect, corner, Stroke::new(1.0_f32, t.button_edge), StrokeKind::Inside));
        let y = rect.bottom() - 1.0;
        all.push(Shape::line_segment([pos2(rect.left() + 2.0, y), pos2(rect.right() - 2.0, y)], Stroke::new(2.0_f32, if bad { t.bad } else { t.accent })));
    }
    Shape::Vec(all)
}

/// A password box with an eye to show what was typed (Alt+F8 does it too, as
/// in Windows: the eye is skipped by Tab). `shown` is shared by the boxes of a
/// form.
pub fn password(ui: &mut Ui, text: &mut String, name: &str, hint: &str, width: f32, shown: &mut bool) -> Response {
    let width = width.min(ui.available_width());
    let r = Field::new(text, name).hint(hint).password(!*shown).width(width).room(0.0, 26.0).show(ui);
    let spot = Rect::from_center_size(pos2(r.rect.left() + width - 18.0, r.rect.center().y), vec2(28.0, 26.0));
    let mut sub = ui.new_child(UiBuilder::new().max_rect(spot).id_salt((name, "eye")));
    let label = if *shown { "Hide password (Alt+F8)" } else { "Show password (Alt+F8)" };
    let key = r.has_focus() && ui.input_mut(|i| i.consume_key(Modifiers::ALT, Key::F8));
    if icon_part(&mut sub, Icon::Eye, label, spot.size(), 15.0, *shown, Sense::CLICK).on_hover_text(label).clicked() || key {
        *shown = !*shown;
        r.request_focus();
    }
    r
}

/// A number typed as text: it changes as soon as what is typed is one in
/// `range`. Empty means 0, where 0 is allowed.
pub fn number(ui: &mut Ui, value: &mut u32, range: std::ops::RangeInclusive<u32>, name: &str, hint: &str, width: f32) -> Response {
    let id = ui.id().with(("number", name));
    let shown = |v: u32| if v == 0 && !hint.is_empty() { String::new() } else { v.to_string() };
    let typing = ui.memory(|m| m.has_focus(id));
    let mut text = ui.data(|d| d.get_temp::<String>(id)).filter(|_| typing).unwrap_or_else(|| shown(*value));
    let read = |s: &str| if s.trim().is_empty() { Some(0) } else { s.trim().parse::<u32>().ok() }.filter(|v| range.contains(v));
    let mut r = Field::new(&mut text, name).hint(hint).width(width).id(id).bad(typing && read(&text_of(ui, id, *value, &shown)).is_none()).show(ui);
    if r.changed() {
        match read(&text) {
            Some(v) if v != *value => *value = v,
            _ => r.flags.remove(egui::response::Flags::CHANGED),
        }
    }
    let typing = r.has_focus(); // not inside: it waits for the same lock
    ui.data_mut(|d| if typing { d.insert_temp(id, text) } else { d.remove::<String>(id) });
    r
}

fn text_of(ui: &Ui, id: Id, value: u32, shown: &dyn Fn(u32) -> String) -> String {
    ui.data(|d| d.get_temp::<String>(id)).unwrap_or_else(|| shown(value))
}

/// The mark that a list opens here.
fn list_arrow(ui: &Ui, c: Pos2) {
    let t = of(ui.ctx());
    if t.mac {
        ui.painter().add(Shape::convex_polygon(vec![c + vec2(-5.0, -3.0), c + vec2(5.0, -3.0), c + vec2(0.0, 3.0)], t.text2, Stroke::NONE));
    } else {
        Icon::Down.paint(ui.painter(), c, 12.0, t.text2);
    }
}

/// A box that opens a list. `items` draws the list with `item`.
pub fn pick_box<R>(ui: &mut Ui, name: &str, chosen: &str, width: f32, items: impl FnOnce(&mut Ui) -> R) -> Response {
    let r = ui
        .scope(|ui| {
            ui.spacing_mut().interact_size.y = 32.0;
            ui.spacing_mut().icon_spacing = 8.0;
            egui::ComboBox::from_id_salt(name)
                .selected_text(chosen)
                .width(width.min(ui.available_width()))
                .truncate()
                .icon(|ui, rect, _, _, _| list_arrow(ui, rect.center()))
                .show_ui(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    items(ui);
                })
                .response
        })
        .inner;
    r.ctx.accesskit_node_builder(r.id, |n| {
        n.set_label(name);
        n.set_value(chosen);
    });
    focus_ring(ui, &r, r.rect, of(ui.ctx()).corner());
    r
}

/// One line of an open list.
pub fn item(ui: &mut Ui, chosen: bool, text: &str) -> Response {
    let t = of(ui.ctx());
    let width = galley(ui, text, FontId::proportional(14.0), t.text, f32::INFINITY).size().x + 34.0;
    let (rect, r) = ui.allocate_exact_size(vec2(width.max(ui.available_width()), 30.0), Sense::click());
    r.widget_info(|| WidgetInfo::selected(WidgetType::SelectableLabel, ui.is_enabled(), chosen, text));
    if chosen || r.hovered() || r.has_focus() {
        ui.painter().rect_filled(rect, t.corner(), if chosen { t.selected } else { t.hover });
    }
    focus_ring(ui, &r, rect.shrink(2.0), t.corner());
    line_at(ui, rect.left() + 10.0, rect.center().y, text, FontId::proportional(14.0), t.text, rect.width() - 14.0);
    r
}

// ---------------------------------------------------------------- forms

/// Lays out named fields: on Windows two to a line with the name above, on
/// the Mac one to a line with the name at the left.
pub struct Form {
    area: Rect,
    y: f32,
    row: f32,
    /// The left half of this line is taken.
    half: bool,
    two: bool,
}

impl Form {
    pub fn new(ui: &Ui) -> Self {
        let area = Rect::from_min_size(ui.cursor().min, vec2(ui.available_width(), 0.0));
        Self { area, y: area.top(), row: 0.0, half: false, two: !mac_skin() && area.width() >= 460.0 }
    }

    /// `wide`: the whole line. `add` gets the width it may use.
    pub fn field<R>(&mut self, ui: &mut Ui, name: &str, wide: bool, add: impl FnOnce(&mut Ui, f32) -> R) -> R {
        let t = of(ui.ctx());
        let (id, w) = (UiBuilder::new().id_salt(name), self.area.width());
        if t.mac {
            let control = 330.0_f32.min(w * 0.62);
            let at = Rect::from_min_size(pos2(self.area.right() - control, self.y + 7.0), vec2(control, 32.0));
            line_at(ui, self.area.left() + 2.0, at.center().y, name, FontId::proportional(14.0), t.text2, w - control - 12.0);
            let mut sub = ui.new_child(id.max_rect(at).layout(Layout::top_down(Align::Max)));
            let r = add(&mut sub, control);
            self.y += (sub.min_rect().height() + 14.0).max(46.0);
            return r;
        }
        if wide || !self.two || !self.half {
            self.next();
        }
        let gap = 24.0;
        let each = if wide || !self.two { w } else { (w - gap) / 2.0 };
        let left = self.area.left() + if self.half { each + gap } else { 0.0 };
        line_at(ui, left, self.y + 8.0, name, FontId::proportional(12.0), t.text2, each);
        let mut sub = ui.new_child(id.max_rect(Rect::from_min_size(pos2(left, self.y + 22.0), vec2(each, 32.0))));
        let r = add(&mut sub, each);
        self.row = self.row.max(sub.min_rect().bottom() - self.y);
        self.half = !wide && self.two && !self.half;
        if !self.half {
            self.next();
        }
        r
    }

    fn next(&mut self) {
        if self.row > 0.0 {
            self.y += self.row + 18.0;
        }
        (self.row, self.half) = (0.0, false);
    }

    pub fn end(mut self, ui: &mut Ui) {
        self.next();
        let bottom = if mac_skin() { self.y } else { (self.y - 10.0).max(self.area.top()) };
        ui.allocate_rect(Rect::from_min_max(self.area.min, pos2(self.area.right(), bottom)), Sense::hover());
    }
}

/// One line of settings: what it is, a short explanation, and a control
/// `width` points wide at the right.
pub fn row<R>(ui: &mut Ui, name: &str, about: &str, width: f32, add: impl FnOnce(&mut Ui) -> R) -> R {
    let (at, _) = row_text(ui, name, about, false, width, Sense::hover());
    let mut sub = ui.new_child(UiBuilder::new().id_salt(name).max_rect(at).layout(Layout::right_to_left(Align::Center)));
    add(&mut sub)
}

/// Draws the text of a row. Returns where the control goes.
fn row_text(ui: &mut Ui, name: &str, about: &str, about_warns: bool, width: f32, sense: Sense) -> (Rect, Response) {
    let t = of(ui.ctx());
    let pad = if t.mac { 2.0 } else { 4.0 };
    let full = ui.available_width();
    let width = width.min(full * 0.6);
    let room = full - 2.0 * pad - width - 16.0;
    let a = ui.painter().layout(name.into(), FontId::proportional(14.0), t.text, room);
    let b = (!about.is_empty()).then(|| ui.painter().layout(about.into(), FontId::proportional(12.0), if about_warns { t.warn } else { t.text2 }, room));
    let text = a.size().y + b.as_ref().map_or(0.0, |b| b.size().y);
    let height = (text + if t.mac { 14.0 } else { 20.0 }).max(if t.mac { 46.0 } else { 48.0 });
    let spacing = std::mem::take(&mut ui.spacing_mut().item_spacing.y);
    let (rect, r) = ui.allocate_exact_size(vec2(full, height), sense);
    ui.spacing_mut().item_spacing.y = spacing;
    let mut at = pos2(rect.left() + pad, rect.center().y - text / 2.0);
    let step = a.size().y;
    ui.painter().galley(at, a, t.text);
    at.y += step;
    if let Some(b) = b {
        ui.painter().galley(at, b, t.text2);
    }
    (Rect::from_min_max(pos2(rect.right() - pad - width, rect.top()), pos2(rect.right() - pad, rect.bottom())), r)
}

/// A row that is one big switch: a click anywhere on it counts.
pub fn switch_row(ui: &mut Ui, name: &str, about: &str, on: &mut bool) -> Response {
    let size = if mac_skin() { vec2(38.0, 22.0) } else { vec2(40.0, 20.0) };
    let (at, mut r) = row_text(ui, name, about, false, size.x, Sense::click());
    if r.clicked() {
        *on = !*on;
        r.mark_changed();
    }
    r.widget_info(|| WidgetInfo::selected(WidgetType::Checkbox, ui.is_enabled(), *on, name));
    if !about.is_empty() {
        r.ctx.accesskit_node_builder(r.id, |n| n.set_description(about));
    }
    let rect = Rect::from_center_size(at.center(), size);
    paint_switch(ui, rect, *on, r.hovered());
    focus_ring(ui, &r, rect, CornerRadius::same(99));
    r
}

/// The thin line between rows of settings.
pub fn line(ui: &mut Ui) {
    let t = of(ui.ctx());
    let (l, r, y) = (ui.max_rect().left(), ui.max_rect().right(), ui.cursor().top());
    ui.painter().line_segment([pos2(l, y), pos2(r, y)], Stroke::new(1.0_f32, t.line));
}

/// "RDP options" and the like: a line that opens and closes what follows.
pub fn fold(ui: &mut Ui, name: &str) -> bool {
    let t = of(ui.ctx());
    let id = fold_id(name);
    let mut open = ui.data(|d| d.get_temp::<bool>(id)).unwrap_or(false);
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), if t.mac { 44.0 } else { 52.0 }), Sense::click());
    if r.clicked() {
        open = !open;
        ui.data_mut(|d| d.insert_temp(id, open));
    }
    r.widget_info(|| WidgetInfo::labeled(WidgetType::CollapsingHeader, ui.is_enabled(), name));
    r.ctx.accesskit_node_builder(r.id, |n| n.set_expanded(open));
    ui.painter().line_segment([rect.left_top(), rect.right_top()], Stroke::new(1.0_f32, t.line));
    if r.hovered() && !t.mac {
        ui.painter().rect_filled(rect, 0.0, t.field);
    }
    focus_ring(ui, &r, rect.shrink(3.0), t.corner());
    let y = rect.center().y;
    if t.mac {
        if open { Icon::Down } else { Icon::Right }.paint(ui.painter(), pos2(rect.left() + 8.0, y), 12.0, t.text2);
        line_at(ui, rect.left() + 21.0, y, name, FontId::proportional(14.0), t.text2, rect.width());
    } else {
        line_at(ui, rect.left() + 4.0, y, name, FontId::proportional(14.0), t.text2, rect.width());
        let c = pos2(rect.right() - 10.0, y);
        if open {
            ui.painter().line(vec![c + vec2(-3.5, 1.7), c + vec2(0.0, -1.8), c + vec2(3.5, 1.7)], Stroke::new(1.2_f32, t.text2));
        } else {
            Icon::Down.paint(ui.painter(), c, 12.0, t.text2);
        }
    }
    open
}

fn fold_id(name: &str) -> Id {
    Id::new(("fold", name))
}
/// Opens or closes a `fold` from outside.
#[cfg(test)]
pub fn set_fold(ctx: &egui::Context, name: &str, open: bool) {
    ctx.data_mut(|d| d.insert_temp(fold_id(name), open));
}

// ---------------------------------------------------------------- session list

/// The name of a folder in the session list. Returns whether it is open.
pub fn folder_row(ui: &mut Ui, key: &str, name: &str, force: Option<bool>, start_open: bool) -> (Response, bool) {
    let id = Id::new(("folder", key));
    let mut open = ui.data(|d| d.get_temp::<bool>(id)).unwrap_or(start_open);
    let r = folder_head(ui, id, name, force.unwrap_or(open), "", false);
    if r.clicked() {
        open = !open;
        ui.data_mut(|d| d.insert_temp(id, open));
    }
    (r, force.unwrap_or(open))
}

/// Only draws it: whoever calls keeps track of whether it is open. `note` goes
/// at the right. `calm`: don't mark that it has the keyboard.
pub fn folder_head(ui: &mut Ui, id: Id, name: &str, open: bool, note: &str, calm: bool) -> Response {
    let t = of(ui.ctx());
    ui.add_space(if t.mac { 8.0 } else { 4.0 });
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), if t.mac { 27.0 } else { 30.0 }), Sense::hover());
    let r = ui.interact(rect, id, Sense::click());
    r.widget_info(|| WidgetInfo::labeled(WidgetType::CollapsingHeader, ui.is_enabled(), if note.is_empty() { name.to_string() } else { format!("{name}, {note}") }));
    r.ctx.accesskit_node_builder(r.id, |n| n.set_expanded(open));
    if r.hovered() || (r.has_focus() && !calm) || r.context_menu_opened() {
        ui.painter().rect_filled(rect, t.corner(), t.hover);
    }
    if !calm {
        focus_ring(ui, &r, rect.shrink(2.0), t.corner());
    }
    let x = rect.left() + if t.mac { 8.0 } else { 12.0 };
    let y = rect.center().y;
    if open { Icon::Down } else { Icon::Right }.paint(ui.painter(), pos2(x + 6.0, y), 12.0, t.text2);
    let font = if t.mac { strong_font(ui.ctx(), 12.0) } else { FontId::proportional(12.0) };
    let mut right = rect.right() - 8.0;
    if !note.is_empty() {
        let w = galley(ui, note, FontId::proportional(12.0), t.text2, 120.0).size().x;
        right -= w + 4.0;
        line_at(ui, right, y, note, FontId::proportional(12.0), t.text2, w + 1.0);
        right -= 8.0;
    }
    line_at(ui, x + if t.mac { 17.0 } else { 20.0 }, y, name, font, t.text2, right - x - 20.0);
    r
}

/// One line of the session list.
#[derive(Default)]
pub struct Entry<'a> {
    pub name: &'a str,
    pub light: Option<Light>,
    /// Shown at the right of the chosen line on Windows, and told to screen
    /// readers everywhere.
    pub kind: &'a str,
    pub state: &'a str,
    pub chosen: bool,
    pub faint: bool,
    /// Always shown at the right, such as "Connecting…". `bad`: in red.
    pub note: &'a str,
    pub bad: bool,
    /// It can be dragged somewhere else.
    pub drags: bool,
    /// Don't mark that it has the keyboard (the mouse is in use).
    pub calm: bool,
}

pub fn entry(ui: &mut Ui, id: Id, e: &Entry) -> Response {
    let t = of(ui.ctx());
    let height = if t.mac { 34.0 } else { 38.0 };
    let (space, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    let rect = if t.mac { space } else { space.shrink2(vec2(0.0, 1.0)) };
    // By session, not by place in the list, so a click counts while it moves.
    let r = ui.interact(rect, id, if e.drags { Sense::click_and_drag() } else { Sense::click() });
    r.widget_info(|| {
        let parts: Vec<&str> = [e.name, e.kind, e.state].into_iter().filter(|p| !p.is_empty()).collect();
        WidgetInfo::selected(WidgetType::SelectableLabel, ui.is_enabled(), e.chosen, parts.join(", "))
    });
    if !ui.is_rect_visible(rect) {
        return r;
    }
    let lit = r.hovered() || (r.has_focus() && !e.calm) || r.context_menu_opened();
    if e.chosen || lit {
        ui.painter().rect_filled(rect, if t.mac { CornerRadius::same(8) } else { t.corner() }, if e.chosen { t.selected } else { t.hover });
    }
    if !e.calm {
        focus_ring(ui, &r, rect.shrink(2.0), t.corner());
    }
    let (y, color) = (rect.center().y, if e.faint { t.text2 } else { t.text });
    let note = |right: f32| {
        if e.note.is_empty() {
            return 0.0;
        }
        let c = if e.bad { t.bad } else { t.text2 };
        let w = galley(ui, e.note, FontId::proportional(12.0), c, rect.width() * 0.45).size().x;
        line_at(ui, right - w, y, e.note, FontId::proportional(12.0), c, w + 1.0);
        w + 8.0
    };
    if t.mac {
        let font = if e.chosen { strong_font(ui.ctx(), 14.0) } else { FontId::proportional(14.0) };
        let taken = note(rect.right() - 28.0);
        line_at(ui, rect.left() + 10.0, y, e.name, font, color, rect.width() - 38.0 - taken);
        if let Some(l) = e.light {
            dot(ui.painter(), pos2(rect.right() - 14.0, y), l);
        }
        return r;
    }
    if let Some(l) = e.light {
        dot(ui.painter(), pos2(rect.left() + 19.5, y), l);
    }
    let mut right = rect.right() - 12.0;
    right -= note(right);
    if (e.chosen || lit) && !e.kind.is_empty() && e.note.is_empty() {
        let w = galley(ui, e.kind, FontId::proportional(12.0), t.text2, 80.0).size().x;
        right -= w;
        line_at(ui, right, y, e.kind, FontId::proportional(12.0), t.text2, w + 1.0);
        right -= 8.0;
    }
    line_at(ui, rect.left() + 33.0, y, e.name, FontId::proportional(14.0), color, right - rect.left() - 33.0);
    r
}

/// A line of the session list turned into a box, to type a new name in.
pub fn rename_box(ui: &mut Ui, id: Id, text: &mut String) -> Response {
    ui.horizontal(|ui| {
        ui.set_height(38.0);
        ui.add_space(if mac_skin() { 0.0 } else { 22.0 });
        Field::new(text, "New name").id(id).width(ui.available_width() - 4.0).show(ui)
    })
    .inner
}

/// An outline around where something dragged would land.
pub fn drop_mark(ui: &Ui, rect: Rect) {
    let t = of(ui.ctx());
    ui.painter().rect_stroke(rect.shrink(1.0), t.corner(), Stroke::new(2.0_f32, t.accent), StrokeKind::Inside);
}

/// What is being dragged, beside the pointer.
pub fn drag_label(ctx: &egui::Context, at: Pos2, text: &str) {
    let t = of(ctx);
    egui::Area::new(Id::new("dragged")).order(egui::Order::Tooltip).fixed_pos(at + vec2(14.0, 10.0)).interactable(false).show(ctx, |ui| {
        egui::Frame::new().fill(t.sheet).stroke(Stroke::new(1.0_f32, t.line)).corner_radius(t.corner()).inner_margin(Margin::symmetric(10, 6)).show(ui, |ui| ui.label(text));
    });
}

/// Text among the rows of the session list.
pub fn note(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    let left = if mac_skin() { 10 } else { 33 };
    egui::Frame::new().inner_margin(Margin { left, right: 10, top: 2, bottom: 6 }).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 6.0;
        wrap(ui);
        add(ui);
    });
}

/// The search box above the session list.
pub fn search(ui: &mut Ui, text: &mut String, id: Id, hint: &str, name: &str) -> Response {
    let t = of(ui.ctx());
    let mut field = Field::new(text, name);
    field.round = t.mac;
    let r = field.hint(hint).id(id).room(if t.mac { 22.0 } else { 0.0 }, if t.mac { 0.0 } else { 24.0 }).show(ui);
    let x = if t.mac { r.rect.left() + 21.0 } else { r.rect.right() - 20.0 };
    Icon::Find.paint(ui.painter(), pos2(x, r.rect.center().y), 16.0, t.text2);
    r
}

// ---------------------------------------------------------------- menus and dialogs

/// A right-click menu, which Shift+F10 opens too. Returns whether it is open.
pub fn menu(r: &Response, add: impl FnOnce(&mut Ui)) -> bool {
    if r.has_focus() && r.ctx.input_mut(|i| i.consume_key(Modifiers::SHIFT, Key::F10)) {
        // Where egui keeps its one right-click menu.
        let place = Id::new("__egui::context_menu");
        let mut s = egui::menu::BarState::load(&r.ctx, place);
        **s = Some(egui::menu::MenuRoot::new(r.rect.left_bottom() + vec2(24.0, -4.0), r.id));
        s.store(&r.ctx, place);
        r.ctx.data_mut(|d| d.insert_temp(first_item(), true));
    }
    r.context_menu(|ui| in_menu(ui, add));
    r.context_menu_opened()
}

fn first_item() -> Id {
    Id::new("menu: first item gets the keyboard")
}

/// Sizes for the inside of a menu.
pub fn in_menu<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.set_min_width(200.0);
    ui.set_max_width(230.0);
    ui.spacing_mut().item_spacing.y = 1.0;
    ui.spacing_mut().button_padding = vec2(10.0, 6.0);
    ui.spacing_mut().interact_size.y = 30.0;
    add(ui)
}

/// One line of a menu. Closes the menu when picked.
pub fn menu_item(ui: &mut Ui, text: &str) -> bool {
    let r = item(ui, false, text);
    if ui.data_mut(|d| d.remove_temp::<bool>(first_item())).is_some() {
        r.request_focus();
    }
    if r.clicked() {
        ui.close_menu();
    }
    r.clicked()
}

/// Like `menu_item`, with the key that does the same at the right.
pub fn menu_item_key(ui: &mut Ui, text: &str, key: &str) -> bool {
    let (right, y) = (ui.max_rect().right(), ui.cursor().top() + 15.0);
    let picked = menu_item(ui, text);
    let (font, c) = (FontId::proportional(12.0), of(ui.ctx()).text2);
    let w = galley(ui, key, font.clone(), c, 90.0).size().x;
    line_at(ui, right - w - 10.0, y, key, font, c, w + 1.0);
    picked
}

/// A line that opens another menu beside it.
pub fn sub_menu(ui: &mut Ui, text: &str, add: impl FnOnce(&mut Ui)) {
    let clear = |w: &mut egui::style::WidgetVisuals| w.weak_bg_fill = Color32::TRANSPARENT;
    clear(&mut ui.visuals_mut().widgets.inactive);
    ui.menu_button(text, |ui| in_menu(ui, add));
}

pub fn menu_line(ui: &mut Ui) {
    ui.add_space(4.0);
    line(ui);
    ui.add_space(4.0);
}

/// A dialog in the middle of the window. The rest of the window waits, and Tab
/// stays inside.
pub fn dialog<R>(ctx: &egui::Context, name: &str, width: f32, add: impl FnOnce(&mut Ui) -> R) -> R {
    let t = of(ctx);
    let frame = egui::Frame::window(&ctx.style()).fill(t.sheet).inner_margin(22.0);
    let m = egui::Modal::new(Id::new(name)).frame(frame).backdrop_color(black(if ctx.style().visuals.dark_mode { 110 } else { 50 })).show(ctx, |ui| {
        ui.set_width(width.min(ui.ctx().screen_rect().width() - 60.0));
        strong(ui, name, 18.0);
        ui.add_space(4.0);
        add(ui)
    });
    m.inner
}

/// The two buttons at the end of a dialog: `yes` and Cancel, which Escape
/// presses too. Returns which one was pressed.
pub fn answers(ui: &mut Ui, yes: &str, on: bool) -> (bool, bool) {
    let escape = ui.input(|i| i.key_pressed(Key::Escape));
    let (yes, cancel) = answer_buttons(ui, yes, on);
    (yes.clicked(), cancel.clicked() || escape)
}

/// Only the buttons: `yes`, then Cancel.
pub fn answer_buttons(ui: &mut Ui, yes: &str, on: bool) -> (Response, Response) {
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        if mac_skin() {
            let yes = button_if(ui, on, Kind::Main, yes);
            (yes, button(ui, Kind::Normal, "Cancel"))
        } else {
            let cancel = button(ui, Kind::Normal, "Cancel");
            (button_if(ui, on, Kind::Main, yes), cancel)
        }
    })
    .inner
}

// ---------------------------------------------------------------- lock screen

/// How wide the lock screen is.
pub const GATE: f32 = 360.0;

pub fn big_logo(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 64.0), Sense::hover());
    logo(ui.painter(), Rect::from_center_size(rect.center(), Vec2::splat(64.0)));
    ui.add_space(12.0);
}
pub fn centred_title(ui: &mut Ui, text: &str) {
    let f = strong_font(ui.ctx(), if mac_skin() { 20.0 } else { 22.0 });
    ui.vertical_centered(|ui| ui.label(RichText::new(text).font(f)));
}
pub fn centred(ui: &mut Ui, text: &str) {
    ui.vertical_centered(|ui| quiet(ui, text));
}
/// The main button of a whole screen.
pub fn wide_button<'a>(ui: &Ui, text: &'a str) -> Button<'a> {
    Button::new(Kind::Main, text).min(ui.available_width(), if mac_skin() { 36.0 } else { 40.0 })
}
/// Unlock with a finger, a face or a PIN.
pub fn passkey_button(ui: &mut Ui, text: &str) -> Response {
    if !mac_skin() {
        return ui.add(wide_button(ui, text));
    }
    ui.vertical_centered(|ui| {
        let t = of(ui.ctx());
        let (rect, r) = ui.allocate_exact_size(Vec2::splat(88.0), Sense::CLICK);
        ui.painter().circle_filled(rect.center(), 44.0, if r.hovered() { t.button_hover } else { t.field });
        Icon::Finger.paint(ui.painter(), rect.center(), 46.0, t.text2);
        ui.add_space(12.0);
        let b = ui.add(wide_button(ui, text));
        if r.clicked() { r } else { b }
    })
    .inner
}

/// A label above a box, for dialogs and the lock screen.
pub fn above(ui: &mut Ui, name: &str) {
    ui.add_space(4.0);
    small(ui, name);
    ui.add_space(-4.0);
}

/// Words on a thin line, such as "or".
pub fn between(ui: &mut Ui, text: &str) {
    let t = of(ui.ctx());
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 40.0), Sense::hover());
    let g = galley(ui, text, FontId::proportional(12.0), t.text2, 200.0);
    let (c, half) = (rect.center(), g.size().x / 2.0);
    for (a, b) in [(rect.left(), c.x - half - 12.0), (c.x + half + 12.0, rect.right())] {
        ui.painter().line_segment([pos2(a, c.y), pos2(b, c.y)], Stroke::new(1.0_f32, t.mark));
    }
    ui.painter().galley(c - g.size() / 2.0, g, t.text2);
}

/// Draws `add` in a column of at most `max` points in the middle.
pub fn column<R>(ui: &mut Ui, max: f32, pad: f32, add: impl FnOnce(&mut Ui) -> R) -> R {
    let all = ui.available_rect_before_wrap();
    let side = ((all.width() - max) / 2.0).max(pad);
    let rect = Rect::from_min_max(pos2((all.left() + side).round(), all.top()), pos2((all.right() - side).round(), all.bottom()));
    ui.allocate_new_ui(UiBuilder::new().max_rect(rect), |ui| {
        ui.set_width(rect.width());
        add(ui)
    })
    .inner
}

/// A tab at the top (Windows) or above the session (Mac). Returns the tab and
/// whether its cross was clicked.
pub fn tab(ui: &mut Ui, id: Id, name: &str, state: &str, light: Option<Light>, chosen: bool, width: f32) -> (Response, bool) {
    let t = of(ui.ctx());
    let closes = light.is_some();
    let (rect, _) = ui.allocate_exact_size(vec2(width, 32.0), Sense::hover());
    let r = ui.interact(rect, id, Sense::click());
    r.widget_info(|| WidgetInfo::selected(WidgetType::SelectableLabel, ui.is_enabled(), chosen, if state.is_empty() { name.to_string() } else { format!("{name}, {state}") }));
    r.ctx.accesskit_node_builder(r.id, |n| n.set_role(egui::accesskit::Role::Tab));
    let corner = if t.mac { CornerRadius::same(16) } else { CornerRadius { nw: 8, ne: 8, sw: 0, se: 0 } };
    if chosen {
        ui.painter().rect_filled(rect, corner, if t.mac { t.field } else { t.bar });
        if !t.mac {
            // The small curves where the tab meets the toolbar.
            for (x, dir) in [(rect.left(), -1.0_f32), (rect.right(), 1.0)] {
                fillet(ui.painter(), pos2(x, rect.bottom()), vec2(dir, -1.0), 8.0, t.bar);
            }
        }
    } else if r.hovered() || r.has_focus() {
        ui.painter().rect_filled(rect, corner, t.hover);
    }
    focus_ring(ui, &r, rect.shrink(3.0), t.corner());
    let y = rect.center().y;
    let mut x = rect.left() + 12.0;
    match light {
        Some(l) => {
            dot(ui.painter(), pos2(x + 4.0, y), l);
            x += 16.0;
        }
        None => {
            Icon::Home.paint(ui.painter(), pos2(x + 8.0, y), 16.0, t.text);
            x += 24.0;
        }
    }
    line_at(ui, x, y, name, tab_font(), t.text, rect.right() - x - if closes { 32.0 } else { 4.0 });
    let mut close = false;
    if closes {
        let spot = Rect::from_center_size(pos2(rect.right() - 18.0, y), Vec2::splat(24.0));
        let mut sub = ui.new_child(UiBuilder::new().max_rect(spot).id_salt((id, "x")));
        let x = bare_icon(&mut sub, Icon::Close, &format!("Close {name}"), spot.size(), 11.0, false).on_hover_text("Close");
        close = x.clicked();
    }
    (r, close)
}

fn tab_font() -> FontId {
    FontId::proportional(if mac_skin() { 14.0 } else { 12.0 })
}

/// How wide a tab would like to be.
pub fn tab_width(ui: &Ui, name: &str, closes: bool) -> f32 {
    let text = galley(ui, name, tab_font(), Color32::PLACEHOLDER, 200.0).size().x;
    (text + if closes { 64.0 } else { 50.0 }).ceil()
}

/// A field to type in, with a list of earlier answers to pick from.
pub fn field_or_pick(ui: &mut Ui, text: &mut String, name: &str, hint: &str, list: &[String], width: f32) -> Response {
    let width = width.min(ui.available_width());
    let mut r = Field::new(text, name).hint(hint).width(width).room(0.0, if list.is_empty() { 0.0 } else { 26.0 }).show(ui);
    if list.is_empty() {
        return r;
    }
    let spot = Rect::from_center_size(pos2(r.rect.left() + width - 18.0, r.rect.center().y), vec2(28.0, 26.0));
    let mut sub = ui.new_child(UiBuilder::new().max_rect(spot).id_salt((name, "list")));
    let (at, open) = sub.allocate_exact_size(spot.size(), Sense::click());
    open.widget_info(|| WidgetInfo::labeled(WidgetType::Button, sub.is_enabled(), format!("{name}: show the list")));
    if open.hovered() {
        ui.painter().rect_filled(at, of(ui.ctx()).button_corner(), of(ui.ctx()).hover);
    }
    focus_ring(ui, &open, at, of(ui.ctx()).button_corner());
    list_arrow(ui, at.center());
    let popup = Id::new(("list of", name));
    if open.clicked() {
        ui.memory_mut(|m| m.toggle_popup(popup));
    }
    let field = r.clone().with_new_rect(Rect::from_min_size(r.rect.min, vec2(width, r.rect.height())));
    egui::popup_below_widget(ui, popup, &field, egui::PopupCloseBehavior::CloseOnClick, |ui| {
        ui.set_min_width(width - 12.0);
        ui.spacing_mut().item_spacing.y = 2.0;
        egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
            for l in list {
                if item(ui, l == text, l).clicked() {
                    *text = l.clone();
                    r.mark_changed();
                }
            }
        });
    });
    r
}

/// The row of small tools above a session.
pub fn tool_row<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    bar(ui, |ui| ui.horizontal(add).inner)
}
/// Something in a row of its own above a session.
pub fn bar<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    let r = egui::Frame::new().inner_margin(Margin { left: 12, right: 12, top: 2, bottom: 4 }).show(ui, |ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        ui.spacing_mut().button_padding = vec2(9.0, 4.0);
        ui.style_mut().override_font_id = Some(FontId::proportional(12.0));
        let w = &mut ui.visuals_mut().widgets;
        (w.inactive.weak_bg_fill, w.open.weak_bg_fill) = (Color32::TRANSPARENT, Color32::TRANSPARENT);
        add(ui)
    });
    r.inner
}
pub fn tool(ui: &mut Ui, on: bool, text: &str) -> Response {
    let t = of(ui.ctx());
    let g = galley(ui, text, FontId::proportional(12.0), t.text2, 300.0);
    let (rect, r) = ui.allocate_exact_size(vec2(g.size().x + 18.0, 26.0), Sense::click());
    r.widget_info(|| WidgetInfo::selected(WidgetType::SelectableLabel, ui.is_enabled(), on, text));
    if on || r.hovered() || r.has_focus() {
        ui.painter().rect_filled(rect, t.button_corner(), if on { t.selected } else { t.hover });
    }
    focus_ring(ui, &r, rect, t.button_corner());
    ui.painter().galley(rect.center() - g.size() / 2.0, g, t.text2);
    r
}
pub fn tool_gap(ui: &mut Ui) {
    ui.add_space(12.0);
}
/// An icon beside text, only to look at.
pub fn icon(ui: &mut Ui, icon: Icon) {
    let (rect, _) = ui.allocate_exact_size(vec2(18.0, 20.0), Sense::hover());
    icon.paint(ui.painter(), rect.center(), 14.0, of(ui.ctx()).text2);
}

/// Height of the strip with the tabs, and width of a window button (Windows).
pub const STRIP: f32 = 40.0;
pub const CAPTION: f32 = 46.0;

/// Minimize, maximize or close. `over`: the mouse is there, though only
/// Windows knows.
pub fn window_button(ui: &mut Ui, rect: Rect, icon: Icon, name: &str, over: bool) -> Response {
    let t = of(ui.ctx());
    let r = ui.interact(rect, Id::new(("window", icon as u8)), Sense::click());
    r.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, name));
    let over = over || r.hovered() || r.has_focus();
    let close = icon == Icon::Close;
    if over {
        ui.painter().rect_filled(rect, 0.0, if close { CLOSE } else { t.hover });
    }
    if r.has_focus() {
        ui.painter().rect_stroke(rect.shrink(1.0), 0.0, Stroke::new(2.0_f32, if close { ON_CLOSE } else { t.focus }), StrokeKind::Inside);
    }
    icon.paint(ui.painter(), rect.center(), 11.0, if over && close { ON_CLOSE } else { t.text });
    r
}

/// Dragging here moves the window, a double-click fills the screen: what the
/// title bar of a Mac window does. Draw what goes on top of it afterwards.
pub fn moves_window(ui: &Ui, rect: Rect) {
    if !cfg!(target_os = "macos") {
        return;
    }
    let r = ui.interact(rect, ui.id().with("moves window"), Sense::CLICK | Sense::DRAG);
    if r.drag_started() {
        ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
    }
    if r.double_clicked() {
        let big = ui.input(|i| i.viewport().maximized.unwrap_or(false));
        ui.ctx().send_viewport_cmd(egui::ViewportCommand::Maximized(!big));
    }
}

pub fn small_title(ui: &mut Ui, text: &str) {
    let c = of(ui.ctx()).text2;
    ui.label(RichText::new(text).size(13.0).color(c));
}

/// The app's name in the title bar.
pub fn title_text(ui: &Ui, x: f32, y: f32) {
    line_at(ui, x, y, NAME, FontId::proportional(12.0), of(ui.ctx()).text2, 200.0);
}

pub fn version(ui: &mut Ui) {
    let (c, mac) = (of(ui.ctx()).text2, mac_skin());
    let text = if mac { env!("CARGO_PKG_VERSION") } else { concat!("v", env!("CARGO_PKG_VERSION")) };
    ui.label(RichText::new(text).size(if mac { 13.0 } else { 12.0 }).color(c));
    ui.add_space(8.0);
}

/// "Not saved yet", with a mark.
pub fn unsaved(ui: &mut Ui) -> Response {
    let t = of(ui.ctx());
    let (rect, _) = ui.allocate_exact_size(vec2(7.0, 20.0), Sense::hover());
    ui.painter().circle_filled(rect.center(), 3.0, t.warn);
    let f = strong_font(ui.ctx(), 14.0);
    ui.label(RichText::new("Not saved yet").font(f).color(t.warn))
}

/// What is wrong with the field above it, or what goes in it.
pub fn field_note(ui: &mut Ui, text: &str, bad: bool) {
    let t = of(ui.ctx());
    wrap(ui);
    let r = ui.label(RichText::new(text).size(12.0).color(if bad { t.bad } else { t.text2 }));
    if bad {
        announce(&r);
    }
}

/// Paints over the corners of `rect` so that they look round.
pub fn round_off(p: &egui::Painter, rect: Rect, r: f32, color: Color32) {
    for (corner, x, y) in [(rect.left_top(), 1.0, 1.0), (rect.right_top(), -1.0, 1.0), (rect.right_bottom(), -1.0, -1.0), (rect.left_bottom(), 1.0, -1.0)] {
        fillet(p, corner, vec2(x, y), r, color);
    }
}

/// Fills between a corner and the arc that rounds it off. `into`: the way
/// from the corner to the middle of the arc.
fn fillet(p: &egui::Painter, corner: Pos2, into: Vec2, r: f32, color: Color32) {
    let c = corner + into * r;
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(corner, color);
    for i in 0..=10 {
        let a = std::f32::consts::FRAC_PI_2 * i as f32 / 10.0;
        mesh.colored_vertex(c - vec2(into.x * a.cos(), into.y * a.sin()) * r, color);
    }
    (1..=10).for_each(|i| mesh.add_triangle(0, i, i + 1));
    p.add(Shape::mesh(mesh));
}

/// A small word in a box, such as "Live video".
pub fn chip(ui: &mut Ui, text: &str) -> Response {
    let t = of(ui.ctx());
    let g = galley(ui, text, FontId::proportional(12.0), t.text2, 200.0);
    let (rect, r) = ui.allocate_exact_size(g.size() + vec2(16.0, 6.0), Sense::hover());
    ui.painter().rect_filled(rect, 4.0, t.field_hover);
    ui.painter().galley(rect.min + vec2(8.0, 3.0), g, t.text2);
    r
}

/// Wraps text instead of letting it run off, whatever the layout around it.
pub fn wrap(ui: &mut Ui) {
    ui.style_mut().wrap_mode = Some(TextWrapMode::Wrap);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How bright a colour is, as WCAG counts it.
    fn brightness(c: Color32) -> f32 {
        let part = |v: u8| {
            let v = f32::from(v) / 255.0;
            if v <= 0.040_45 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * part(c.r()) + 0.7152 * part(c.g()) + 0.0722 * part(c.b())
    }
    /// A see-through colour on a solid one.
    fn on(top: Color32, back: Color32) -> Color32 {
        let mix = |t: u8, b: u8| (f32::from(t) + f32::from(b) * (1.0 - f32::from(top.a()) / 255.0)).round() as u8;
        Color32::from_rgb(mix(top.r(), back.r()), mix(top.g(), back.g()), mix(top.b(), back.b()))
    }
    fn contrast(a: Color32, b: Color32) -> f32 {
        let (a, b) = (brightness(a), brightness(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn text_is_easy_to_read() {
        for (look, t) in [("Windows light", &WIN_LIGHT), ("Windows dark", &WIN_DARK), ("Mac light", &MAC_LIGHT), ("Mac dark", &MAC_DARK)] {
            let need = |what: &str, a: Color32, b: Color32, least: f32| assert!(contrast(a, b) >= least, "{look}: {what} is {:.2}", contrast(a, b));
            for back in [t.top, t.bar, t.side, t.page, t.locked, t.sheet] {
                for (what, c) in [("text", t.text), ("quiet text", t.text2), ("link", t.link), ("warning", t.warn), ("error", t.bad)] {
                    need(what, c, back, 4.5);
                }
                // Hints in fields, and text on what is chosen, hovered or pressed.
                for shade in [t.field, t.field_hover, t.field_focus, t.hover, t.selected, t.button, t.button_hover] {
                    need("quiet text on a shade", t.text2, on(shade, back), 4.5);
                }
                need("Delete, hovered", t.bad, on(t.hover, back), 4.5);
                for (what, c) in [("connected", t.ok), ("connecting", t.warn), ("not connected", on(t.edge, back)), ("switch", t.accent), ("focus", t.focus)] {
                    need(what, c, back, 3.0);
                }
            }
            for a in [t.accent, t.accent_hover, t.accent_down] {
                need("main button", t.on_accent, a, 4.5);
            }
        }
    }

    #[test]
    fn colours_are_named_only_here() {
        for (file, text) in [
            ("app.rs", include_str!("app.rs")),
            ("list.rs", include_str!("app/list.rs")),
            ("overview.rs", include_str!("app/overview.rs")),
            ("own_windows.rs", include_str!("app/own_windows.rs")),
            ("vault_ui.rs", include_str!("vault_ui.rs")),
            ("transfer.rs", include_str!("transfer.rs")),
            ("cloudpc.rs", include_str!("cloudpc.rs")),
            ("cloudpc_mac.rs", include_str!("cloudpc_mac.rs")),
            ("cloud_rules.rs", include_str!("cloud_rules.rs")),
            ("nearby.rs", include_str!("nearby.rs")),
            ("rdp_embed.rs", include_str!("rdp_embed.rs")),
            ("rdp_iron.rs", include_str!("rdp_iron.rs")),
            ("vnc_tab.rs", include_str!("vnc_tab.rs")),
        ] {
            let text = text.replace("\r\n", "\n");
            let code = text.split("#[cfg(test)]\nmod ").next().unwrap();
            for (n, l) in code.lines().enumerate() {
                let own = ["Color32::WHITE", "Color32::BLACK", "Color32::GRAY", "Color32::LIGHT", "Color32::from_gray", "from_black_alpha", "from_white_alpha", "strong_text_color()"];
                assert!(!own.iter().any(|w| l.contains(w)), "{file}:{}: {l}", n + 1);
                // Pixels of a remote picture are the only numbers allowed.
                assert!(!l.contains("Color32::from_rgb(") || l.contains("(p >> 16)"), "{file}:{}: {l}", n + 1);
            }
        }
    }

    #[test]
    fn icons_stay_in_their_square() {
        for mac in [false, true] {
            use Icon::*;
            for i in [Menu, Plus, Key, Gear, Find, Down, Right, Close, Minimize, Maximize, Restore, Home, Power, Sync, Lock, Full, Window, Bolt, Eye, Back, Finger, Check, Warning] {
                let (square, path) = i.path(mac);
                let all = lines(path);
                assert!(!all.is_empty() && all.iter().all(|l| l.len() > 1), "{i:?}");
                for p in all.into_iter().flatten() {
                    assert!((-0.2..=square + 0.2).contains(&p.x) && (-0.2..=square + 0.2).contains(&p.y), "{i:?} {p:?}");
                }
            }
        }
    }
}
