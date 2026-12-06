//! The look of the window: the mockup's palette, fonts and icons (the
//! claude.ai artifact named in `docs/spec.md` §8), and the container and
//! button styles built from them.

use std::borrow::Cow;
use std::sync::OnceLock;

use iced::widget::text::LineHeight;
use iced::widget::{button, container, svg, text};
use iced::{Background, Border, Color, Element, Font, Pixels, Shadow, Theme, Vector, font};

const fn hex(v: u32) -> Color {
    Color::from_rgb(((v >> 16) & 255) as f32 / 255.0, ((v >> 8) & 255) as f32 / 255.0, (v & 255) as f32 / 255.0)
}

// The artifact's CSS variables.
pub const BG: Color = hex(0x101114);
pub const PANEL: Color = hex(0x17181c);
pub const STRIP: Color = hex(0x1b1c21);
pub const RAISED: Color = hex(0x22242a);
pub const CTL: Color = hex(0x2b2d35);
pub const CTL_H: Color = hex(0x353843);
pub const LINE: Color = hex(0x2a2c34);
pub const LINE2: Color = hex(0x3b3e49);
pub const WELL: Color = hex(0x0b0c0e);
pub const TX: Color = hex(0xe9eaee);
pub const TX2: Color = hex(0xaeb1bb);
pub const TX3: Color = hex(0x8d909b);
/// Text on a light fill: a lit button, a mix badge.
pub const DARK: Color = hex(0x0d0e10);
/// A control that does nothing here.
pub const NA: Color = hex(0x5d606b);
pub const OK: Color = hex(0x43c988);
pub const HOT: Color = hex(0xe8c64a);
pub const CLIP: Color = hex(0xff5148);
pub const SOLO: Color = hex(0xf2c94c);
pub const MUTE: Color = hex(0xe5484d);
pub const WARN: Color = hex(0xff9f45);
pub const MENU: Color = hex(0x1c1d22);
pub const FOCUS: Color = hex(0x8ab4f8);
/// The "changed outside" bar and the clock message box.
pub const NOTE_BG: Color = hex(0x2a2118);
pub const NOTE_LINE: Color = hex(0x4a3620);
/// A muted knob's ring.
pub const MUTED_RING: Color = hex(0x5a2a2c);

/// Mix colors in bus order (spec §8.6): Main neutral, A teal, B lilac.
pub const MIX: [Color; 3] = [hex(0xe4e6ec), hex(0x4cc3d9), hex(0xb894f5)];

pub fn mix_color(k: usize) -> Color {
    MIX.get(k).copied().unwrap_or(TX2)
}

/// `c` laid over `base` at `a`: the mockup's `color-mix`.
pub fn mix(c: Color, base: Color, a: f32) -> Color {
    Color::from_rgb(base.r + (c.r - base.r) * a, base.g + (c.g - base.g) * a, base.b + (c.b - base.b) * a)
}

pub fn alpha(c: Color, a: f32) -> Color {
    Color { a, ..c }
}

// ---- fonts ------------------------------------------------------------------

/// Inter, static instances of the variable font (`assets/fonts`).
pub const UI: Font = Font::with_name("Inter Variable");
pub const UI5: Font = Font { weight: font::Weight::Medium, ..UI };
pub const UI6: Font = Font { weight: font::Weight::Semibold, ..UI };
pub const UI7: Font = Font { weight: font::Weight::Bold, ..UI };
/// Numbers.
pub const MONO: Font = Font::with_name("JetBrains Mono");
pub const MONO5: Font = Font { weight: font::Weight::Medium, ..MONO };

pub fn fonts() -> Vec<Cow<'static, [u8]>> {
    vec![
        include_bytes!("../../assets/fonts/Inter-Regular.ttf").as_slice().into(),
        include_bytes!("../../assets/fonts/Inter-Medium.ttf").as_slice().into(),
        include_bytes!("../../assets/fonts/Inter-SemiBold.ttf").as_slice().into(),
        include_bytes!("../../assets/fonts/Inter-Bold.ttf").as_slice().into(),
        include_bytes!("../../assets/fonts/JetBrainsMono-Regular.ttf").as_slice().into(),
        include_bytes!("../../assets/fonts/JetBrainsMono-Medium.ttf").as_slice().into(),
    ]
}

