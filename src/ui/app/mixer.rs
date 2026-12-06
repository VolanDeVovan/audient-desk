//! The Mixer page: strips, mix masters, the Outputs panel and Volume.

use super::*;
use iced::widget::{column, row};

impl App {
    pub(super) fn mixer<'a>(&'a self, p: &'a Profile, d: &'a DeviceStatus) -> Element<'a, Message> {
        let desk = &d.desk;
        // Built once: under a sheet the faders leave the keys to it.
        let keys = self.sheet().is_none();
        let k = self.editing;
        let color = widgets::mix_color(k);
        let editing = row![
            text("Editing").color(DIM).size(13),
            container(text(model::mix_letter(p, k).to_string()).size(12).color(BG)).padding([0, 5]).style(move |_| panel_style(color)),
            text(desk.mixes[k].name.clone()).color(color).size(13),
        ]
        .spacing(6)
        .align_y(Alignment::Center);
        let mut strips = row![].spacing(10).height(Length::Fill);
        for g in model::groups(p, desk) {
            let name = g.name;
            if !self.open_groups.contains(&name) {
                // Folded: a narrow column with the group's meters.
                let rows: Vec<usize> = g.strips.iter().flat_map(|s| s.rows.clone()).collect();
                let meters = canvas(Fader {
                    db: OFF_DB,
                    max: 0.0,
                    color: DIM,
                    active: false,
                    meters: self.meter(&rows, false),
                    meter_only: true,
                    on_change: |_| Message::Tick,
                    on_clip: Some(Message::ClearClips(false, rows.clone())),
                    keys,
                })
                .width(30.0 + 6.0 * rows.len() as f32)
                .height(Length::Fill);
                let folded = column![
                    button(text("›").size(14)).style(|_, _| flat(TEXT)).on_press(Message::Fold(name)),
                    text(name).size(11).color(DIM),
                    meters
                ]
                .spacing(6)
                .align_x(Alignment::Center);
                strips = strips.push(container(folded).padding(6).style(|_| panel_style(PANEL)));
                continue;
            }
            let mut r = row![].spacing(2);
            for s in g.strips {
                r = r.push(self.strip(p, desk, s, keys));
            }
            let title = button(text(name).color(DIM).size(12)).padding(0).style(|_, _| flat(DIM)).on_press(Message::Fold(name));
            strips = strips.push(container(column![title, r].spacing(4)).padding(6).style(|_| panel_style(PANEL)));
        }
        let mut masters = row![].spacing(2);
        for m in 0..desk.mixes.len() {
            masters = masters.push(self.master(p, desk, m, keys));
        }
        strips =
            strips.push(container(column![text("Mixes").color(DIM).size(12), masters].spacing(4)).padding(6).style(|_| panel_style(PANEL)));
        let view_switch = row![
            toggle_btn("Strips", !self.matrix, TEXT, Message::Matrix(false)).width(60),
            toggle_btn("Matrix", self.matrix, TEXT, Message::Matrix(true)).width(60),
        ]
        .spacing(2);
        let body: Element<'a, Message> = if self.matrix {
            self.matrix_view(p, d)
        } else {
            scrollable(strips).direction(scrollable::Direction::Horizontal(scrollable::Scrollbar::default())).height(Length::Fill).into()
        };
        column![row![editing, Space::new().width(Length::Fill), view_switch].align_y(Alignment::Center), body]
            .spacing(6)
            .padding(10)
            .width(Length::Fill)
            .into()
    }

    pub(super) fn meter(&self, rows: &[usize], buses: bool) -> Vec<MeterBar> {
        let Some(m) = &self.meters else { return vec![] };
        let (lv, holds, clips) =
            if buses { (&m.buses, &self.holds_bus, &self.clip_bus) } else { (&m.inputs, &self.holds_in, &self.clip_in) };
        rows.iter()
            .filter_map(|&r| {
                Some(MeterBar {
                    level: *lv.get(r)?,
                    peak: holds.get(r).map(|h| h.0).unwrap_or(OFF_DB),
                    clip: clips.get(r).copied().unwrap_or(false),
                })
            })
            .collect()
    }

    fn strip<'a>(&'a self, p: &'a Profile, desk: &'a Desk, s: model::Strip, keys: bool) -> Element<'a, Message> {
        let k = self.editing;
        let i = desk.input_idx(&s.input).unwrap();
        let st = &desk.inputs[i];
        let send = st.sends[k];
        let solo_ok = desk.is_main(p, k);
        let input = s.input.clone();
        let pan = slider(-100.0..=100.0, send.pan * 100.0, {
            let input = input.clone();
            let mix = self.mix_key(k);
            move |v: f32| Message::Apply(Op::SendPan { input: input.clone(), mix: mix.clone(), pan: (v / 5.0).round() * 5.0 / 100.0 })
        })
        .width(70);
        // Solo works in Main mix only (spec §4); elsewhere the key is shown off.
        let solo = toggle_btn("S", st.solo && solo_ok, widgets::GREEN, Message::Apply(Op::Solo { input: input.clone(), on: !st.solo }));
        let solo = if solo_ok { solo } else { solo.on_press_maybe(None) };
        let ms = row![toggle_btn("M", st.mute, widgets::AMBER, Message::Apply(Op::Mute { input: input.clone(), on: !st.mute })), solo]
            .spacing(4);
        let fader = canvas(Fader {
            db: if send.on { send.level } else { OFF_DB },
            max: crate::desk::SEND_MAX_DB,
            color: widgets::mix_color(k),
            active: send.on && !st.mute,
            meters: self.meter(&s.rows, false),
            meter_only: false,
            on_change: |db| Message::Typing(String::new(), usize::MAX, db.to_string()),
            on_clip: Some(Message::ClearClips(false, s.rows.clone())),
            keys,
        })
        .width(80)
        .height(Length::Fill);
        // Fader messages carry no input; map them here.
        let fader: Element<'a, Message> = Element::from(fader).map({
            let input = input.clone();
            move |m| match m {
                Message::Typing(_, usize::MAX, v) => Message::Fader(input.clone(), k, v.parse().unwrap_or(OFF_DB)),
                other => other,
            }
        });
        let value: Element<'a, Message> = match &self.typing {
            Some((ti, tm, t)) if *ti == input && *tm == k => text_input("", t)
                .id(EDIT_FIELD)
                .on_input({
                    let input = input.clone();
                    move |v| Message::Typing(input.clone(), k, v)
                })
                .on_submit(Message::TypeDone)
                .width(70)
                .size(13)
                .into(),
            _ => button(text(fmt_level(if send.on { send.level } else { OFF_DB })).size(13))
                .style(|_, _| value_style())
                .width(70)
                // A closed send is typed from the −∞ it shows, not its stored level.
                .on_press(Message::Typing(
                    input.clone(),
                    k,
                    fmt_level(if send.on { send.level } else { OFF_DB }).replace('−', "-").replace('∞', "inf"),
                ))
                .into(),
        };
        let mut pills = row![].spacing(2);
        for (m, mx) in desk.mixes.iter().enumerate() {
            let on = st.sends[m].on && st.sends[m].level > OFF_DB;
            let c = widgets::mix_color(m);
            pills = pills.push(
                button(text(model::mix_letter(p, m).to_string()).size(11))
                    .padding([1, 5])
                    .style(move |_, _| pill(on, c, m == k))
                    .on_press(Message::Apply(Op::SendOn { input: input.clone(), mix: mx.key.clone(), on: !st.sends[m].on })),
            );
        }
        let alpha = if st.mute { 0.5 } else { 1.0 };
        container(
            column![
                text(s.name).size(13).color(Color { a: alpha, ..TEXT }),
                text(s.hw).size(11).color(DIM),
                row![pan, text(fmt_pan(send.pan)).size(10).color(DIM)].spacing(4).align_y(Alignment::Center),
                ms,
                fader,
                value,
                pills
            ]
            .spacing(6)
            .align_x(Alignment::Center),
        )
        .padding(6)
        .width(98)
        .height(Length::Fill)
        .style(|_| panel_style(Color::from_rgb(0.105, 0.110, 0.122)))
        .into()
    }

    fn master<'a>(&'a self, p: &'a Profile, desk: &'a Desk, m: usize, keys: bool) -> Element<'a, Message> {
        let mix = &desk.mixes[m];
        let bus = &p.file.buses[m];
        let audible = bus.master.as_ref().is_some_and(|x| x.audible);
        let c = widgets::mix_color(m);
        let cols = [usize::from(bus.columns[0]), usize::from(bus.columns[1])];
        let fader = canvas(Fader {
            db: mix.master,
            max: 0.0,
            color: c,
            active: true,
            meters: self.meter(&cols, true),
            meter_only: !audible,
            on_change: |db| Message::Master(usize::MAX, db),
            on_clip: Some(Message::ClearClips(true, cols.to_vec())),
            keys,
        })
        .width(80)
        .height(Length::Fill);
        let fader: Element<'a, Message> = Element::from(fader).map(move |msg| match msg {
            Message::Master(usize::MAX, db) => Message::Master(m, db),
            other => other,
        });
        let plays: Vec<String> = desk.outputs_playing(&mix.key).iter().filter_map(|o| p.output(&o.key)).map(|o| o.label.clone()).collect();
        let sub = if desk.mix_empty(p, m) {
            "empty"
        } else if audible {
            "master"
        } else {
            "knob"
        };
        let empty = desk.mix_empty(p, m) && !desk.is_main(p, m);
        let value: Element<'a, Message> = if empty {
            button(text("Copy from Main mix").size(11))
                .padding([2, 4])
                .on_press(Message::Apply(Op::CopyMix { from: desk.mixes[0].key.clone(), to: mix.key.clone() }))
                .into()
        } else if audible {
            match &self.typing {
                Some((ti, tm, t)) if ti.is_empty() && *tm == m => text_input("", t)
                    .id(EDIT_FIELD)
                    .on_input(move |v| Message::Typing(String::new(), m, v))
                    .on_submit(Message::TypeDone)
                    .width(70)
                    .size(13)
                    .into(),
                _ => button(text(fmt_level(mix.master)).size(13))
                    .style(|_, _| value_style())
                    .width(70)
                    .on_press(Message::Typing(String::new(), m, fmt_level(mix.master).replace('−', "-").replace('∞', "inf")))
                    .into(),
            }
        } else {
            text("").into()
        };
        let selected = m == self.editing;
        mouse_area(
            container(
                column![
                    row![
                        text(mix.name.clone()).size(13),
                        container(text(model::mix_letter(p, m).to_string()).size(11).color(BG))
                            .padding([0, 4])
                            .style(move |_| panel_style(c))
                    ]
                    .spacing(6),
                    text(if plays.is_empty() { "not played".to_string() } else { plays.join(", ") }).size(10).color(DIM),
                    fader,
                    value,
                    text(sub).size(11).color(DIM),
                ]
                .spacing(6)
                .align_x(Alignment::Center),
            )
            .padding(6)
            .width(98)
            .height(Length::Fill)
            .style(move |_| container::Style {
                background: Some(Background::Color(if selected { Color { a: 0.12, ..c } } else { Color::from_rgb(0.105, 0.110, 0.122) })),
                border: Border { color: if selected { c } else { Color::TRANSPARENT }, width: 1.0, radius: 4.0.into() },
                ..Default::default()
            }),
        )
        .on_press(Message::Edit(m))
        .into()
    }

    pub(super) fn right<'a>(&'a self, p: &'a Profile, d: &'a DeviceStatus) -> Element<'a, Message> {
        let desk = &d.desk;
        let mut head = row![text("Outputs").color(DIM).size(13), Space::new().width(Length::Fill)].spacing(10);
        for m in 0..desk.mixes.len() {
            head = head.push(text(model::mix_letter(p, m).to_string()).size(12).color(widgets::mix_color(m)).width(24));
        }
        let mut outs = column![head].spacing(4);
        for r in model::output_rows(p, desk, self.editing) {
            outs = outs.push(self.output_row(p, desk, r));
        }
        let m = &desk.monitor;
        let spk_label = if m.cut { "MUTE".to_string() } else { fmt_level(m.level - if m.dim { -m.dim_depth.min(0.0) } else { 0.0 }) };
        let spk_unit = if m.cut {
            "speakers"
        } else if m.dim {
            "dB · quieter"
        } else {
            "dB"
        };
        // The card does not report the headphone knob (spec §6.3): after a
        // turn or a restart the model's value is not the card's, so the
        // knob shows no value and a drag or wheel starts from −∞, as the
        // CLI does.
        let phones_known = matches!(m.phones_origin, crate::desk::Origin::App | crate::desk::Origin::Hardware);
        let phones_knob = if phones_known {
            // Set here and never read back (spec §8.3): marked.
            let unit = if m.phones_origin == crate::desk::Origin::App { "dB · set here" } else { "dB" };
            Knob {
                db: m.phones,
                label: fmt_level(m.phones),
                unit: unit.into(),
                big: false,
                on_change: Message::Phones,
                on_step: Message::PhonesStep,
            }
        } else {
            let why = if m.phones_origin == crate::desk::Origin::Knob { "set on the interface" } else { "not known" };
            Knob { db: OFF_DB, label: "?".into(), unit: why.into(), big: false, on_change: Message::Phones, on_step: Message::PhonesStep }
        };
        let knobs = row![
            column![
                canvas(Knob {
                    db: m.level,
                    label: spk_label,
                    unit: spk_unit.into(),
                    big: true,
                    on_change: Message::Speakers,
                    on_step: Message::SpeakersStep
                })
                .width(130)
                .height(130),
                text("Speakers").size(13),
                knob_badge(m.knob_last.as_deref() == Some("speakers")),
            ]
            .align_x(Alignment::Center)
            .spacing(2),
            column![
                canvas(phones_knob).width(100).height(100),
                text("Headphones").size(13),
                knob_badge(m.knob_last.as_deref() == Some("phones")),
                toggle_btn("Mute", m.phones_mute, widgets::RED, Message::Apply(Op::PhonesMute { on: !m.phones_mute })),
            ]
            .align_x(Alignment::Center)
            .spacing(2),
        ]
        .spacing(16)
        .align_y(Alignment::Start);
        let wide = |label: String, key: &'static str, on: bool, msg: Message| {
            button(row![text(label).size(13), Space::new().width(Length::Fill), text(key).size(11).color(DIM)])
                .width(Length::Fill)
                .style(move |_, _| pill(on, widgets::AMBER, false))
                .on_press(msg)
        };
        // The value beside Quieter and Second speakers: drag or wheel.
        let amount = |v: f32, max: f32, make: fn(f32) -> Op| -> Element<'a, Message> {
            canvas(widgets::DragValue {
                value: v,
                kind: widgets::Value::Level { max },
                color: TEXT,
                faint: false,
                on_change: Box::new(move |db| Message::Apply(make(db))),
                on_edit: Message::Done(Ok(())),
            })
            .width(64)
            .height(30)
            .into()
        };
        // Talkback while held; the source is any visible mic.
        let mics: Vec<TalkSource> = std::iter::once(TalkSource(None, "No source".into()))
            .chain(
                p.file
                    .inputs
                    .iter()
                    .filter(|i| i.kind == crate::profile::InputKind::Analogue)
                    .filter_map(|i| desk.input_idx(&i.key).map(|k| TalkSource(Some(i.key.clone()), desk.inputs[k].name.clone()))),
            )
            .collect();
        let current = mics.iter().find(|s| s.0 == m.talkback_source).cloned();
        let talk = mouse_area(
            container(text(if m.talkback { "Talking" } else { "Hold to talk" }).size(13).align_x(Alignment::Center).width(Length::Fill))
                .padding([6, 4])
                .width(Length::Fill)
                .style(move |_| panel_style(if m.talkback { widgets::GREEN } else { Color::from_rgb(0.16, 0.165, 0.18) })),
        )
        .on_press(Message::Talk(true))
        .on_release(Message::Talk(false))
        // A release outside the button never arrives: leaving it ends the talk.
        .on_exit(Message::Talk(false));
        let listen = |l: Listen, label: &'static str| {
            toggle_btn(label, m.listen == l, TEXT, Message::Apply(Op::Listen { mode: l })).width(Length::Fill)
        };
        let volume = column![
            text("Volume").color(DIM).size(13),
            knobs,
            row![
                wide("Quieter".into(), "DIM", m.dim, Message::Apply(Op::Dim { on: !m.dim })),
                amount(m.dim_depth, 0.0, |db| Op::DimDepth { db })
            ]
            .spacing(6)
            .align_y(Alignment::Center),
            wide("Mute speakers".into(), "CUT", m.cut, Message::Apply(Op::Cut { on: !m.cut })),
            row![
                wide("Second speakers".into(), "ALT", m.alt, Message::Apply(Op::Alt { on: !m.alt })),
                amount(m.alt_trim, 12.0, |db| Op::AltTrim { db })
            ]
            .spacing(6)
            .align_y(Alignment::Center),
            text("Speakers play").color(DIM).size(13),
            row![
                listen(Listen::Stereo, "Stereo"),
                listen(Listen::Mono, "Mono"),
                listen(Listen::Left, "Left"),
                listen(Listen::Right, "Right")
            ]
            .spacing(2),
        ]
        .spacing(8);
        // Talkback is offered once the card is known to take it.
        let volume = if self.offers(p, desk, &Op::Talkback { on: true }) {
            let mics: Vec<TalkSource> = mics
                .into_iter()
                .filter(|s| s.0 == m.talkback_source || self.offers(p, desk, &Op::TalkbackSource { input: s.0.clone() }))
                .collect();
            volume.push(text("Talkback").color(DIM).size(13)).push(
                row![
                    talk,
                    iced::widget::pick_list(mics, current, |s: TalkSource| Message::Apply(Op::TalkbackSource { input: s.0 }))
                        .text_size(12)
                        .width(120)
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            )
        } else {
            volume
        };
        container(scrollable(column![outs, volume].spacing(18).padding(12)))
            .width(300)
            .height(Length::Fill)
            .style(|_| panel_style(PANEL))
            .into()
    }

    fn output_row<'a>(&'a self, p: &'a Profile, desk: &'a Desk, r: OutputRow) -> Element<'a, Message> {
        let led = match r.led {
            Led::On => widgets::GREEN,
            Led::Off => DIM,
            Led::Warn => widgets::AMBER,
            Led::Bad => widgets::RED,
        };
        let mut cells = row![].spacing(2);
        for m in 0..desk.mixes.len() {
            let chosen = r.mix == Some(m);
            let c = widgets::mix_color(m);
            let key = desk.mixes[m].key.clone();
            let msg = if r.key == "record" {
                Op::Loopback { mix: Some(key) }
            } else {
                Op::OutputSource { output: r.key.clone(), source: OutSource::Mix(key), confirmed: false }
            };
            cells = cells.push(
                button(text(if chosen { model::mix_letter(p, m).to_string() } else { "·".into() }).size(12))
                    .width(24)
                    .padding(2)
                    .style(move |_, _| pill(chosen, c, false))
                    .on_press(Message::Apply(msg)),
            );
        }
        let pick = r.mix.map(Message::Edit);
        let name = mouse_area(column![
            text(r.name.clone()).size(13),
            row![text("●").size(8).color(led), text(r.sub.clone()).size(11).color(DIM)].spacing(4)
        ]);
        let name: Element<'a, Message> = match pick {
            Some(msg) => name.on_press(msg).into(),
            None => name.into(),
        };
        let key = r.key.clone();
        let line = row![
            name,
            Space::new().width(Length::Fill),
            cells,
            button(text("⋮").size(13)).style(|_, _| flat(DIM)).on_press(Message::Menu(Some(key.clone())))
        ]
        .spacing(6)
        .align_y(Alignment::Center);
        let hear = r.hears_editing;
        let c = widgets::mix_color(self.editing);
        let mut col = column![container(line).padding([4, 6]).style(move |_| container::Style {
            border: Border { color: if hear { c } else { Color::TRANSPARENT }, width: if hear { 1.0 } else { 0.0 }, radius: 4.0.into() },
            ..Default::default()
        })];
        if self.menu.as_deref() == Some(r.key.as_str()) {
            col = col.push(self.output_menu(p, desk, &r.key));
        }
        col.into()
    }

    fn output_menu<'a>(&'a self, p: &'a Profile, desk: &'a Desk, key: &str) -> Element<'a, Message> {
        let mut items = column![].spacing(2);
        let item = |label: String, msg: Message| button(text(label).size(12)).width(Length::Fill).style(|_, _| flat(TEXT)).on_press(msg);
        if key == "record" {
            items = items.push(item("Mics only".into(), Message::Apply(Op::Loopback { mix: None })));
        } else {
            for pair in p.file.pairs.iter().filter(|x| p.input(&x.inputs[0]).is_some_and(|i| i.kind == crate::profile::InputKind::Daw)) {
                let name = desk.pair(&pair.key).map(|x| x.name.clone()).unwrap_or_else(|| pair.label.clone());
                items = items.push(item(
                    name,
                    Message::Apply(Op::OutputSource { output: key.into(), source: OutSource::Direct(pair.key.clone()), confirmed: false }),
                ));
            }
            if p.output(key).is_some_and(|o| o.kind == crate::profile::OutKind::Phones) && desk.mixes.len() >= 3 {
                let (a, b) = (desk.mixes[1].key.clone(), desk.mixes[2].key.clone());
                items = items.push(item(
                    format!("{} left, {} right", desk.mixes[1].name, desk.mixes[2].name),
                    Message::Apply(Op::OutputSource { output: key.into(), source: OutSource::Split(a, b), confirmed: false }),
                ));
            }
        }
        container(items).padding(6).style(|_| panel_style(Color::from_rgb(0.15, 0.155, 0.17))).into()
    }
}

/// A talkback source in the pick list: an input key, or none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct TalkSource(Option<String>, String);

impl std::fmt::Display for TalkSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.1)
    }
}
