//! The menus: the device, presets, an output's source with its sides, and
//! the talkback source (spec §8.1–§8.3).

use iced::widget::{Space, button, column, container, row};
use iced::{Alignment, Element, Length};

use super::side::menu_box;
use super::*;
use crate::desk::{OutSource, Side};
use crate::profile::InputKind;
use crate::ui::theme::LINE2;

/// One row of a menu.
struct Item<'a> {
    label: String,
    note: String,
    checked: bool,
    badge: Option<(char, usize)>,
    more: bool,
    small: bool,
    msg: Option<Message>,
    _p: std::marker::PhantomData<&'a ()>,
}

impl<'a> Item<'a> {
    fn new(label: impl Into<String>, msg: Option<Message>) -> Self {
        Item {
            label: label.into(),
            note: String::new(),
            checked: false,
            badge: None,
            more: false,
            small: false,
            msg,
            _p: Default::default(),
        }
    }
    fn note(mut self, n: impl Into<String>) -> Self {
        self.note = n.into();
        self
    }
    fn checked(mut self, on: bool) -> Self {
        self.checked = on;
        self
    }
    fn badge(mut self, letter: char, k: usize) -> Self {
        self.badge = Some((letter, k));
        self
    }
    fn small(mut self) -> Self {
        self.small = true;
        self
    }
    fn more(mut self) -> Self {
        self.more = true;
        self
    }

    fn view(self) -> Element<'a, Message> {
        let enabled = self.msg.is_some();
        let mut r = row![container(if self.checked { theme::icon(Icon::Check, TX, 14.0) } else { Space::new().into() }).width(16)]
            .spacing(8)
            .align_y(Alignment::Center);
        if let Some((l, k)) = self.badge {
            r = r.push(theme::badge(l, k, 18.0));
        }
        r = r.push(theme::t(self.label).color(if enabled { TX } else { theme::NA }));
        r = r.push(Space::new().width(Length::Fill));
        if !self.note.is_empty() {
            r = r.push(theme::t(self.note).color(TX3));
        }
        if self.more {
            r = r.push(theme::icon(Icon::ChevronRight, TX2, 14.0));
        }
        button(r).padding([if self.small { 5 } else { 6 }, 8]).width(Length::Fill).style(theme::menu_item).on_press_maybe(self.msg).into()
    }
}

fn head<'a>(s: impl Into<String>) -> Element<'a, Message> {
    container(theme::t(s.into()).color(TX3)).padding([0, 8]).height(26).center_y(26).into()
}

fn sep<'a>() -> Element<'a, Message> {
    container(theme::hline(LINE2)).padding([4, 0]).into()
}

/// An output's source as one source per side, for editing a side.
fn as_sides(p: &Profile, d: &Desk, src: &OutSource) -> (Side, Side) {
    match src {
        OutSource::Sides(l, r) => (l.clone(), r.clone()),
        OutSource::Mix(m) if p.bus(m).is_some_and(|b| b.kind == crate::profile::BusKind::Main) => (Side::Main, Side::Main),
        OutSource::Mix(m) => (Side::Mono(m.clone()), Side::Mono(m.clone())),
        OutSource::Direct(pk) => match p.file.pairs.iter().find(|x| &x.key == pk) {
            Some(x) => (Side::Channel(x.inputs[0].clone()), Side::Channel(x.inputs[1].clone())),
            None => {
                let main = d.mixes.first().map(|m| m.key.clone()).unwrap_or_default();
                (Side::Mono(main.clone()), Side::Mono(main))
            }
        },
    }
}

