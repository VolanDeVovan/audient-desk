//! The first run: four steps that take the whole window (spec §8.8).

use super::mixer::out_icon;
use super::sheets::*;
use super::*;
use crate::desk::firstrun::{self, HearSelf};
use crate::desk::fmt;
use crate::profile::{InputKind, OutKind};
use crate::ui::model::OutIcon;
use crate::ui::state::WizardMic;
use crate::ui::theme::{CTL_H, DARK, LINE2, RAISED, WELL};
use iced::widget::{Space, button, column, container, row, scrollable, text, text_input};
use iced::{Alignment, Border, Element, Length};

impl App {
    pub(super) fn first_run<'a>(&'a self, p: &'a Profile, d: &'a DeviceStatus, w: &'a Wizard) -> Element<'a, Message> {
        let top = container(
            row![
                theme::logo(18.0),
                theme::t(format!("Set up {}", d.name)).font(UI6),
                Space::new().width(Length::Fill),
                theme::t(format!("Step {} of 4", w.step)).color(TX2)
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        )
        .padding([0, 16])
        .height(40)
        .center_y(40)
        .style(|_| theme::fill(PANEL, 0.0));
        let content: Element<'a, Message> = match w.step {
            1 => self.fr_found(p, d),
            2 => fr_connected(p, w),
            3 => fr_hear(p, w),
            _ => fr_summary(p, w),
        };
        let last = w.step >= 4;
        let next = if last { Message::Wizard(WizardMsg::Write) } else { Message::Wizard(WizardMsg::Step(w.step + 1)) };
        let mut buttons = row![].spacing(8);
        if w.step > 1 {
            buttons = buttons.push(secondary("Back", Some(Message::Wizard(WizardMsg::Step(w.step - 1)))));
        }
        buttons = buttons.push(primary(if last { "Write and open the mixer" } else { "Continue" }, Some(next)));
        let foot_note = if last {
            "Volume, Mute speakers and Quieter stay as they are on the unit."
        } else {
            "Nothing is written to the interface until you finish."
        };
        let footer = container(row![theme::t(foot_note).color(TX2), Space::new().width(Length::Fill), buttons].align_y(Alignment::Center))
            .padding([0, 16])
            .height(54)
            .center_y(54)
            .style(|_| theme::fill(PANEL, 0.0));
        let main = row![
            container(fr_steps(d, w)).width(248).height(Length::Fill).padding([26, 16]).style(|_| theme::fill(PANEL, 0.0)),
            theme::vline(LINE, 2000.0),
            scrollable(container(content).padding([26, 32]).width(Length::Fill)).height(Length::Fill),
        ]
        .height(Length::Fill);
        container(column![top, theme::hline(LINE), main, theme::hline(LINE), footer])
            .width(Length::Fill)
            .height(Length::Fill)
            .style(|_| theme::fill(BG, 0.0))
            .into()
    }

    fn fr_found<'a>(&'a self, p: &'a Profile, d: &'a DeviceStatus) -> Element<'a, Message> {
        let clock = d.clock.as_ref().map(|c| format!("{} · {}", fmt::khz(c.rate), c.in_use.label())).unwrap_or_else(|| "—".into());
        let verified = row![theme::led(theme::Led::On), theme::t(format!("Verified on {}", p.file.device.name))];
        column![
            h1(format!("{} is connected", d.name)),
            body("The interface keeps playing the way it does now while you set it up."),
            Space::new().height(18),
            table_row(theme::t("Model").color(TX2), theme::t(p.file.device.app_name.clone())),
            table_row(theme::t("Clock").color(TX2), theme::t(clock)),
            table_row(theme::t("Hardware profile").color(TX2), verified.spacing(7).align_y(Alignment::Center)),
            table_row(theme::t("Saved setup").color(TX2), theme::t("None yet for this interface")),
        ]
        .spacing(4)
        .into()
    }
}

fn h1<'a>(s: impl text::IntoFragment<'a>) -> Element<'a, Message> {
    text(s).size(20).line_height(text::LineHeight::Absolute(28.0.into())).font(UI6).color(TX).into()
}

fn table_row<'a>(k: impl Into<Element<'a, Message>>, v: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    column![container(row![container(k).width(138), v.into()].align_y(Alignment::Center)).height(35).center_y(35), theme::hline(LINE)]
        .into()
}