/// What the window and the screenshots run with: the fonts above, Inter
/// 13 px by default.
pub fn settings() -> iced::Settings {
    iced::Settings { fonts: fonts(), default_font: UI, default_text_size: Pixels(13.0), ..Default::default() }
}

pub fn theme() -> Theme {
    Theme::custom(
        "audient-desk",
        iced::theme::Palette { background: BG, text: TX, primary: MIX[1], success: OK, warning: WARN, danger: CLIP },
    )
}

/// Text at the mockup's 13/18 px.
pub fn t<'a>(s: impl text::IntoFragment<'a>) -> iced::widget::Text<'a> {
    text(s).size(13).line_height(LineHeight::Absolute(Pixels(18.0))).font(UI)
}

pub fn mono<'a>(s: impl text::IntoFragment<'a>) -> iced::widget::Text<'a> {
    text(s).size(13).line_height(LineHeight::Absolute(Pixels(18.0))).font(MONO)
}

// ---- icons ------------------------------------------------------------------

/// The artifact's icons: 24×24 strokes in white, recolored when drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Chevron,
    ChevronRight,
    Check,
    Undo,
    Redo,
    Phones,
    Speaker,
    Speaker2,
    Computer,
    Mic,
    Knob,
    Mute,
    Sound,
    Link,
    Unplugged,
    Lock,
    Grid,
    Vm,
    Question,
    Warning,
    Usb,
    Refresh,
    Pencil,
}

impl Icon {
    const ALL: [Icon; 23] = [
        Icon::Chevron,
        Icon::ChevronRight,
        Icon::Check,
        Icon::Undo,
        Icon::Redo,
        Icon::Phones,
        Icon::Speaker,
        Icon::Speaker2,
        Icon::Computer,
        Icon::Mic,
        Icon::Knob,
        Icon::Mute,
        Icon::Sound,
        Icon::Link,
        Icon::Unplugged,
        Icon::Lock,
        Icon::Grid,
        Icon::Vm,
        Icon::Question,
        Icon::Warning,
        Icon::Usb,
        Icon::Refresh,
        Icon::Pencil,
    ];

