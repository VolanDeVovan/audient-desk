//! The Device page (spec §8.5): the interface, its clock, the driver, the
//! names PipeWire runs with, presets and Reset.

use super::*;
use iced::widget::{column, pick_list, row};

use crate::desk::{FKey, Optical};

const LABEL_W: f32 = 150.0;

fn section<'a>(title: &'a str, body: iced::widget::Column<'a, Message>) -> Element<'a, Message> {
    container(column![text(title).size(15), body.spacing(8)].spacing(10))
        .padding(14)
        .width(Length::Fill)
        .style(|_| panel_style(PANEL))
        .into()
}

fn line<'a>(label: &'a str, value: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    row![text(label).size(13).color(DIM).width(LABEL_W), value.into()].spacing(10).align_y(Alignment::Center).into()
}

pub(super) fn action(label: &str, msg: Option<Message>) -> button::Button<'_, Message> {
    button(text(label).size(13)).padding([4, 12]).on_press_maybe(msg).style(|_, st| button::Style {
        background: Some(Background::Color(match st {
            button::Status::Hovered | button::Status::Pressed => Color::from_rgb(0.22, 0.225, 0.24),
            _ => Color::from_rgb(0.16, 0.165, 0.18),
        })),
        text_color: if st == button::Status::Disabled { DIM } else { TEXT },
        border: Border { radius: 3.0.into(), ..Border::default() },
        ..Default::default()
    })
}