/// The steps down the left side, with what each one settled.
fn fr_steps<'a>(d: &'a DeviceStatus, w: &'a Wizard) -> Element<'a, Message> {
    let c = w.connected();
    let mut outs = Vec::new();
    for (on, name) in [(c.speakers, "Speakers"), (c.second_speakers, "Second speakers"), (c.headphones, "Headphones")] {
        if on {
            outs.push(name);
        }
    }
    let mut connected = vec![outs.join(", ")];
    for (key, name) in &c.mics {
        let label = w.mics.iter().position(|m| m.key == *key).map(|i| format!("Mic {}", i + 1)).unwrap_or_default();
        connected.push(format!("{label} as “{name}”"));
    }
    let steps: [(&str, Vec<String>); 4] = [
        ("Interface found", vec![d.name.clone()]),
        ("What is connected", connected),
        ("Hearing yourself", vec![hear_title(w.hear()).to_string()]),
        ("Done", vec![]),
    ];
    let mut col = column![].spacing(14);
    for (i, (label, sub)) in steps.into_iter().enumerate() {
        let n = i as u8 + 1;
        let (done, cur) = (n < w.step, n == w.step);
        let dot: Element<'a, Message> = if done {
            container(theme::icon(Icon::Check, TX, 13.0)).center(22).style(|_| theme::fill(CTL_H, 11.0)).into()
        } else if cur {
            container(theme::t(n.to_string()).font(UI6).color(DARK)).center(22).style(|_| theme::fill(TX, 11.0)).into()
        } else {
            container(theme::t(n.to_string()).color(TX3)).center(22).style(|_| theme::framed(None, LINE2, 11.0)).into()
        };
        let mut text_col =
            column![theme::t(label).font(if done || cur { UI6 } else { theme::UI }).color(if done || cur { TX } else { TX3 })];
        if done {
            for s in sub {
                text_col = text_col.push(theme::t(s).color(TX2));
            }
        }
        col = col.push(row![dot, text_col].spacing(10));
    }
    col.into()
}

fn hear_title(h: HearSelf) -> &'static str {
    match h {
        HearSelf::OwnMix => "Own mix in headphones",
        HearSelf::MicEverywhere => "Mic everywhere",
        HearSelf::OnlyComputer => "Only the computer",
    }
}

fn hear_line(h: HearSelf) -> &'static str {
    match h {
        HearSelf::OwnMix => "The mic stays out of the speakers.",
        HearSelf::MicEverywhere => "The mic also plays through the speakers.",
        HearSelf::OnlyComputer => "The mic is removed from Main mix. Apps still record it.",
    }
}

/// A box to tick.
fn check<'a>(on: bool, msg: Message) -> Element<'a, Message> {
    button(container(if on { theme::icon(Icon::Check, DARK, 13.0) } else { Space::new().into() }).center(18))
        .width(18)
        .height(18)
        .padding(0)
        .style(move |_, _| button::Style {
            background: on.then_some(theme::MIX[0].into()),
            border: Border { color: if on { theme::MIX[0] } else { theme::TX3 }, width: 1.5, radius: 4.0.into() },
            ..Default::default()
        })
        .on_press(msg)
        .into()
}

fn fr_connected<'a>(p: &'a Profile, w: &'a Wizard) -> Element<'a, Message> {
    let line = |on: bool, msg: Message, i: Icon, label: String, middle: Element<'a, Message>, hw: String| -> Element<'a, Message> {
        column![
            container(
                row![
                    check(on, msg),
                    theme::icon(i, TX2, 17.0),
                    container(theme::t(label).font(if on { UI6 } else { theme::UI }).color(if on { TX } else { TX2 })).width(150),
                    middle,
                    Space::new().width(Length::Fill),
                    theme::t(hw).color(TX2),
                ]
                .spacing(12)
                .align_y(Alignment::Center)
            )
            .height(39)
            .center_y(39),
            theme::hline(LINE),
        ]
        .into()
    };
    let hw = |key: &str| p.output(key).map(|o| o.hw_name.clone()).unwrap_or_default();
    let mut c = column![
        h1("What is plugged in?"),
        body("Only what you tick shows up in the mixer. You can change it later in Device."),
        Space::new().height(14),
    ];
    let phones = p.file.outputs.iter().find(|o| o.kind == OutKind::Phones).map(|o| o.key.clone());
    c = c.push(line(
        w.speakers,
        Message::Wizard(WizardMsg::Speakers(!w.speakers)),
        Icon::Speaker,
        "Speakers".into(),
        Space::new().into(),
        hw("speakers"),
    ));
    if p.output("alt").is_some() {
        c = c.push(line(
            w.second_speakers,
            Message::Wizard(WizardMsg::SecondSpeakers(!w.second_speakers)),
            Icon::Speaker2,
            "Second speakers".into(),
            Space::new().into(),
            hw("alt"),
        ));
    }
    if let Some(k) = phones {
        c = c.push(line(
            w.headphones,
            Message::Wizard(WizardMsg::Headphones(!w.headphones)),
            Icon::Phones,
            "Headphones".into(),
            Space::new().into(),
            hw(&k),
        ));
    }
    let defs: Vec<_> = p.file.inputs.iter().filter(|i| i.kind == InputKind::Analogue).collect();
    for (k, WizardMic { connected: on, name, .. }) in w.mics.iter().enumerate() {
        let def = defs.get(k);
        let label = def.map(|i| i.label.clone()).unwrap_or_default();
        let field = text_input(&label, if *on { name } else { "" })
            .on_input(move |t| Message::Wizard(WizardMsg::MicName(k, t)))
            .size(13)
            .padding([4, 8])
            .width(128)
            .style(|_, _| text_input::Style {
                background: WELL.into(),
                border: Border { color: LINE, width: 1.0, radius: 5.0.into() },
                icon: TX3,
                placeholder: TX3,
                value: TX,
                selection: theme::alpha(theme::MIX[1], 0.4),
            });
        c = c.push(line(
            *on,
            Message::Wizard(WizardMsg::Mic(k, !*on)),
            Icon::Mic,
            label,
            field.into(),
            def.map(|i| i.hw_name.clone()).unwrap_or_default(),
        ));
    }
    c.into()
}