    fn body(self) -> &'static str {
        match self {
            Icon::Chevron => r#"<path d="M7 10l5 5 5-5"/>"#,
            Icon::ChevronRight => r#"<path d="M10 7l5 5-5 5"/>"#,
            Icon::Check => r#"<path d="M5 12.5l4.5 4.5L19 7"/>"#,
            Icon::Undo => r#"<path d="M9 14L4 9l5-5"/><path d="M4 9h10a6 6 0 0 1 0 12h-3"/>"#,
            Icon::Redo => r#"<path d="M15 14l5-5-5-5"/><path d="M20 9H10a6 6 0 0 0 0 12h3"/>"#,
            Icon::Phones => {
                r#"<path d="M4 14v-2a8 8 0 0 1 16 0v2"/><path d="M4 14h3v6H6a2 2 0 0 1-2-2z"/><path d="M20 14h-3v6h1a2 2 0 0 0 2-2z"/>"#
            }
            Icon::Speaker => {
                r#"<rect x="6" y="3" width="12" height="18" rx="2"/><circle cx="12" cy="14.5" r="3"/><circle cx="12" cy="7.5" r="1"/>"#
            }
            Icon::Speaker2 => {
                r#"<rect x="9" y="3" width="11" height="15" rx="2"/><circle cx="14.5" cy="12.5" r="2.5"/><circle cx="14.5" cy="7" r=".8"/><path d="M5 7v12a2 2 0 0 0 2 2h9"/>"#
            }
            Icon::Computer => {
                r#"<rect x="3" y="4" width="18" height="12" rx="2"/><path d="M8 20h8"/><path d="M12 16v4"/><circle cx="12" cy="10" r="2"/>"#
            }
            Icon::Mic => r#"<rect x="9" y="3" width="6" height="11" rx="3"/><path d="M5 11a7 7 0 0 0 14 0"/><path d="M12 18v3"/>"#,
            Icon::Knob => r#"<circle cx="12" cy="12" r="8"/><path d="M12 12l3.5-3.5"/>"#,
            Icon::Mute => r#"<path d="M4 10v4h3l5 4V6L7 10z"/><path d="M16 9.5l5 5"/><path d="M21 9.5l-5 5"/>"#,
            Icon::Sound => r#"<path d="M4 10v4h3l5 4V6L7 10z"/><path d="M16 9a4 4 0 0 1 0 6"/><path d="M18.5 6.5a8 8 0 0 1 0 11"/>"#,
            Icon::Link => {
                r#"<path d="M10 14a4 4 0 0 0 5.7 0l3-3a4 4 0 0 0-5.7-5.7l-1 1"/><path d="M14 10a4 4 0 0 0-5.7 0l-3 3a4 4 0 0 0 5.7 5.7l1-1"/>"#
            }
            Icon::Unplugged => {
                r#"<path d="M9 3v5"/><path d="M15 3v5"/><path d="M6 8h12v3a6 6 0 0 1-12 0z"/><path d="M12 17v4"/><path d="M3 3l18 18"/>"#
            }
            Icon::Lock => r#"<rect x="5" y="11" width="14" height="9" rx="2"/><path d="M8 11V8a4 4 0 0 1 8 0v3"/>"#,
            Icon::Grid => {
                r#"<rect x="4" y="4" width="7" height="7" rx="1.5"/><rect x="13" y="4" width="7" height="7" rx="1.5"/><rect x="4" y="13" width="7" height="7" rx="1.5"/><rect x="13" y="13" width="7" height="7" rx="1.5"/>"#
            }
            Icon::Vm => {
                r#"<rect x="3" y="4" width="18" height="13" rx="2"/><rect x="8" y="8" width="8" height="5" rx="1"/><path d="M8 21h8"/>"#
            }
            Icon::Question => {
                r#"<circle cx="12" cy="12" r="9"/><path d="M9.5 9.5a2.5 2.5 0 1 1 3.5 2.3c-.7.4-1 1-1 1.7"/><path d="M12 17v.5"/>"#
            }
            Icon::Warning => r#"<path d="M12 4l9 16H3z"/><path d="M12 10v5"/><path d="M12 17.5v.5"/>"#,
            Icon::Usb => {
                r#"<path d="M12 21V5"/><path d="M9.5 7.5L12 4l2.5 3.5"/><path d="M12 15l-4-3V9"/><circle cx="8" cy="8" r="1"/><path d="M12 17l4-3v-2"/><rect x="15" y="10" width="2" height="2"/>"#
            }
            Icon::Refresh => r#"<path d="M20 12a8 8 0 1 1-2.6-5.9"/><path d="M20 4v5h-5"/>"#,
            Icon::Pencil => r#"<path d="M4 20h4L19 9l-4-4L4 16z"/><path d="M13.5 6.5l4 4"/>"#,
        }
    }

    /// Parsed once: a handle made per frame would be hashed per frame.
    fn handle(self) -> svg::Handle {
        static HANDLES: OnceLock<Vec<svg::Handle>> = OnceLock::new();
        let all = HANDLES.get_or_init(|| {
            Icon::ALL
                .iter()
                .map(|i| {
                    let src = format!(
                        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#fff" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round">{}</svg>"##,
                        i.body()
                    );
                    svg::Handle::from_memory(src.into_bytes())
                })
                .collect()
        });
        all[Icon::ALL.iter().position(|i| *i == self).unwrap_or(0)].clone()
    }
}

pub fn icon<'a, M: 'a>(i: Icon, color: Color, size: f32) -> Element<'a, M> {
    svg(i.handle()).width(size).height(size).style(move |_, _| svg::Style { color: Some(color) }).into()
}

