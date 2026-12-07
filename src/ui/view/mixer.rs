//! The Mixer page (spec §8.2): the mix tabs, the strips of the edited mix
//! with its one master, and the Matrix.

use super::*;
use crate::desk::SEND_MAX_DB;
use crate::desk::fmt;
use crate::desk::is_off;
use crate::ui::controls::{Bars, Fader, Minis, Pan};
use crate::ui::model::{Group, Master, OutIcon, Strip};
use crate::ui::theme::{DARK, LINE2, MONO, MUTE, SOLO, STRIP, UI7, WELL, mix_color};
use iced::border::Radius;
use iced::widget::{Space, button, canvas, column, container, keyed_column, row, text, text_input};
use iced::{Alignment, Border, Color, Element, Length};
use std::hash::{Hash, Hasher};

/// Strip spacing: between groups and before the master, wide and narrow.
pub(super) fn gaps(narrow: bool) -> (f32, f32) {
    if narrow { (8.0, 18.0) } else { (10.0, 26.0) }
}

pub(super) fn caption<'a>(s: impl text::IntoFragment<'a>) -> Element<'a, Message> {
    container(theme::t(s).color(TX2)).height(24).center_y(24).into()
}

/// A hash for `keyed_column`: a strip keeps its canvas state while it is
/// the same input in the same mix, and gets fresh state otherwise.
pub(super) fn key_of(parts: impl Hash) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    parts.hash(&mut h);
    h.finish()
}

/// One child under a key.
pub(super) fn keyed<'a>(key: u64, e: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    keyed_column([(key, e.into())]).width(Length::Fill).height(Length::Fill).into()
}

/// The field a value is typed in, in place of what shows it.
pub(super) fn edit_field<'a>(f: Field, t: &str) -> iced::widget::TextInput<'a, Message> {
    text_input("", t)
        .id(EDIT_FIELD)
        .on_input(move |v| Message::Field(FieldMsg::Type(f.clone(), v)))
        .on_submit(Message::Field(FieldMsg::Done))
        .font(MONO)
        .size(13)
        .padding([3, 6])
        .align_x(Alignment::Center)
}

/// A level in a well, a click types it.
pub(super) fn value_box<'a>(app: &'a App, f: Field, db: f32, faint: bool) -> Element<'a, Message> {
    if let Some((g, t)) = &app.typing
        && *g == f
    {
        return edit_field(f, t).width(Length::Fill).into();
    }
    let c = if faint || is_off(db) { TX3 } else { TX };
    button(container(theme::mono(fmt::level(db)).color(c)).center_x(Length::Fill))
        .padding([3, 4])
        .height(26)
        .width(Length::Fill)
        .style(|_, _| button::Style {
            background: Some(WELL.into()),
            border: Border { color: LINE, width: 1.0, radius: 4.0.into() },
            text_color: TX,
            ..Default::default()
        })
        .on_press(Message::Field(FieldMsg::Type(f, fmt::edit(db))))
        .into()
}

pub(super) fn out_icon(i: OutIcon) -> Icon {
    match i {
        OutIcon::Phones => Icon::Phones,
        OutIcon::Speakers => Icon::Speaker,
        OutIcon::Second => Icon::Speaker2,
        OutIcon::Computer => Icon::Computer,
    }
}

pub(super) const OUT_ICONS: [OutIcon; 4] = [OutIcon::Phones, OutIcon::Speakers, OutIcon::Second, OutIcon::Computer];

/// The four outputs a mix can go to; those that play it are lit.
pub(super) fn tally<'a>(plays: [bool; 4], color: Color, size: f32) -> Element<'a, Message> {
    let mut r = row![].spacing(2);
    for (k, i) in OUT_ICONS.iter().enumerate() {
        let on = plays[k];
        r = r.push(
            container(theme::icon(out_icon(*i), if on { DARK } else { TX3 }, size - 8.0))
                .center(size)
                .style(move |_| if on { theme::fill(color, 4.0) } else { iced::widget::container::Style::default() }),
        );
    }
    r.into()
}

