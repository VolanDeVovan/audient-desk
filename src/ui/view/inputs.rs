//! The Inputs page (spec §8.4): names (they are the PipeWire node names
//! too), pairing, sum to mono, polarity, boost, meters, and who plays or
//! records through each input.

use iced::widget::{Space, button, canvas, column, container, row, scrollable, text, text_input};
use iced::{Alignment, Border, Element, Length};

use super::*;
use crate::profile::InputKind;
use crate::ui::controls::Bars;
use crate::ui::model::{InputLine, InputRow};
use crate::ui::theme::{LINE2, OK, WELL};

/// Between the last toggle column and Apps.
const GAP: f32 = 16.0;

/// Column widths: input, name, level, type, sum, polarity, boost.
struct Cols {
    input: f32,
    name: f32,
    level: f32,
    kind: f32,
    sum: f32,
    polarity: f32,
    boost: f32,
    apps: bool,
}

impl Cols {
    fn new(narrow: bool) -> Cols {
        if narrow {
            Cols { input: 96.0, name: 132.0, level: 0.0, kind: 172.0, sum: 52.0, polarity: 52.0, boost: 64.0, apps: false }
        } else {
            Cols { input: 104.0, name: 144.0, level: 100.0, kind: 180.0, sum: 96.0, polarity: 72.0, boost: 76.0, apps: true }
        }
    }
}

fn dash<'a>() -> Element<'a, Message> {
    theme::t("—").color(TX3).into()
}

/// The toggles of a column share a width, so a column of them lines up.
fn small<'a>(label: &'a str, on: bool, msg: Message, width: impl Into<Length>) -> Element<'a, Message> {
    button(container(theme::t(label).font(UI6).wrapping(text::Wrapping::None)).center_x(Length::Fill))
        .width(width)
        .padding([3, 6])
        .style(theme::small_toggle(on))
        .on_press(msg)
        .into()
}

/// A column of toggles: the header, the toggles and the dashes centred on
/// one axis, whatever their widths.
fn centred<'a>(e: impl Into<Element<'a, Message>>, w: f32) -> Element<'a, Message> {
    container(e).width(w).center_x(w).into()
}