/// The app's mark: the knob with the A and B dots.
pub fn logo<'a, M: 'a>(size: f32) -> Element<'a, M> {
    static LOGO: OnceLock<svg::Handle> = OnceLock::new();
    let h = LOGO.get_or_init(|| {
        svg::Handle::from_memory(
            br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 256 256"><rect x="8" y="8" width="240" height="240" rx="56" fill="#24262d"/><path d="M74.26 181.74A76 76 0 1 1 181.74 181.74" fill="none" stroke="#3f424c" stroke-width="20" stroke-linecap="round"/><path d="M74.26 181.74A76 76 0 1 1 190.26 84.41" fill="none" stroke="#f2f2f5" stroke-width="20" stroke-linecap="round"/><circle cx="111" cy="204" r="11" fill="#4cc3d9"/><circle cx="145" cy="204" r="11" fill="#b894f5"/></svg>"##
                .as_slice(),
        )
    });
    svg(h.clone()).width(size).height(size).into()
}

// ---- container styles -------------------------------------------------------

pub fn fill(bg: Color, radius: f32) -> container::Style {
    container::Style {
        background: Some(bg.into()),
        border: Border { radius: radius.into(), ..Border::default() },
        text_color: Some(TX),
        ..Default::default()
    }
}

pub fn framed(bg: Option<Color>, line: Color, radius: f32) -> container::Style {
    container::Style {
        background: bg.map(Background::Color),
        border: Border { color: line, width: 1.0, radius: radius.into() },
        text_color: Some(TX),
        ..Default::default()
    }
}

/// A floating surface: menus and sheets.
pub fn floating(bg: Color, radius: f32) -> container::Style {
    container::Style {
        shadow: Shadow { color: alpha(Color::BLACK, 0.6), offset: Vector::new(0.0, 14.0), blur_radius: 40.0 },
        ..framed(Some(bg), LINE2, radius)
    }
}

/// The well behind a segmented control or a number.
pub fn well() -> container::Style {
    framed(Some(WELL), LINE, 6.0)
}

// ---- button styles ----------------------------------------------------------

fn hovered(s: button::Status) -> bool {
    matches!(s, button::Status::Hovered | button::Status::Pressed)
}

fn plain(bg: Option<Color>, fg: Color, radius: f32) -> button::Style {
    button::Style {
        background: bg.map(Background::Color),
        text_color: fg,
        border: Border { radius: radius.into(), ..Border::default() },
        ..Default::default()
    }
}

/// `.btn`: a gray action button.
pub fn btn(_: &Theme, s: button::Status) -> button::Style {
    match s {
        button::Status::Disabled => plain(Some(CTL), NA, 5.0),
        _ => plain(Some(if hovered(s) { CTL_H } else { CTL }), TX, 5.0),
    }
}

/// `.btn.pri`: the one action a sheet leads to.
pub fn btn_primary(_: &Theme, s: button::Status) -> button::Style {
    match s {
        button::Status::Disabled => plain(Some(CTL), NA, 5.0),
        _ => plain(Some(if hovered(s) { Color::WHITE } else { MIX[0] }), DARK, 5.0),
    }
}

/// `.btn.dng`: Reset.
pub fn btn_danger(_: &Theme, s: button::Status) -> button::Style {
    button::Style {
        border: Border { color: hex(0x5a2a2a), width: 1.0, radius: 5.0.into() },
        ..plain(hovered(s).then_some(RAISED), hex(0xff8a84), 5.0)
    }
}

/// No surface until hovered: header buttons, menu rows, links.
pub fn ghost(fg: Color, radius: f32) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_, s| match s {
        button::Status::Disabled => plain(None, NA, radius),
        _ => plain(hovered(s).then_some(RAISED), fg, radius),
    }
}

/// A row of a menu.
pub fn menu_item(_: &Theme, s: button::Status) -> button::Style {
    match s {
        button::Status::Disabled => plain(None, hex(0x6b6e79), 5.0),
        _ => plain(hovered(s).then_some(CTL_H), TX, 5.0),
    }
}