impl App {
    pub(super) fn device_menu(&self) -> Element<'_, Message> {
        let mut c = column![head("Interfaces")];
        let devices = self.status.as_ref().map(|s| s.devices.as_slice()).unwrap_or_default();
        let current = self.device().map(|d| d.id.clone());
        for d in devices {
            let note = match &d.standing {
                crate::access::Standing::Ok => String::new(),
                crate::access::Standing::FirmwareUntested { .. } => "firmware not tested".into(),
                crate::access::Standing::ProfileMismatch { .. } => "profile does not match".into(),
                _ => "profile not verified".into(),
            };
            c = c.push(
                Item::new(d.name.clone(), Some(Message::SelectDevice(d.id.clone())))
                    .note(note)
                    .checked(Some(&d.id) == current.as_ref())
                    .view(),
            );
        }
        if devices.is_empty() {
            c = c.push(Item::new("No interface", None).view());
        }
        c = c.push(sep()).push(Item::new("Scan again", Some(Message::Rescan)).view());
        menu_box(c)
    }

    pub(super) fn preset_menu<'a>(&'a self, d: &'a DeviceStatus) -> Element<'a, Message> {
        let mut c = column![];
        for pr in &self.presets {
            let on = d.preset.as_deref() == Some(pr.name.as_str());
            c = c.push(
                Item::new(pr.name.clone(), Some(Message::PresetLoad(pr.name.clone())))
                    .note(if pr.builtin { "built-in" } else { "" })
                    .checked(on)
                    .view(),
            );
        }
        let builtin = d.preset.as_ref().is_some_and(|n| crate::desk::preset::BUILTIN.contains(&n.as_str()));
        let save = (d.preset.is_some() && !builtin).then_some(Message::PresetSave);
        c = c
            .push(sep())
            .push(Item::new("Save", save).note(if builtin { "built-in" } else { "Ctrl+S" }).view())
            .push(Item::new("Save as…", Some(Message::SaveAs(Some(String::new())))).view())
            .push(
                Item::new("Revert changes", (d.preset.is_some() && d.preset_changed).then_some(Message::PresetRevert))
                    .note("Ctrl+R")
                    .view(),
            )
            .push(sep())
            .push(Item::new("Manage presets…", Some(Message::Page(Page::Device))).view());
        menu_box(c)
    }

    /// An output's source menu, and beside it, when open, the sides.
    pub(super) fn output_menu<'a>(&'a self, p: &'a Profile, d: &'a DeviceStatus, key: &str, sides: bool) -> Element<'a, Message> {
        let desk = &d.desk;
        let record = key == "record";
        let name = if record { "To the computer".to_string() } else { p.output(key).map(|o| o.label.clone()).unwrap_or_default() };
        let cur = if record { desk.loopback.clone().map(OutSource::Mix) } else { desk.output(key).map(|o| o.source.clone()) };
        let pick = |src: OutSource| -> Message {
            if record {
                match src {
                    OutSource::Mix(m) | OutSource::Direct(m) => Message::Apply(Op::Loopback { mix: Some(m) }),
                    OutSource::Sides(..) => Message::Done(Ok(())),
                }
            } else {
                Message::Apply(Op::OutputSource { output: key.to_string(), source: src, confirmed: false })
            }
        };
        let mut c = column![head(format!("Source for {name}"))];
        for k in 0..model::mixes(p) {
            let m = &desk.mixes[k];
            let src = OutSource::Mix(m.key.clone());
            c = c.push(
                Item::new(m.name.clone(), Some(pick(src.clone())))
                    .badge(model::mix_letter(p, k), k)
                    .note(if desk.mix_empty(p, k) { "empty" } else { "" })
                    .checked(cur.as_ref() == Some(&src))
                    .view(),
            );
        }
        c = c.push(sep()).push(head(if record { "A Computer pair" } else { "Direct, without a mix" }));
        for pair in p.file.pairs.iter().filter(|x| crate::desk::image::computer_pair_codes(p, &x.key).is_some()) {
            let src = OutSource::Direct(pair.key.clone());
            let named = desk.pair(&pair.key).map(|x| x.name.clone()).filter(|n| *n != pair.label).unwrap_or_default();
            // The model keeps To the computer's pair as a key: it compares
            // as a mix key here.
            let on = if record { desk.loopback.as_ref() == Some(&pair.key) } else { cur.as_ref() == Some(&src) };
            c = c.push(Item::new(pair.label.clone(), Some(pick(src))).note(named).checked(on).view());
        }
        if record {
            c = c.push(sep()).push(Item::new("Mics only", Some(Message::Apply(Op::Loopback { mix: None }))).checked(cur.is_none()).view());
            return menu_box(c);
        }
        let ab =
            desk.mixes.iter().filter(|m| !desk.is_main(p, desk.mix_idx(&m.key).unwrap_or(0))).map(|m| m.key.clone()).collect::<Vec<_>>();
        c = c.push(sep());
        if let [a, b, ..] = ab.as_slice() {
            let src = OutSource::Sides(Side::Mono(a.clone()), Side::Mono(b.clone()));
            let label = format!("{} left, {} right", desk.mix_name(a), desk.mix_name(b));
            c = c.push(Item::new(label, Some(pick(src.clone()))).checked(cur.as_ref() == Some(&src)).view());
        }
        let split = matches!(&cur, Some(OutSource::Sides(..)))
            && !matches!(&cur, Some(OutSource::Sides(Side::Mono(x), Side::Mono(y))) if ab.len() >= 2 && *x == ab[0] && *y == ab[1]);
        c = c.push(
            Item::new("Left and right separately", Some(Message::Menu(Some(Menu::Output { key: key.to_string(), sides: !sides }))))
                .checked(split)
                .more()
                .view(),
        );
        let main = menu_box(c);
        if !sides {
            return main;
        }
        let (l, r) = cur.as_ref().map(|s| as_sides(p, desk, s)).unwrap_or((Side::Main, Side::Main));
        let mut options = vec![(Side::Main, desk.mixes.first().map(|m| m.name.clone()).unwrap_or_default(), Some(0))];
        for k in 1..model::mixes(p) {
            options.push((Side::Mono(desk.mixes[k].key.clone()), desk.mixes[k].name.clone(), Some(k)));
        }
        for i in p.file.inputs.iter().filter(|i| i.kind == InputKind::Daw) {
            options.push((Side::Channel(i.key.clone()), i.label.clone(), None));
        }
        let column_of = |left: bool| {
            let mut col = column![head(if left { "Left" } else { "Right" })].width(Length::Fill);
            for (side, label, mix) in &options {
                let (nl, nr) = if left { (side.clone(), r.clone()) } else { (l.clone(), side.clone()) };
                let src = if nl == Side::Main && nr == Side::Main {
                    OutSource::Mix(desk.mixes.first().map(|m| m.key.clone()).unwrap_or_default())
                } else {
                    OutSource::Sides(nl, nr)
                };
                let checked = matches!(&cur, Some(OutSource::Sides(..))) && (if left { &l } else { &r }) == side;
                let mut it = Item::new(label.clone(), Some(pick(src))).checked(checked).small();
                if let Some(k) = mix {
                    it = it.badge(model::mix_letter(p, *k), *k);
                }
                col = col.push(it.view());
            }
            col
        };
        let foot = if p.output(key).is_some_and(|o| o.kind == crate::profile::OutKind::Phones) {
            "Main mix is that side of the output’s own feed. A mix is heard as a mono sum."
        } else {
            "A side that is not Main mix bypasses the volume knob."
        };
        let panel = menu_box(column![
            head("Each side takes its own source"),
            row![column_of(true), column_of(false)].spacing(4),
            container(theme::t(foot).color(TX3)).padding([6, 8]),
        ]);
        row![container(panel).width(300), container(main).width(268)].spacing(8).into()
    }

    pub(super) fn talk_menu<'a>(&'a self, p: &'a Profile, d: &'a DeviceStatus) -> Element<'a, Message> {
        let m = &d.desk.monitor;
        let rate = d.clock.as_ref().map(|c| c.rate);
        let src = model::talk_sources(p, &d.desk, rate);
        let group = |g: GroupKind| {
            let mut c = column![];
            let rows: Vec<_> = src.iter().filter(|(k, _, _)| *k == g).collect();
            if rows.is_empty() {
                return c;
            }
            c = c.push(head(g.caption()));
            for (_, key, label) in rows {
                c = c.push(
                    Item::new(label.clone(), Some(Message::Apply(Op::TalkbackSource { input: Some(key.clone()) })))
                        .checked(m.talkback_source.as_ref() == Some(key))
                        .small()
                        .view(),
                );
            }
            c
        };
        let none =
            Item::new("None", Some(Message::Apply(Op::TalkbackSource { input: None }))).checked(m.talkback_source.is_none()).small().view();
        menu_box(column![
            none,
            sep(),
            row![
                column![group(GroupKind::Mics), group(GroupKind::Computer)].width(Length::Fill),
                group(GroupKind::Digital).width(Length::Fill)
            ]
            .spacing(4)
        ])
    }
}