impl App {
    pub(super) fn inputs_page<'a>(&'a self, p: &'a Profile, d: &'a DeviceStatus) -> Element<'a, Message> {
        let c = Cols::new(self.narrow());
        let rate = d.clock.as_ref().map(|c| c.rate);
        let signal = d.clock.as_ref().filter(|c| c.optical_valid).map(|c| c.optical_rate);
        // Column heads: small capitals on a band, so they never read as a row.
        let cap = |s: &str| theme::t(s.to_uppercase()).size(11).font(UI6).color(TX3);
        let head =
            |s: &'a str, w: f32| -> Element<'a, Message> { if w > 0.0 { container(cap(s)).width(w).into() } else { Space::new().into() } };
        let head_c = |s: &'a str, w: f32| -> Element<'a, Message> { centred(cap(s), w) };
        let mut header = row![
            head("Input", c.input),
            head("Name · PipeWire node", c.name + 16.0),
            head("Level", c.level),
            head("Type", c.kind),
            head_c(if self.narrow() { "Mono" } else { "Sum to mono" }, c.sum),
            head_c(if self.narrow() { "Pol." } else { "Polarity" }, c.polarity),
            head_c("Boost", c.boost),
            Space::new().width(GAP),
        ];
        if c.apps {
            header = header.push(cap("Apps"));
        }
        let band = container(header.align_y(Alignment::Center))
            .padding([0, 14])
            .height(34)
            .center_y(34)
            .width(Length::Fill)
            .style(|_| theme::fill(theme::PANEL, 0.0));
        let mut page = column![band, theme::hline(LINE)];
        for g in model::input_groups(p, &d.desk, rate, signal) {
            // A group's title stands above its rows: bigger, brighter, with
            // room above; its note stays quiet.
            let mut title = row![theme::t(g.title).size(15).font(UI6).color(TX)].spacing(10).align_y(Alignment::End);
            if !g.note.is_empty() {
                title = title.push(theme::t(g.note).color(TX3));
            }
            page = page.push(container(title).padding(iced::Padding { top: 22.0, right: 14.0, bottom: 10.0, left: 14.0 }));
            for line in g.lines {
                page = page.push(theme::hline(LINE));
                match line {
                    InputLine::Row(r) => {
                        let boost_on = r.boost.as_ref().is_some_and(|b| b.1);
                        page = page.push(self.input_row(d, r, &c));
                        if boost_on {
                            page = page.push(
                                container(
                                    row![
                                        container(Space::new()).width(7).height(7).style(|_| theme::fill(WARN, 3.5)),
                                        theme::t(model::BOOST_NOTE).color(TX2),
                                    ]
                                    .spacing(8)
                                    .align_y(Alignment::Center),
                                )
                                .padding(iced::Padding {
                                    top: 0.0,
                                    right: 14.0,
                                    bottom: 8.0,
                                    left: 14.0 + c.input,
                                }),
                            );
                        }
                    }
                    InputLine::Gone { label, why } => {
                        page = page.push(
                            container(
                                row![container(theme::t(label).color(TX2)).width(c.input), theme::t(why).color(TX2)]
                                    .align_y(Alignment::Center),
                            )
                            .padding([0, 14])
                            .height(38)
                            .center_y(38),
                        );
                    }
                }
            }
            page = page.push(theme::hline(LINE));
        }
        scrollable(page).height(Length::Fill).width(Length::Fill).into()
    }

    fn input_row<'a>(&'a self, d: &'a DeviceStatus, r: InputRow, c: &Cols) -> Element<'a, Message> {
        let field = Field::Rename { key: r.key.clone(), pair: r.is_pair };
        let typed = self.typing.as_ref().filter(|(f, _)| *f == field).map(|(_, t)| t.clone());
        let name = text_input("", typed.as_deref().unwrap_or(&r.name))
            .on_input({
                let f = field.clone();
                move |v| Message::Field(FieldMsg::Type(f.clone(), v))
            })
            .on_submit(Message::Field(FieldMsg::Done))
            .size(13)
            .padding([4, 8])
            .width(c.name)
            .style(|_, s| text_input::Style {
                background: WELL.into(),
                border: Border {
                    color: if matches!(s, text_input::Status::Focused { .. }) { LINE2 } else { LINE },
                    width: 1.0,
                    radius: 5.0.into(),
                },
                icon: TX3,
                placeholder: TX3,
                value: TX,
                selection: theme::alpha(theme::MIX[1], 0.4),
            });
        let levels: Vec<f32> = r.rows.iter().map(|k| self.bar(false, *k).level).collect();
        let n = levels.len();
        let meter: Element<'a, Message> = if c.level > 0.0 {
            container(canvas(Bars { levels, thick: 3.0 }).width(84).height(Bars::height(n, 3.0))).width(c.level).into()
        } else {
            Space::new().into()
        };
        let kind: Element<'a, Message> = match (&r.pair, r.kind) {
            (Some((pair, linked)), InputKind::Analogue | InputKind::Digital) => {
                let seg = |label: &'static str, on: bool, stereo: bool| {
                    button(theme::t(label))
                        .padding([3, 8])
                        .style(theme::seg(on))
                        .on_press(Message::Apply(Op::Stereo { pair: pair.clone(), on: stereo }))
                };
                container(row![seg("1 channel", !linked, false), seg("Stereo pair", *linked, true)].spacing(2))
                    .padding(2)
                    .style(|_| theme::framed(None, LINE2, 6.0))
                    .into()
            }
            // Under the switch's labels: its frame and a segment's padding.
            (Some((_, true)), _) => container(theme::t("Stereo pair")).padding([0, 10]).into(),
            _ => container(theme::t("1 channel")).padding([0, 10]).into(),
        };
        let sum: Element<'a, Message> = match r.sum {
            Some(on) => small(if on { "On" } else { "Off" }, on, Message::Apply(Op::SumToMono { pair: r.key.clone(), on: !on }), 40),
            None => dash(),
        };
        let pol: Element<'a, Message> = match &r.polarity {
            Some((input, on)) => small("ø", *on, Message::Apply(Op::Polarity { input: input.clone(), on: !on }), 40),
            None => dash(),
        };
        let boost: Element<'a, Message> = match &r.boost {
            Some((input, on)) => small("+10 dB", *on, Message::Apply(Op::Boost { input: input.clone(), on: !on }), Length::Shrink),
            None => dash(),
        };
        let mut line = row![
            container(theme::t(r.hw.clone()).color(TX2)).width(c.input),
            container(name).width(c.name + 16.0),
            meter,
            container(kind).width(c.kind),
            centred(sum, c.sum),
            centred(pol, c.polarity),
            centred(boost, c.boost),
            Space::new().width(GAP),
        ]
        .align_y(Alignment::Center);
        if c.apps {
            let who = model::apps(d.pipewire.as_ref(), &r.key).unwrap_or_else(|| "—".into());
            let playing = who != "—";
            let mark: Element<'a, Message> = match (playing, r.kind) {
                (false, _) => Space::new().into(),
                (true, InputKind::Daw) => text("▶").size(10).color(OK).into(),
                (true, _) => container(Space::new()).width(7).height(7).style(|_| theme::fill(theme::CLIP, 3.5)).into(),
            };
            line = line.push(row![mark, theme::t(who).color(TX2).wrapping(text::Wrapping::None)].spacing(6).align_y(Alignment::Center));
        }
        container(line).padding([0, 14]).height(38).center_y(38).clip(true).into()
    }
}