/// One choice of a segmented control.
pub fn seg(on: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_, s| {
        if on {
            button::Style {
                shadow: Shadow { color: alpha(Color::BLACK, 0.4), offset: Vector::new(0.0, 1.0), blur_radius: 2.0 },
                ..plain(Some(CTL_H), TX, 4.0)
            }
        } else {
            plain(None, if hovered(s) { TX } else { TX2 }, 4.0)
        }
    }
}

/// A square key on a strip: mute or solo.
pub fn key(lit: Option<(Color, Color)>, available: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_, s| match lit {
        Some((bg, fg)) => plain(Some(bg), fg, 4.0),
        None if !available => button::Style { border: Border { color: LINE, width: 1.0, radius: 4.0.into() }, ..plain(None, NA, 4.0) },
        None => plain(Some(if hovered(s) { CTL_H } else { CTL }), if hovered(s) { TX } else { TX2 }, 4.0),
    }
}

/// `.tg`: a wide toggle with a lamp.
pub fn toggle(on: bool, red: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_, s| match (on, red) {
        (true, true) => plain(Some(MUTE), Color::WHITE, 5.0),
        (true, false) => plain(Some(MIX[0]), DARK, 5.0),
        _ if s == button::Status::Disabled => plain(Some(CTL), TX3, 5.0),
        _ => plain(Some(if hovered(s) { CTL_H } else { CTL }), TX, 5.0),
    }
}

/// `.tgl`: a small toggle in a table.
pub fn small_toggle(on: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_, s| {
        if on { plain(Some(MIX[0]), DARK, 4.0) } else { plain(Some(if hovered(s) { CTL_H } else { CTL }), TX2, 4.0) }
    }
}

/// A mix letter in an output's source switch.
pub fn cell(lit: Option<Color>) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_, s| match lit {
        Some(c) => plain(Some(c), DARK, 3.0),
        None => plain(hovered(s).then_some(CTL), if hovered(s) { TX } else { TX3 }, 3.0),
    }
}

/// The lamp of a toggle.
pub fn lamp<'a, M: 'a>(on: bool, red: bool) -> Element<'a, M> {
    let (bg, line) = match (on, red) {
        (true, true) => (Color::WHITE, None),
        (true, false) => (DARK, None),
        _ => (hex(0x14151a), Some(hex(0x4a4d59))),
    };
    container(iced::widget::Space::new())
        .width(8)
        .height(8)
        .style(move |_| match line {
            Some(l) => framed(Some(bg), l, 4.0),
            None => fill(bg, 4.0),
        })
        .into()
}

/// A status light: on, off (a ring), warning or bad.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Led {
    On,
    Off,
    Warn,
    Bad,
}

pub fn led<'a, M: 'a>(l: Led) -> Element<'a, M> {
    container(iced::widget::Space::new())
        .width(7)
        .height(7)
        .style(move |_| match l {
            Led::On => fill(OK, 3.5),
            Led::Warn => fill(WARN, 3.5),
            Led::Bad => fill(CLIP, 3.5),
            Led::Off => container::Style { border: Border { color: TX3, width: 1.5, radius: 3.5.into() }, ..Default::default() },
        })
        .into()
}

/// A mix's letter on its color.
pub fn badge<'a, M: 'a>(letter: char, k: usize, size: f32) -> Element<'a, M> {
    let radius = if size < 18.0 { 3.0 } else { 4.0 };
    container(text(letter.to_string()).size(if size > 20.0 { 14 } else { 13 }).font(UI7).color(DARK))
        .width(size)
        .height(size)
        .center_x(size)
        .center_y(size)
        .style(move |_| fill(mix_color(k), radius))
        .into()
}

/// A thin rule.
pub fn hline<'a, M: 'a>(c: Color) -> Element<'a, M> {
    container(iced::widget::Space::new()).width(iced::Length::Fill).height(1).style(move |_| fill(c, 0.0)).into()
}

pub fn vline<'a, M: 'a>(c: Color, h: f32) -> Element<'a, M> {
    container(iced::widget::Space::new()).width(1).height(h).style(move |_| fill(c, 0.0)).into()
}
