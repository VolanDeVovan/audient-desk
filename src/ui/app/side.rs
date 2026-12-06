//! The right column (spec §8.2, §8.3): Outputs, Speakers, Headphones and
//! Talkback, on every page.

use iced::widget::{Space, button, canvas, column, container, row, scrollable, text};
use iced::{Alignment, Border, Color, Element, Length};

use super::mixer::out_icon;
use super::*;
use crate::desk::{ALT_TRIM, Listen, Origin, OutSource};
use crate::ui::controls::{Bars, Knob, NumKind, Number, Splitter};
use crate::ui::model::OutputRow;
use crate::ui::theme::{CTL, LINE2, MENU, RAISED, UI7, mix_color};

/// The width the column is drawn for; it is never narrower.
pub(super) const MIN_WIDTH: f32 = 300.0;
const MAX_WIDTH: f32 = 560.0;
/// What the pages keep beside a dragged-out column.
const PAGE_ROOM: f32 = 600.0;

#[derive(serde::Serialize, serde::Deserialize, Default)]
struct WindowFile {
    side_width: Option<f32>,
}

fn window_path() -> std::path::PathBuf {
    crate::runtime::config_dir().join("window.toml")
}

/// The width last dragged to; a missing or broken file is the least width.
pub(super) fn load_width() -> f32 {
    std::fs::read_to_string(window_path())
        .ok()
        .and_then(|t| toml::from_str::<WindowFile>(&t).ok())
        .and_then(|f| f.side_width)
        .filter(|w| w.is_finite())
        .unwrap_or(MIN_WIDTH)
}

pub(super) fn save_width(w: f32) {
    let f = WindowFile { side_width: Some(w.round()) };
    if let Err(e) = crate::store::save(&window_path(), &f) {
        tracing::warn!("{e}");
    }
}

impl App {
    /// The dragged width within what the window has room for now.
    pub(super) fn side_width(&self) -> f32 {
        let max = MAX_WIDTH.min(self.width - PAGE_ROOM).max(MIN_WIDTH);
        self.side.clamp(MIN_WIDTH, max)
    }
}

fn section_head<'a>(title: &'a str, right: Element<'a, Message>) -> Element<'a, Message> {
    container(row![theme::t(title).font(UI6).color(TX2), Space::new().width(Length::Fill), right].align_y(Alignment::Center))
        .height(28)
        .center_y(28)
        .into()
}

/// A tag at the right of a section's header.
fn tag<'a>(s: &'a str, icon: bool) -> Element<'a, Message> {
    let mut r = row![].spacing(4).align_y(Alignment::Center);
    if icon {
        r = r.push(theme::icon(Icon::Knob, TX3, 13.0));
    }
    r.push(theme::t(s).color(TX3)).into()
}

/// A wide toggle with its lamp: Mute speakers, Quieter, Talk.
fn toggle<'a>(label: &'a str, note: &'a str, on: bool, red: bool, msg: Option<Message>) -> button::Button<'a, Message> {
    let fg = match (on, red) {
        (true, true) => Color::WHITE,
        (true, false) => theme::DARK,
        _ => TX,
    };
    let mut r = row![theme::lamp(on, red), theme::t(label).font(UI6).color(fg)].spacing(9).align_y(Alignment::Center);
    if !note.is_empty() {
        r = r.push(theme::t(note).color(if on { theme::alpha(fg, 0.7) } else { TX2 }));
    }
    button(container(r).height(Length::Fill).center_y(Length::Fill))
        .padding([5, 10])
        .width(Length::Fill)
        .style(theme::toggle(on, red))
        .on_press_maybe(msg)
}

fn db_int(v: f32) -> String {
    if v <= -0.5 { format!("−{:.0}", -v) } else { format!("{v:.0}") }
}

fn db_tenth(v: f32) -> String {
    if v <= -0.05 {
        format!("−{:.1}", -v)
    } else if v >= 0.05 {
        format!("+{v:.1}")
    } else {
        "0.0".into()
    }
}