impl App {
    pub(super) fn device_page<'a>(&'a self, p: &'a Profile, d: &'a DeviceStatus) -> Element<'a, Message> {
        let left = column![self.interface(p, d), self.clock(p, d), self.driver(p, d)].spacing(14).width(Length::FillPortion(1));
        let right = column![self.names(d), self.presets(d), self.reset()].spacing(14).width(Length::FillPortion(1));
        scrollable(row![left, right].spacing(14).padding(10)).height(Length::Fill).into()
    }

    fn interface<'a>(&'a self, p: &'a Profile, d: &'a DeviceStatus) -> Element<'a, Message> {
        let fw = self.firmware_lines(p, d);
        let mut body = column![
            line("Model", text(p.file.device.name.clone()).size(13)),
            line("Serial number", text(d.serial.clone().unwrap_or_else(|| "not reported by the interface".into())).size(13)),
            line("Firmware", fw)
        ];
        for (k, mode) in d.desk.fkeys.iter().enumerate() {
            let allowed: Vec<FKeyChoice> = FKey::ALL
                .iter()
                .filter(|m| p.file.function_keys.codes.contains_key(m.key()))
                .filter(|&&m| m == *mode || self.offers(p, &d.desk, &Op::FunctionKey { key: k as u8, mode: m }))
                .map(|&m| FKeyChoice(m))
                .collect();
            // Only the mode it has: nothing to choose on this card yet.
            if allowed.len() < 2 {
                continue;
            }
            let pick = pick_list(allowed, Some(FKeyChoice(*mode)), move |c: FKeyChoice| {
                Message::Apply(Op::FunctionKey { key: k as u8, mode: c.0 })
            })
            .text_size(13);
            body = body.push(line(if d.desk.fkeys.len() == 1 { "Function key" } else { "Function keys" }, pick));
        }
        section("Interface", body)
    }

    fn clock<'a>(&'a self, p: &'a Profile, d: &'a DeviceStatus) -> Element<'a, Message> {
        let c = d.clock.as_ref();
        let mut sources = row![].spacing(6);
        for s in &p.file.clock_sources {
            let on = c.is_some_and(|c| c.source == s.name);
            sources = sources.push(
                container(text(s.name.clone()).size(13).color(if on { BG } else { DIM }))
                    .padding([3, 10])
                    .style(move |_| panel_style(if on { TEXT } else { LINE })),
            );
        }
        let rate = c.map(|c| format!("{} kHz", fmt_khz(c.rate))).unwrap_or_else(|| "—".into());
        let lock = match c {
            Some(c) if c.locked => text("locked").size(13).color(widgets::GREEN),
            Some(_) => text("no valid clock from the source").size(13).color(widgets::AMBER),
            None => text("—").size(13).color(DIM),
        };
        let opt = d.desk.optical;
        let optical = row![
            toggle_btn("ADAT", opt == Optical::Adat, TEXT, Message::Apply(Op::OpticalMode { mode: Optical::Adat })).width(70),
            toggle_btn("S/PDIF", opt == Optical::Spdif, TEXT, Message::Apply(Op::OpticalMode { mode: Optical::Spdif })).width(70),
        ]
        .spacing(2);
        let mut body = column![
            line("Source", sources),
            line("Sample rate", column![text(rate).size(13), text("Set by the application that plays or records.").size(11).color(DIM)]),
            line("Lock", lock),
        ];
        let other = if opt == Optical::Adat { Optical::Spdif } else { Optical::Adat };
        if self.offers(p, &d.desk, &Op::OpticalMode { mode: other }) {
            body = body.push(line("Optical input", optical));
        }
        section("Clock", body)
    }

    fn driver<'a>(&'a self, p: &'a Profile, d: &'a DeviceStatus) -> Element<'a, Message> {
        let version = self.status.as_ref().map(|s| s.version.clone()).unwrap_or_default();
        let state = match &d.state {
            CardState::Halted { .. } => text("stopped: the interface did not answer").size(13).color(widgets::RED),
            CardState::ReadOnly { reason } => text(format!("read-only: {reason}")).size(13).color(widgets::AMBER),
            _ => text("running").size(13).color(widgets::GREEN),
        };
        let u = self.unit.as_ref();
        let login: Element<'a, Message> = match u {
            Some(u) if u.managed => text(if u.enabled { "on, set by the system configuration" } else { "set by the system configuration" })
                .size(13)
                .color(DIM)
                .into(),
            Some(u) if u.installed => {
                toggle_btn(if u.enabled { "On" } else { "Off" }, u.enabled, TEXT, Message::StartAtLogin(!u.enabled)).width(60).into()
            }
            Some(_) => text("the driver's unit is not installed").size(13).color(DIM).into(),
            None => text("…").size(13).color(DIM).into(),
        };
        let profile = if p.file.device.verified {
            format!("Verified on {}", p.file.device.name)
        } else {
            format!("Not verified on {}", p.file.device.name)
        };
        let mut prof = column![text(profile).size(13)];
        if d.unverified_skipped > 0 {
            prof = prof.push(
                text(format!("{} settings wait for a check on this card and are not written", d.unverified_skipped)).size(11).color(DIM),
            );
        }
        section(
            "Driver",
            column![
                line("Status", row![state, text(format!("version {version}")).size(12).color(DIM)].spacing(8)),
                line("Start at login", login),
                line("Device profile", prof),
                row![action("Log", Some(Message::ShowLog)), action("Restart driver", Some(Message::RestartDriver))].spacing(8),
            ],
        )
    }

    fn names<'a>(&'a self, d: &'a DeviceStatus) -> Element<'a, Message> {
        let Some(pw) = &d.pipewire else {
            return section(
                "Names in the system",
                column![text("PipeWire is not managed for this interface (simulator).").size(13).color(DIM)],
            );
        };
        let profile = match pw.profile.as_deref() {
            Some("pro-audio") => text("Pro Audio").size(13),
            Some(other) => text(format!("{other}: the named nodes need Pro Audio")).size(13).color(widgets::AMBER),
            None => text("the card is not in PipeWire").size(13).color(widgets::AMBER),
        };
        let mut body = column![line("Card profile", profile)];
        let mut differ = false;
        for n in &pw.nodes {
            let state: Element<'a, Message> = match &n.running {
                Some(r) if *r == n.wanted => {
                    text(if n.apps.is_empty() { "nothing playing".to_string() } else { n.apps.join(", ") }).size(12).color(DIM).into()
                }
                Some(r) => {
                    differ = true;
                    text(format!("runs as \u{201c}{r}\u{201d}")).size(12).color(widgets::AMBER).into()
                }
                None => {
                    differ = true;
                    text("not in PipeWire yet").size(12).color(widgets::AMBER).into()
                }
            };
            body = body.push(row![text(n.wanted.clone()).size(13).width(LABEL_W), state].spacing(10));
        }
        if !pw.config_current {
            body = body.push(text("The node config could not be written; see the log.").size(12).color(widgets::RED));
        }
        if differ {
            body = body.push(
                row![
                    action("Restart PipeWire", Some(Message::RestartPipeWire)),
                    text("Sound stops for a moment; applications reconnect.").size(11).color(DIM)
                ]
                .spacing(10)
                .align_y(Alignment::Center),
            );
        }
        section("Names in the system", body)
    }

    fn presets<'a>(&'a self, d: &'a DeviceStatus) -> Element<'a, Message> {
        let mut list = column![].spacing(4);
        for pr in &self.presets {
            let current = d.preset.as_deref() == Some(pr.name.as_str());
            let mut name = row![text(pr.name.clone()).size(13)].spacing(6);
            if current {
                name = name.push(text(if d.preset_changed { "current · changed" } else { "current" }).size(11).color(DIM));
            }
            if pr.builtin {
                name = name.push(text("built in").size(11).color(DIM));
            }
            list = list.push(
                row![
                    name.width(Length::Fill),
                    action("Load", Some(Message::PresetLoad(pr.name.clone(), false))),
                    action("Export…", Some(Message::PresetExport(pr.name.clone()))),
                    action("Delete", (!pr.builtin).then(|| Message::PresetDelete(pr.name.clone()))),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            );
        }
        let name = self.save_as.trim();
        let save = row![
            text_input("New preset name", &self.save_as).on_input(Message::SaveAsName).on_submit(Message::PresetSaveAs).size(13),
            action("Save as", (!name.is_empty()).then_some(Message::PresetSaveAs)),
            action("Import…", Some(Message::PresetImport)),
        ]
        .spacing(6);
        section("Presets", column![list, save])
    }

    fn reset(&self) -> Element<'_, Message> {
        section(
            "Reset",
            column![
                text("Factory state: mixes, outputs and names are cleared. Volume is left alone.").size(13).color(DIM),
                action("Reset…", Some(Message::Reset(false))),
            ],
        )
    }
}

/// A function key mode in the pick list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct FKeyChoice(FKey);

impl std::fmt::Display for FKeyChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0.label())
    }
}

pub(super) fn sheet_log(log: &str) -> Element<'_, Message> {
    container(
        column![
            row![text("Driver log").size(18), Space::new().width(Length::Fill), button(text("Close")).on_press(Message::CloseLog)],
            scrollable(text(log).size(12).font(iced::Font::MONOSPACE)).height(480).anchor_bottom(),
        ]
        .spacing(12)
        .max_width(900),
    )
    .padding(20)
    .style(|_| panel_style(PANEL))
    .into()
}