fn fr_hear<'a>(p: &'a Profile, w: &'a Wizard) -> Element<'a, Message> {
    let c = w.connected();
    let suggested = firstrun::suggest(&c);
    let why = match suggested {
        HearSelf::OwnMix => "You have speakers, headphones and a mic, so headphones can get their own mix.",
        HearSelf::MicEverywhere => "You have headphones and a mic without speakers, so the mic can be everywhere.",
        HearSelf::OnlyComputer => "A mic in Main mix next to speakers feeds back, so the mic stays out of it.",
    };
    let mut col = column![h1("How do you want to hear yourself?"), body(why), Space::new().height(10)].spacing(4);
    let pick = w.hear();
    for h in [HearSelf::OwnMix, HearSelf::MicEverywhere, HearSelf::OnlyComputer] {
        let on = h == pick;
        let desk = firstrun::desk(p, &c, h);
        let mut grid = column![].spacing(4);
        for r in model::routes(p, &desk).into_iter().filter(|r| r.icon != OutIcon::Computer) {
            let badge: Element<'a, Message> = match r.mix {
                Some(k) => theme::badge(model::mix_letter(p, k), k, 18.0),
                None => Space::new().width(18).into(),
            };
            grid = grid.push(row![theme::icon(out_icon(r.icon), TX2, 15.0), badge, theme::t(r.what)].spacing(8).align_y(Alignment::Center));
        }
        let radio = container(if on {
            container(Space::new()).width(8).height(8).style(|_| theme::fill(TX, 4.0)).into()
        } else {
            Element::from(Space::new())
        })
        .center(18)
        .style(move |_| theme::framed(None, if on { TX } else { TX3 }, 9.0));
        let mut head = row![theme::t(hear_title(h)).font(UI6)].spacing(8).align_y(Alignment::Center);
        if h == suggested {
            head = head.push(container(theme::t("suggested").color(TX2)).padding([0, 7]).style(|_| theme::framed(None, LINE2, 9.0)));
        }
        let card = row![radio, column![head, theme::t(hear_line(h)).color(TX2)].spacing(2).width(Length::Fill), container(grid).width(212)]
            .spacing(14)
            .align_y(Alignment::Center);
        col = col.push(
            button(card)
                .padding([12, 16])
                .width(Length::Fill)
                .style(move |_, _| button::Style {
                    background: Some(if on { RAISED } else { PANEL }.into()),
                    text_color: TX,
                    border: Border { color: if on { TX } else { LINE }, width: 1.0, radius: 7.0.into() },
                    ..Default::default()
                })
                .on_press(Message::Wizard(WizardMsg::Hear(h))),
        );
    }
    col.spacing(9).into()
}

fn fr_summary<'a>(p: &'a Profile, w: &'a Wizard) -> Element<'a, Message> {
    let desk = firstrun::desk(p, &w.connected(), w.hear());
    let mut col =
        column![h1("Ready to write"), body("This is what the interface gets. Volume stays where the knob is."), Space::new().height(14)];
    for r in model::routes(p, &desk) {
        let badge: Element<'a, Message> = match r.mix {
            Some(k) => theme::badge(model::mix_letter(p, k), k, 18.0),
            None => Space::new().width(18).into(),
        };
        let what = match (r.icon, r.mix) {
            (OutIcon::Computer, _) | (_, None) => r.what,
            (_, Some(k)) => format!("{} · {}", desk.mixes[k].name, r.what),
        };
        col = col.push(column![
            container(
                row![theme::icon(out_icon(r.icon), TX2, 17.0), container(theme::t(r.name).font(UI6)).width(150), badge, theme::t(what),]
                    .spacing(12)
                    .align_y(Alignment::Center)
            )
            .height(37)
            .center_y(37),
            theme::hline(LINE),
        ]);
    }
    col.into()
}