pub(super) fn lit(on: bool, c: Color, fg: Color) -> Option<(Color, Color)> {
    on.then_some((c, fg))
}

impl App {
    /// Keys reach the mixer: no sheet over it, no field typed in.
    pub(super) fn keys_to_mixer(&self) -> bool {
        !self.covered() && self.typing.is_none()
    }

    pub(super) fn mixer<'a>(&'a self, p: &'a Profile, d: &'a DeviceStatus) -> Element<'a, Message> {
        let k = self.editing;
        let color = mix_color(k);
        let line = container(Space::new()).height(2).width(Length::Fill).style(move |_| theme::fill(color, 0.0));
        let mut page = column![self.mix_bar(p, d), line];
        let m = model::master(p, &d.desk, k);
        if m.empty {
            let main = d.desk.mixes.iter().enumerate().find(|(i, _)| d.desk.is_main(p, *i)).map(|(_, m)| m.key.clone());
            let copy = main
                .map(|from| Op::CopyMix { from, to: d.desk.mixes[k].key.clone() })
                .filter(|op| self.offers(p, &d.desk, op))
                .map(Message::Apply);
            page = page.push(
                container(
                    row![
                        theme::t(format!("{} is empty: no input is sent to it.", m.name)).color(TX2),
                        button(theme::t("Copy from Main mix")).padding([3, 10]).style(theme::btn).on_press_maybe(copy),
                    ]
                    .spacing(12)
                    .align_y(Alignment::Center),
                )
                .height(34)
                .center_y(34),
            );
        }
        let body: Element<'a, Message> = if self.matrix { self.matrix_view(p, d) } else { self.strips(p, d, m) };
        container(page.push(body))
            .padding(iced::Padding { top: 8.0, right: 10.0, bottom: 10.0, left: 10.0 })
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }

    pub(super) fn mix_bar<'a>(&'a self, p: &'a Profile, d: &'a DeviceStatus) -> Element<'a, Message> {
        let mut tabs = row![].spacing(4).align_y(Alignment::End);
        for (k, t) in model::mix_tabs(p, &d.desk).into_iter().enumerate() {
            let on = k == self.editing;
            let c = mix_color(k);
            let levels = self.bus_bars(p, k).iter().map(|b| b.level).collect::<Vec<_>>();
            let note_c = if t.quiet { TX3 } else { TX2 };
            let body = row![
                theme::badge(t.letter, k, 22.0),
                column![
                    theme::t(t.name).font(UI6).wrapping(text::Wrapping::None),
                    theme::t(t.note).color(note_c).wrapping(text::Wrapping::None)
                ]
                .width(Length::Fill)
                .clip(true),
                canvas(Bars { levels, thick: 3.0 }).width(if self.narrow() { 26 } else { 38 }).height(Bars::height(2, 3.0)),
            ]
            .spacing(9)
            .align_y(Alignment::Center);
            tabs = tabs.push(
                button(body)
                    .padding([0, 10])
                    .height(46)
                    .width(Length::Fill)
                    .style(move |_, s| {
                        let hover = matches!(s, button::Status::Hovered | button::Status::Pressed);
                        let bg = if on {
                            theme::mix(c, STRIP, 0.15)
                        } else if hover {
                            theme::RAISED
                        } else {
                            STRIP
                        };
                        button::Style {
                            background: Some(bg.into()),
                            text_color: TX,
                            border: Border {
                                color: if on { c } else { LINE },
                                width: 1.0,
                                radius: Radius { top_left: 5.0, top_right: 5.0, bottom_right: 0.0, bottom_left: 0.0 },
                            },
                            ..Default::default()
                        }
                    })
                    .on_press(Message::Edit(k)),
            );
        }
        // A tab is about 210 px wide (155 at 900 px); the bar keeps the rest.
        let tabs = container(tabs.width(Length::Fill)).width(if self.narrow() { 470.0 } else { 640.0 });
        let seg =
            |label: &'static str, on: bool, m: Message| button(theme::t(label).font(UI5)).padding([3, 8]).style(theme::seg(on)).on_press(m);
        let view = container(
            row![seg("Strips", !self.matrix, Message::Matrix(false)), seg("Matrix", self.matrix, Message::Matrix(true))].spacing(2),
        )
        .padding(2)
        .style(|_| theme::well());
        row![tabs, Space::new().width(Length::Fill), column![view, Space::new().height(8)]].align_y(Alignment::End).into()
    }

    pub(super) fn strips<'a>(&'a self, p: &'a Profile, d: &'a DeviceStatus, m: Master) -> Element<'a, Message> {
        let narrow = self.narrow();
        let (gap, before_master) = gaps(narrow);
        let rate = d.clock.as_ref().map(|c| c.rate);
        let groups = model::groups(p, &d.desk, rate, narrow);
        let mut r = row![].height(Length::Fill);
        for (gi, g) in groups.iter().enumerate() {
            if gi > 0 {
                r = r.push(Space::new().width(gap));
            }
            if self.folded(g.kind) {
                r = r.push(self.folded_group(g, narrow));
            } else {
                let n = g.strips.len() as u16;
                r = r.push(self.group(p, d, g).width(Length::FillPortion(n)));
            }
        }
        r = r.push(Space::new().width(before_master));
        r = r.push(self.master_strip(p, d, m));
        container(r).padding(iced::Padding { top: 6.0, ..Default::default() }).height(Length::Fill).into()
    }

    pub(super) fn group<'a>(&'a self, p: &'a Profile, d: &'a DeviceStatus, g: &Group) -> iced::widget::Column<'a, Message> {
        let cap: Element<'a, Message> = match g.kind {
            GroupKind::Mics => caption(g.kind.caption()),
            kind => button(row![theme::t("‹").color(TX3), theme::t(kind.caption()).color(TX2)].spacing(6))
                .padding([3, 0])
                .height(24)
                .style(theme::ghost(TX2, 3.0))
                .on_press(Message::Fold(kind))
                .into(),
        };
        let n = g.strips.len();
        let mut strips = row![].spacing(1).height(Length::Fill);
        for (i, s) in g.strips.iter().enumerate() {
            let r = Radius {
                top_left: if i == 0 { 5.0 } else { 0.0 },
                bottom_left: if i == 0 { 5.0 } else { 0.0 },
                top_right: if i + 1 == n { 5.0 } else { 0.0 },
                bottom_right: if i + 1 == n { 5.0 } else { 0.0 },
            };
            strips = strips.push(self.strip(p, d, s, r));
        }
        column![cap, strips]
    }

    pub(super) fn strip<'a>(&'a self, p: &'a Profile, d: &'a DeviceStatus, s: &Strip, radius: Radius) -> Element<'a, Message> {
        let desk = &d.desk;
        let k = self.editing;
        let Some(i) = desk.input_idx(&s.input) else { return Space::new().into() };
        let st = &desk.inputs[i];
        let send = st.sends[k];
        let mix = desk.mixes[k].key.clone();
        let color = mix_color(k);
        let off = !send.sounds() || st.mute;
        let input = s.input.clone();

        let name = column![
            theme::t(s.name.clone()).font(UI6).color(if off { TX2 } else { TX }).wrapping(text::Wrapping::None),
            theme::t(s.sub.clone()).color(TX3).wrapping(text::Wrapping::None),
        ];
        let (pan_input, pan_mix) = (input.clone(), mix.clone());
        let pan = row![
            canvas(Pan {
                pan: send.pan,
                on_change: Box::new(move |pan| Message::Apply(Op::SendPan { input: pan_input.clone(), mix: pan_mix.clone(), pan })),
            })
            .width(Length::Fill)
            .height(14),
            container(theme::mono(fmt::pan(send.pan)).color(TX2)).width(30).align_x(Alignment::End),
        ]
        .spacing(4)
        .align_y(Alignment::Center);
        let mute = button(container(theme::icon(Icon::Mute, if st.mute { Color::WHITE } else { TX2 }, 16.0)).center(Length::Fill))
            .width(36)
            .height(24)
            .padding(0)
            .style(theme::key(lit(st.mute, MUTE, Color::WHITE), true))
            .on_press(Message::Apply(Op::Mute { input: input.clone(), on: !st.mute }));
        let mut keys = row![mute].spacing(6);
        // Solo works on Main mix only, so it is only there (spec §8.2).
        if desk.is_main(p, k) && self.offers(p, desk, &Op::Solo { input: input.clone(), on: !st.solo }) {
            keys = keys.push(
                button(container(theme::t("S").font(UI7)).center(Length::Fill))
                    .width(36)
                    .height(24)
                    .padding(0)
                    .style(theme::key(lit(st.solo, SOLO, DARK), true))
                    .on_press(Message::Solo(input.clone(), st.solo)),
            );
        }
        let bars: Vec<Bar> = s.rows.iter().map(|r| self.bar(false, *r)).collect();
        let (fin, fmix) = (input.clone(), mix.clone());
        let level = if send.on { send.level } else { OFF_DB };
        let fader = canvas(Fader {
            db: Some(level),
            max: SEND_MAX_DB,
            color,
            off,
            muted: st.mute,
            bars,
            bar_w: 6.0,
            on_change: Box::new(move |db| Message::Apply(Op::SendLevel { input: fin.clone(), mix: fmix.clone(), db })),
            on_clip: Some(Message::ClearClips),
            keys: self.keys_to_mixer(),
        })
        .width(Length::Fill)
        .height(Length::Fill);
        let value = value_box(self, Field::Send { input: input.clone(), mix: k }, level, off);
        let mut letters = row![].spacing(3);
        for j in 0..model::mixes(p) {
            let heard = desk.audible(p, &input, j);
            let c = mix_color(j);
            let cur = j == k;
            letters = letters.push(
                button(container(text(model::mix_letter(p, j).to_string()).size(12).font(UI7)).center(Length::Fill))
                    .width(18)
                    .height(18)
                    .padding(0)
                    .style(move |_, _| button::Style {
                        background: heard.then_some(c.into()),
                        text_color: if heard { DARK } else { TX3 },
                        border: Border {
                            color: if cur { if heard { TX } else { c } } else { LINE2 },
                            width: if cur || !heard { 1.0 } else { 0.0 },
                            radius: 3.0.into(),
                        },
                        ..Default::default()
                    })
                    .on_press(Message::Edit(j)),
            );
        }
        let body = column![
            container(name).padding([4, 7]).height(44).width(Length::Fill).clip(true),
            container(pan).padding([0, 7]).height(30).center_y(30),
            container(keys).height(28).center_x(Length::Fill),
            container(fader).padding([4, 4]).height(Length::Fill),
            container(value).padding([0, 7]),
            container(letters).padding(iced::Padding { top: 6.0, bottom: 8.0, ..Default::default() }).center_x(Length::Fill),
        ];
        container(keyed(key_of((&s.input, k)), body))
            .width(Length::Fill)
            .height(Length::Fill)
            .style(move |_| iced::widget::container::Style { border: Border { radius, ..Border::default() }, ..theme::fill(STRIP, 0.0) })
            .into()
    }

    /// A group folded into a narrow column with mini meters.
    pub(super) fn folded_group<'a>(&'a self, g: &Group, narrow: bool) -> Element<'a, Message> {
        let w = if narrow { 30.0 } else { 34.0 };
        let levels: Vec<f32> = g.strips.iter().flat_map(|s| s.rows.iter().map(|r| self.bar(false, *r).level)).collect();
        let lit = levels.iter().any(|l| *l > -66.0);
        // Canvas text cannot turn, so the label stands letter by letter.
        let mut label = column![].align_x(Alignment::Center);
        for ch in g.kind.folded().chars() {
            let ch = if ch == ' ' { '\u{00a0}' } else { ch };
            label = label.push(text(ch.to_string()).size(12).line_height(text::LineHeight::Absolute(13.0.into())).color(TX2));
        }
        let body = column![
            button(container(theme::icon(Icon::ChevronRight, TX2, 14.0)).center(Length::Fill))
                .width(Length::Fill)
                .height(28)
                .padding(0)
                .style(theme::ghost(TX2, 4.0))
                .on_press(Message::Fold(g.kind)),
            container(label).center_x(Length::Fill),
            container(canvas(Minis { levels }).width(Length::Fill).height(Length::Fill)).padding([10, 4]).height(Length::Fill),
            container(theme::led(if lit { theme::Led::On } else { theme::Led::Off })).center_x(Length::Fill).height(22),
        ]
        .spacing(4);
        column![Space::new().height(24), container(body).width(w).height(Length::Fill).style(|_| theme::fill(STRIP, 5.0))].width(w).into()
    }

    pub(super) fn master_strip<'a>(&'a self, p: &'a Profile, d: &'a DeviceStatus, m: Master) -> Element<'a, Message> {
        let k = self.editing;
        let c = mix_color(k);
        let w = if self.narrow() { 104.0 } else { 118.0 };
        let key = d.desk.mixes[k].key.clone();
        let head = container(column![theme::t(m.name.clone()).font(UI6), theme::t(m.sub).color(TX2)])
            .padding([4, 7])
            .height(44)
            .width(Length::Fill)
            .style(move |_| iced::widget::container::Style {
                border: Border {
                    radius: Radius { top_left: 4.0, top_right: 4.0, bottom_right: 0.0, bottom_left: 0.0 },
                    ..Border::default()
                },
                ..theme::fill(theme::mix(c, STRIP, 0.17), 0.0)
            });
        let mut body = column![head, container(tally(m.plays, c, 24.0)).padding([4, 4]).center_x(Length::Fill)];
        let solo_op = |on: bool| Op::MixSolo { mix: (!on).then(|| key.clone()) };
        if let Some(on) = m.solo
            && self.offers(p, &d.desk, &solo_op(on))
        {
            body = body.push(
                container(
                    button(container(theme::t("Solo").font(UI6)).center(Length::Fill))
                        .width(Length::Fill)
                        .height(24)
                        .padding(0)
                        .style(theme::key(lit(on, SOLO, DARK), true))
                        .on_press(Message::Apply(solo_op(on))),
                )
                .padding([2, 7]),
            );
        }
        let mkey = key.clone();
        let fader = canvas(Fader {
            db: m.db,
            max: 0.0,
            color: c,
            off: m.db.is_some_and(is_off),
            muted: false,
            bars: self.bus_bars(p, k),
            bar_w: 8.0,
            on_change: Box::new(move |db| Message::Apply(Op::Master { mix: mkey.clone(), db })),
            on_clip: Some(Message::ClearClips),
            keys: self.keys_to_mixer(),
        })
        .width(Length::Fill)
        .height(Length::Fill);
        body = body.push(container(keyed(key_of(("master", k)), fader)).padding([4, 4]).height(Length::Fill));
        body = body.push(match m.db {
            Some(db) => container(value_box(self, Field::Master(k), db, false)).padding(iced::Padding {
                top: 0.0,
                right: 7.0,
                bottom: 10.0,
                left: 7.0,
            }),
            None => container(
                column![theme::t("Volume knobs").color(TX2), theme::t("set its level").color(TX2)].spacing(8).align_x(Alignment::Center),
            )
            .padding(iced::Padding { top: 0.0, right: 4.0, bottom: 10.0, left: 4.0 })
            .center_x(Length::Fill),
        });
        column![
            caption("Mix output"),
            container(body).width(w).height(Length::Fill).style(move |_| iced::widget::container::Style {
                border: Border { color: c, width: 1.0, radius: 5.0.into() },
                ..theme::fill(STRIP, 5.0)
            }),
        ]
        .width(w)
        .into()
    }
}