impl App {
    pub(super) fn right<'a>(&'a self, p: &'a Profile, d: &'a DeviceStatus) -> Element<'a, Message> {
        let sep = || theme::hline(LINE);
        let c = column![
            self.outputs(p, d),
            Space::new().height(6),
            sep(),
            self.listen(p, d),
            Space::new().height(6),
            sep(),
            self.speakers(p, d),
            Space::new().height(6),
            sep(),
            self.headphones(p, d),
            Space::new().height(6),
            sep(),
            self.talkback(p, d),
        ]
        .padding(iced::Padding { top: 2.0, right: 12.0, bottom: 10.0, left: 12.0 });
        let width = self.side_width();
        let panel = container(scrollable(c).height(Length::Fill).direction(iced::widget::scrollable::Direction::Vertical(
            iced::widget::scrollable::Scrollbar::new().width(0).scroller_width(0),
        )))
        .width(width)
        .height(Length::Fill)
        .style(|_| iced::widget::container::Style {
            border: Border { color: LINE, width: 1.0, radius: 0.0.into() },
            ..theme::fill(PANEL, 0.0)
        });
        // The handle lies over the column's left border, so the column keeps
        // its width and the pages do not move by the handle's.
        let handle = canvas(Splitter { width, reset: MIN_WIDTH, on_change: Box::new(Message::SideWidth) }).width(6).height(Length::Fill);
        iced::widget::stack![panel, handle].into()
    }

    fn outputs<'a>(&'a self, p: &'a Profile, d: &'a DeviceStatus) -> Element<'a, Message> {
        let mut c = column![section_head("Outputs", theme::t("plays").color(TX3).into())].spacing(0);
        for r in model::output_rows(p, &d.desk, self.editing) {
            c = c.push(self.output_row(p, d, r));
        }
        c.into()
    }

    fn output_row<'a>(&'a self, p: &'a Profile, d: &'a DeviceStatus, r: OutputRow) -> Element<'a, Message> {
        let k = self.editing;
        let hear = r.hears_editing;
        let level = self.tap_levels(p, &r.taps).into_iter().fold(OFF_DB, f32::max);
        let sub_color = if r.why { WARN } else { TX2 };
        let info = column![
            theme::t(r.name.clone()).font(UI6),
            row![theme::led(r.led), theme::t(r.sub.clone()).color(sub_color).wrapping(text::Wrapping::None)]
                .spacing(6)
                .align_y(Alignment::Center),
            Space::new().height(3),
            canvas(Bars { levels: vec![level], thick: 3.0 }).width(120).height(3),
        ];
        let name = button(
            row![
                container(theme::icon(out_icon(r.icon), TX2, 18.0)).width(24).padding(iced::Padding { top: 2.0, ..Default::default() }),
                info
            ]
            .spacing(6),
        )
        .padding([5, 6])
        .width(Length::Fill)
        .style(theme::ghost(TX, 5.0))
        .on_press_maybe(r.mix.map(Message::Edit));
        let row_el = row![name, self.source_switch(p, d, &r)].align_y(Alignment::Start);
        let bar_c = mix_color(k);
        let body: Element<'a, Message> = if hear {
            row![
                container(Space::new()).width(3).height(Length::Fill).style(move |_| theme::fill(bar_c, 1.5)),
                container(row_el).width(Length::Fill)
            ]
            .height(52)
            .into()
        } else {
            row![Space::new().width(3), row_el].height(52).into()
        };
        container(body).height(52).style(move |_| if hear { theme::fill(RAISED, 5.0) } else { Default::default() }).into()
    }

    /// `M A B ▾`: a mix with a click, the rest from the menu.
    fn source_switch<'a>(&'a self, p: &'a Profile, d: &'a DeviceStatus, r: &OutputRow) -> Element<'a, Message> {
        let record = r.key == "record";
        let mut cells = row![].spacing(1).align_y(Alignment::Center);
        for k in 0..model::mixes(p) {
            let on = r.mix == Some(k);
            let mix = d.desk.mixes[k].key.clone();
            let msg = if record {
                Message::Apply(Op::Loopback { mix: (!on).then_some(mix) })
            } else {
                Message::Apply(Op::OutputSource { output: r.key.clone(), source: OutSource::Mix(mix), confirmed: false })
            };
            cells = cells.push(
                button(container(text(model::mix_letter(p, k).to_string()).font(UI7).size(13)).center(Length::Fill))
                    .width(24)
                    .height(24)
                    .padding(0)
                    .style(theme::cell(on.then_some(mix_color(k))))
                    .on_press(msg),
            );
        }
        let open = matches!(&self.menu, Some(Menu::Output { key, .. }) if *key == r.key);
        let custom = r.custom;
        let more = button(container(theme::icon(Icon::Chevron, if custom { theme::DARK } else { TX2 }, 14.0)).center(Length::Fill))
            .width(20)
            .height(24)
            .padding(0)
            .style(move |_, s| button::Style {
                background: Some(
                    if custom {
                        theme::MIX[0]
                    } else if open || matches!(s, button::Status::Hovered) {
                        CTL
                    } else {
                        Color::TRANSPARENT
                    }
                    .into(),
                ),
                border: Border { radius: 3.0.into(), ..Border::default() },
                ..Default::default()
            })
            .on_press(Message::Menu(if open { None } else { Some(Menu::Output { key: r.key.clone(), sides: false }) }));
        let switch = container(cells.push(more)).padding(2).style(|_| theme::well());
        let sides = matches!(&self.menu, Some(Menu::Output { key, sides: true }) if *key == r.key);
        let menu = self.output_menu(p, d, &r.key, sides);
        let w = if sides { 268.0 + 8.0 + 300.0 } else { 268.0 };
        container(DropDown::new(switch, menu, open).width(w).alignment(Drop::Bottom).offset(4.0).on_dismiss(Message::Menu(None)))
            .padding(iced::Padding { top: 6.0, right: 4.0, ..Default::default() })
            .into()
    }

    fn speakers<'a>(&'a self, _p: &'a Profile, d: &'a DeviceStatus) -> Element<'a, Message> {
        let m = &d.desk.monitor;
        let desk = &d.desk;
        let right: Element<'a, Message> = if m.level_origin == Origin::App {
            tag("set here", false)
        } else if m.knob_last.as_deref() == Some("speakers") {
            tag("knob on the unit", true)
        } else {
            Space::new().into()
        };
        let (label, unit) = model::speakers_label(desk);
        let known = m.level_origin != Origin::Unknown;
        let knob = canvas(Knob {
            db: known.then_some(m.level),
            big: true,
            muted: m.cut,
            label,
            unit,
            on_change: Box::new(|db| Message::Apply(Op::MonitorLevel { db })),
            on_step: Box::new(|by| Message::Apply(Op::MonitorStep { by })),
        })
        .width(Knob::<Message>::size(true))
        .height(Knob::<Message>::size(true));
        let num = |v: f32, kind: NumKind, text: fn(f32) -> String, f: fn(f32) -> Op| {
            canvas(Number {
                value: v,
                kind,
                text,
                unit: Some("dB"),
                faint: false,
                on_change: Box::new(move |v| Message::Apply(f(v))),
                on_edit: None,
            })
            .width(68)
            .height(28)
        };
        let by = |s: &'static str| container(theme::t(s).color(TX3)).padding([0, 6]);
        let dim_note = if m.talkback && !m.dim { "on by talkback" } else { "" };
        let toggles = column![
            row![
                toggle("Quieter", dim_note, m.dim_applied(), false, (!m.talkback).then_some(Message::Apply(Op::Dim { on: !m.dim }))),
                by("by"),
                num(m.dim_depth, NumKind::Range { min: -40.0, max: 0.0, step: 1.0 }, db_int, |db| Op::DimDepth { db }),
            ]
            .align_y(Alignment::Center),
            row![
                toggle("Second speakers", "", m.alt, false, Some(Message::Apply(Op::Alt { on: !m.alt }))),
                by("trim"),
                num(m.alt_trim, NumKind::Range { min: ALT_TRIM.0, max: ALT_TRIM.1, step: 0.1 }, db_tenth, |db| Op::AltTrim { db }),
            ]
            .align_y(Alignment::Center),
        ]
        .spacing(4);
        // Mute beside the knob, as in the Headphones block.
        let side = toggle("Mute speakers", "", m.cut, true, Some(Message::Apply(Op::Cut { on: !m.cut }))).height(34);
        column![
            Space::new().height(2),
            section_head("Speakers", right),
            row![knob, side].spacing(14).align_y(Alignment::Center),
            Space::new().height(8),
            toggles
        ]
        .into()
    }

    /// Speakers play has a block of its own: it acts on every output that
    /// plays Main mix, the headphones included, not on the speakers alone.
    fn listen<'a>(&'a self, p: &'a Profile, d: &'a DeviceStatus) -> Element<'a, Message> {
        let m = &d.desk.monitor;
        let desk = &d.desk;
        let mode = |l: Listen| {
            button(container(theme::t(l.label())).center_x(Length::Fill))
                .height(24)
                .width(Length::Fill)
                .padding([3, 4])
                .style(theme::seg(m.listen == l))
                .on_press(Message::Apply(Op::Listen { mode: l }))
        };
        let offered: Vec<Listen> =
            Listen::ALL.into_iter().filter(|l| *l == m.listen || self.offers(p, desk, &Op::Listen { mode: *l })).collect();
        // Two rows, the whole-image modes over the one-side ones.
        let line = |modes: &[Listen]| modes.iter().filter(|l| offered.contains(l)).fold(row![].spacing(2), |r, l| r.push(mode(*l)));
        let mut grid = column![line(&[Listen::Stereo, Listen::Mono, Listen::Difference])].spacing(2);
        if offered.iter().any(|l| matches!(l, Listen::Left | Listen::Right)) {
            grid = grid.push(line(&[Listen::Left, Listen::Right]));
        }
        let kbd = container(text("M").font(theme::MONO).size(12).color(TX3)).padding([0, 4]).style(|_| theme::framed(None, LINE2, 3.0));
        let outs = model::listen_outputs(p, desk);
        let note = if outs.is_empty() { "not played".to_string() } else { format!("in {}", outs.join(", ")) };
        let right = row![theme::t(note).color(TX3), kbd].spacing(8).align_y(Alignment::Center);
        column![Space::new().height(2), section_head("Main mix check", right.into()), container(grid).padding(2).style(|_| theme::well())]
            .into()
    }

    fn headphones<'a>(&'a self, _p: &'a Profile, d: &'a DeviceStatus) -> Element<'a, Message> {
        let m = &d.desk.monitor;
        let right: Element<'a, Message> = if m.phones_origin == Origin::App {
            tag("set here", false)
        } else if m.knob_last.as_deref() == Some("phones") {
            tag("knob on the unit", true)
        } else {
            Space::new().into()
        };
        let (label, unit, lines) = model::phones_label(&d.desk);
        let knob = canvas(Knob {
            db: model::phones_known(&d.desk).then_some(m.phones),
            big: false,
            muted: m.phones_mute,
            label,
            unit,
            on_change: Box::new(|db| Message::Apply(Op::PhonesLevel { db })),
            on_step: Box::new(|by| Message::Apply(Op::PhonesStep { by })),
        })
        .width(Knob::<Message>::size(false))
        .height(Knob::<Message>::size(false));
        let side = column![
            theme::t(lines[0]),
            theme::t(lines[1]).color(TX3),
            Space::new().height(6),
            toggle("Mute headphones", "", m.phones_mute, true, Some(Message::Apply(Op::PhonesMute { on: !m.phones_mute }))),
        ]
        .spacing(1)
        .width(Length::Fill);
        column![Space::new().height(4), section_head("Headphones", right), row![knob, side].spacing(14).align_y(Alignment::Center)].into()
    }

    fn talkback<'a>(&'a self, p: &'a Profile, d: &'a DeviceStatus) -> Element<'a, Message> {
        let m = &d.desk.monitor;
        let rate = d.clock.as_ref().map(|c| c.rate);
        let (note, why) = model::talk_note(p, &d.desk, d.talkback_dropped.as_deref(), rate);
        let src = model::talk_sources(p, &d.desk, rate)
            .into_iter()
            .find(|(_, k, _)| Some(k) == m.talkback_source.as_ref())
            .map(|(_, _, l)| l)
            .unwrap_or_else(|| "None".into());
        let talk =
            toggle("Talk", "", m.talkback, false, m.talkback_source.as_ref().map(|_| Message::Apply(Op::Talkback { on: !m.talkback })));
        let open = self.menu == Some(Menu::Talk);
        let sel = button(
            row![theme::t(src).wrapping(text::Wrapping::None), Space::new().width(Length::Fill), theme::icon(Icon::Chevron, TX2, 14.0)]
                .align_y(Alignment::Center),
        )
        .padding([5, 8])
        .width(112)
        .style(move |_, s| button::Style {
            background: Some(if open || matches!(s, button::Status::Hovered) { theme::CTL_H } else { CTL }.into()),
            text_color: TX,
            border: Border { radius: 5.0.into(), ..Border::default() },
            ..Default::default()
        })
        .on_press(Message::Menu(if open { None } else { Some(Menu::Talk) }));
        let sel = DropDown::new(sel, self.talk_menu(p, d), open).width(300).alignment(Drop::Top).on_dismiss(Message::Menu(None));
        column![
            Space::new().height(2),
            section_head("Talkback", Space::new().into()),
            row![container(talk).width(Length::Fill), container(theme::t("from").color(TX3)).padding([0, 8]), sel]
                .align_y(Alignment::Center),
            Space::new().height(6),
            theme::t(note).color(if why { WARN } else { TX2 }),
        ]
        .into()
    }
}

/// The surface menus are drawn on.
pub(super) fn menu_box<'a>(content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    container(content).padding(5).style(|_| theme::floating(MENU, 8.0)).into()
}
