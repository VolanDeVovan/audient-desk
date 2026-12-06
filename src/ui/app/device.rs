//! The Device page (spec §8.5): the interface, its clock, the driver, the
//! names PipeWire runs with, presets and Reset.

use iced::widget::{Space, button, column, container, row, scrollable, text};
use iced::{Alignment, Border, Element, Length};

use super::*;
use crate::desk::{Clock, FKey, Optical};
use crate::ui::theme::{LINE2, NOTE_BG, NOTE_LINE, RAISED};

const KEY_W: f32 = 128.0;

/// A group's title with what sits at its right.
fn group<'a>(title: &'a str, right: impl text::IntoFragment<'a>) -> Element<'a, Message> {
    container(row![theme::t(title).font(UI6), Space::new().width(Length::Fill), theme::t(right).color(TX2)].align_y(Alignment::Center))
        .height(34)
        .center_y(34)
        .style(|_| iced::widget::container::Style {
            border: Border { color: Color::TRANSPARENT, ..Border::default() },
            ..Default::default()
        })
        .into()
}

/// A key and its value, over a thin line.
fn line<'a>(key: &'a str, value: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    column![
        container(row![container(theme::t(key).color(TX2)).width(KEY_W), value.into()].align_y(Alignment::Start))
            .padding([7, 0])
            .height(Length::Shrink)
            .center_y(Length::Shrink),
        theme::hline(LINE),
    ]
    .into()
}

fn block<'a>(head: Element<'a, Message>, rows: Vec<Element<'a, Message>>) -> Element<'a, Message> {
    let mut c = column![head, theme::hline(LINE2)];
    for r in rows {
        c = c.push(r);
    }
    c.into()
}

pub(super) fn action<'a>(label: &'a str, msg: Option<Message>) -> button::Button<'a, Message> {
    button(theme::t(label).font(UI5).wrapping(text::Wrapping::None)).padding([5, 10]).style(theme::btn).on_press_maybe(msg)
}

fn note<'a>(s: impl text::IntoFragment<'a>) -> iced::widget::Text<'a> {
    theme::t(s).color(TX2)
}

/// A segmented choice.
fn segments<'a, T: Copy + PartialEq + 'a>(
    items: Vec<(T, String)>,
    cur: T,
    cols: usize,
    msg: impl Fn(T) -> Message + 'a,
) -> Element<'a, Message> {
    let mut c = column![].spacing(2);
    for chunk in items.chunks(cols) {
        let mut r = row![].spacing(2);
        for (v, label) in chunk {
            r = r.push(
                button(if cols > 1 {
                    container(theme::t(label.clone())).center_x(Length::Fill)
                } else {
                    container(theme::t(label.clone()))
                })
                .padding([3, 8])
                .width(if cols > 1 { Length::Fill } else { Length::Shrink })
                .style(theme::seg(*v == cur))
                .on_press(msg(*v)),
            );
        }
        c = c.push(r);
    }
    container(c).padding(2).style(|_| theme::framed(None, LINE2, 6.0)).into()
}

fn led_text<'a>(l: theme::Led, s: impl text::IntoFragment<'a>) -> Element<'a, Message> {
    row![theme::led(l), theme::t(s)].spacing(7).align_y(Alignment::Center).into()
}

impl App {
    pub(super) fn device_page<'a>(&'a self, p: &'a Profile, d: &'a DeviceStatus) -> Element<'a, Message> {
        let left = column![self.interface(p, d), self.clock(p, d), self.reset()].spacing(14).width(Length::Fill);
        let right = column![self.driver(p, d), self.names(p, d), self.presets(d)].spacing(14).width(Length::Fill);
        // At 900 px two columns of 280 px wrap every line: one column then.
        let body: Element<'a, Message> =
            if self.narrow() { column![left, right].spacing(18).into() } else { row![left, right].spacing(28).into() };
        scrollable(container(body).padding(iced::Padding { top: 8.0, right: 16.0, bottom: 16.0, left: 16.0 }))
            .height(Length::Fill)
            .width(Length::Fill)
            .into()
    }

    fn interface<'a>(&'a self, p: &'a Profile, d: &'a DeviceStatus) -> Element<'a, Message> {
        let mut rows = vec![line("Model", theme::t(format!("Audient {}", p.file.device.name)))];
        if let Some(s) = &d.serial {
            rows.push(line("Serial number", theme::mono(s.clone())));
        }
        rows.push(line("Firmware", self.firmware_lines(p, d)));
        for (k, mode) in d.desk.fkeys.iter().enumerate() {
            let allowed: Vec<(FKey, String)> = FKey::ALL
                .iter()
                .filter(|m| p.file.function_keys.codes.contains_key(m.key()))
                .filter(|&&m| m == *mode || self.offers(p, &d.desk, &Op::FunctionKey { key: k as u8, mode: m }))
                .map(|&m| (m, m.label().to_string()))
                .collect();
            // Only the mode it has: nothing to choose on this card yet.
            if allowed.len() < 2 {
                continue;
            }
            let seg = segments(allowed, *mode, 2, move |m| Message::Apply(Op::FunctionKey { key: k as u8, mode: m }));
            rows.push(line(
                "Function key",
                column![seg, note("The key toggles it on the unit, and the window follows.")].spacing(8).padding([6, 0]),
            ));
        }
        block(group("Interface", ""), rows)
    }

    fn clock<'a>(&'a self, p: &'a Profile, d: &'a DeviceStatus) -> Element<'a, Message> {
        let desk = &d.desk;
        let c = d.clock.as_ref();
        let mut rows = Vec::new();
        let clocks: Vec<(Clock, String)> = [Clock::Internal, Clock::Optical]
            .into_iter()
            .filter(|k| *k == Clock::Internal || p.file.clock_sources.len() > 1)
            .filter(|k| *k == desk.clock || self.offers(p, desk, &Op::PreferredClock { clock: *k }))
            .map(|k| (k, k.label().to_string()))
            .collect();
        if clocks.len() > 1 {
            rows.push(line("Preferred clock", segments(clocks, desk.clock, 3, |clock| Message::Apply(Op::PreferredClock { clock }))));
        }
        if let Some(c) = c {
            let warn = c.message.is_some();
            let mut in_use = row![led_text(if warn { theme::Led::Warn } else { theme::Led::On }, c.in_use.label())].spacing(6);
            if warn {
                in_use = in_use.push(note(format!("until {} is valid", desk.clock.label())));
            }
            rows.push(line("In use", in_use));
            if let Some(m) = &c.message {
                let msg = m.text(false);
                let (title, rest) = msg.split_once(" — ").map_or((msg.as_str(), ""), |(a, b)| (a, b));
                let body = row![
                    container(theme::led(theme::Led::Warn)).padding(iced::Padding { top: 6.0, ..Default::default() }),
                    iced::widget::rich_text![
                        iced::widget::span::<(), iced::Font>(title.to_string()).font(UI6).color(TX),
                        iced::widget::span(format!(" — {rest}")).color(TX)
                    ]
                    .size(13),
                ]
                .spacing(8);
                rows.push(
                    container(container(body).padding([8, 12]).width(Length::Fill).style(|_| theme::framed(Some(NOTE_BG), NOTE_LINE, 6.0)))
                        .padding([6, 0])
                        .into(),
                );
            }
            rows.push(line(
                "Sample rate",
                row![theme::mono(crate::ipc::khz(c.rate)), note("set by the app that plays or records")].spacing(10),
            ));
            let optical = if c.optical_valid { crate::ipc::khz(c.optical_rate) } else { "no signal".to_string() };
            let lock = if warn {
                led_text(theme::Led::Warn, "Not locked")
            } else {
                led_text(theme::Led::On, format!("Locked to {}", c.in_use.label()))
            };
            rows.push(line(
                "Lock",
                row![lock, note(format!("· {}: {optical}", Clock::Optical.label()))].spacing(6).align_y(Alignment::Center),
            ));
        }
        let other = if desk.optical == Optical::Adat { Optical::Spdif } else { Optical::Adat };
        if self.offers(p, desk, &Op::OpticalMode { mode: other }) {
            let seg = segments(vec![(Optical::Adat, "ADAT".into()), (Optical::Spdif, "S/PDIF".into())], desk.optical, 2, |mode| {
                Message::Apply(Op::OpticalMode { mode })
            });
            let ins = match desk.optical {
                Optical::Adat => "inputs: ADAT 1–8",
                Optical::Spdif => "inputs: S/PDIF L and R",
            };
            rows.push(line("Optical input", row![container(seg).width(160), note(ins)].spacing(10).align_y(Alignment::Center)));
        }
        block(group("Clock", ""), rows)
    }

    fn reset(&self) -> Element<'_, Message> {
        let body = row![
            note("Factory state: mixes, outputs and names are cleared. Volume is left alone.").width(Length::Fill),
            button(theme::t("Reset…").font(UI5)).padding([5, 10]).style(theme::btn_danger).on_press(Message::Ask(Confirm::Reset)),
        ]
        .spacing(12)
        .align_y(Alignment::Center);
        block(group("Reset", ""), vec![column![container(body).padding([6, 0]), theme::hline(LINE)].into()])
    }

    fn driver<'a>(&'a self, p: &'a Profile, d: &'a DeviceStatus) -> Element<'a, Message> {
        let version = self.status.as_ref().map(|s| s.version.clone()).unwrap_or_default();
        let state = match &d.state {
            CardState::Halted { .. } => led_text(theme::Led::Bad, "Stopped: the interface did not answer"),
            CardState::ReadOnly { .. } => led_text(theme::Led::Warn, "Read-only"),
            CardState::Ok => led_text(theme::Led::On, "Running"),
        };
        let status = row![
            state,
            theme::mono(version).color(TX2),
            Space::new().width(Length::Fill),
            action("Log", Some(Message::ShowLog)),
            action("Restart", Some(Message::RestartDriver))
        ]
        .spacing(8)
        .align_y(Alignment::Center);
        let login: Element<'a, Message> = match &self.unit {
            Some(u) if u.managed => {
                note(if u.enabled { "on, set by the system configuration" } else { "set by the system configuration" }).into()
            }
            Some(u) if u.installed => {
                let on = u.enabled;
                let knob = container(Space::new()).width(16).height(16).style(move |_| theme::fill(if on { TX } else { TX3 }, 8.0));
                let track = row![theme::t(if on { "On" } else { "Off" }).font(UI5), Space::new().width(Length::Fill), knob]
                    .align_y(Alignment::Center);
                row![
                    button(track)
                        .padding([3, 4])
                        .width(54)
                        .style(move |_, _| button::Style {
                            background: Some(theme::WELL.into()),
                            text_color: TX,
                            border: Border { color: LINE2, width: 1.0, radius: 12.0.into() },
                            ..Default::default()
                        })
                        .on_press(Message::StartAtLogin(!on)),
                    note("the mixer window stays closed"),
                ]
                .spacing(10)
                .align_y(Alignment::Center)
                .into()
            }
            Some(_) => note("the driver's unit is not installed").into(),
            None => note("…").into(),
        };
        let profile = if p.file.device.verified {
            led_text(theme::Led::On, format!("Verified on {}", p.file.device.name))
        } else {
            led_text(theme::Led::Warn, format!("Not verified on {}", p.file.device.name))
        };
        let mut rows = vec![line("Status", status), line("Start at login", login), line("Hardware profile", profile)];
        if d.unverified_skipped > 0 {
            rows.push(line(
                "Unverified",
                row![theme::mono(d.unverified_skipped.to_string()), note("settings wait for a check on the card")].spacing(10),
            ));
        }
        block(group("Driver", ""), rows)
    }

    fn names<'a>(&'a self, p: &'a Profile, d: &'a DeviceStatus) -> Element<'a, Message> {
        let Some(pw) = &d.pipewire else {
            return block(group("Names in the system", ""), vec![line("PipeWire", note("not managed for this interface"))]);
        };
        let profile = match pw.profile.as_deref() {
            Some("pro-audio") => "PipeWire · Pro Audio".to_string(),
            Some(other) => format!("PipeWire · {other}"),
            None => "PipeWire · card not found".to_string(),
        };
        let mut rows = Vec::new();
        for n in &pw.nodes {
            let key = n.name.strip_prefix(crate::pwnodes::PREFIX).unwrap_or(&n.name);
            let hw = p
                .file
                .pairs
                .iter()
                .find(|x| x.key == key)
                .map(|x| x.label.clone())
                .or_else(|| p.input(key).map(|i| i.label.clone()))
                .unwrap_or_default();
            // A name waiting for PipeWire is the normal course of a rename,
            // not a fault: it reads as a note, and one line below says when
            // it applies.
            let state: Element<'a, Message> = match &n.running {
                Some(r) if *r == n.wanted => note(if n.apps.is_empty() { "nothing playing".to_string() } else { n.apps.join(", ") }).into(),
                Some(r) => note(format!("was \u{201c}{r}\u{201d}")).into(),
                None => note("not in PipeWire yet").into(),
            };
            rows.push(
                column![
                    container(
                        row![
                            container(theme::t(n.wanted.clone()).font(UI6)).width(KEY_W),
                            container(theme::mono(hw).color(TX3)).width(Length::FillPortion(2)),
                            container(state).width(Length::FillPortion(3)).align_x(Alignment::End),
                        ]
                        .align_y(Alignment::Center)
                    )
                    .padding([4, 0])
                    .height(36)
                    .center_y(36),
                    theme::hline(LINE),
                ]
                .into(),
            );
        }
        if !pw.config_current {
            rows.push(line("Node config", theme::t("could not be written; see the log").color(theme::CLIP)));
        } else if pw.nodes.iter().any(|n| n.running.as_ref() != Some(&n.wanted)) {
            let body = row![
                note("New names apply when PipeWire next starts, usually at login. Restarting it now cuts all sound for a moment.")
                    .width(Length::Fill),
                action("Restart PipeWire", Some(Message::RestartPipeWire)),
            ]
            .spacing(12)
            .align_y(Alignment::Center);
            rows.push(column![container(body).padding([6, 0]), theme::hline(LINE)].into());
        }
        block(group("Names in the system", profile), rows)
    }

    fn presets<'a>(&'a self, d: &'a DeviceStatus) -> Element<'a, Message> {
        let mut list = column![].spacing(2);
        let picked = self.preset_pick.clone().or_else(|| d.preset.clone());
        for pr in &self.presets {
            let current = d.preset.as_deref() == Some(pr.name.as_str());
            let on = picked.as_deref() == Some(pr.name.as_str());
            let mut name = row![theme::t(pr.name.clone()).font(if current { UI6 } else { theme::UI })].spacing(6);
            if current && d.preset_changed {
                name = name.push(note("· changed"));
            }
            let mut c = column![
                row![
                    container(if current { theme::icon(Icon::Check, TX, 14.0) } else { Space::new().into() }).width(16),
                    name,
                    Space::new().width(Length::Fill),
                    note(if pr.builtin { "built-in" } else { "" })
                ]
                .spacing(8)
                .align_y(Alignment::Center)
            ];
            if !pr.holds.is_empty() {
                c = c.push(row![Space::new().width(24), note(format!("+ {}", pr.holds.join(", ")))]);
            }
            list = list.push(
                button(c)
                    .padding([6, 8])
                    .width(Length::Fill)
                    .style(move |_, s| button::Style {
                        background: (on || matches!(s, button::Status::Hovered)).then_some(RAISED.into()),
                        text_color: TX,
                        border: Border { radius: 5.0.into(), ..Border::default() },
                        ..Default::default()
                    })
                    .on_press(Message::PresetPick(pr.name.clone())),
            );
        }
        let pick = picked.filter(|n| self.presets.iter().any(|p| p.name == *n));
        let builtin = pick.as_ref().is_some_and(|n| self.presets.iter().any(|p| p.name == *n && p.builtin));
        let actions = row![
            action("Load", pick.clone().map(Message::PresetLoad)),
            action("Save as…", Some(Message::SaveAs(Some(String::new())))),
            action("Delete", pick.clone().filter(|_| !builtin).map(Message::PresetDelete)),
            Space::new().width(Length::Fill),
            action("Import…", Some(Message::PresetImport)),
            action("Export…", pick.map(Message::PresetExport)),
        ]
        .spacing(6);
        block(
            group("Presets", if self.narrow() { "" } else { "every preset holds the mixer; some hold more" }),
            vec![container(list).padding([6, 0]).into(), actions.into()],
        )
    }
}
