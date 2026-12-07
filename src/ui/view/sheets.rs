//! What covers the mixer: the error states of spec §8.9, confirmations,
//! Save as, the log; the Changed outside bar; and the first run (spec §8.8),
//! which takes the whole window.

use super::*;
use crate::desk::OutSource;
use crate::desk::fmt;
use crate::ipc::Problem;
use crate::ipc::Standing;
use crate::ui::theme::{MONO, NOTE_BG, NOTE_LINE, RAISED, WELL};
use iced::widget::{Space, button, column, container, row, text, text_input};
use iced::{Alignment, Border, Element, Length};

/// The 40 px box with the sheet's icon, in the warning color.
pub(super) fn big_icon<'a>(i: Icon) -> Element<'a, Message> {
    container(theme::icon(i, WARN, 20.0)).center(40).style(|_| theme::fill(RAISED, 8.0)).into()
}

pub(super) fn title<'a>(s: impl text::IntoFragment<'a>) -> Element<'a, Message> {
    text(s).size(17).line_height(text::LineHeight::Absolute(24.0.into())).font(UI6).color(TX).into()
}

pub(super) fn body<'a>(s: impl text::IntoFragment<'a>) -> Element<'a, Message> {
    theme::t(s).color(TX2).into()
}

pub(super) fn primary<'a>(label: impl text::IntoFragment<'a>, msg: Option<Message>) -> Element<'a, Message> {
    button(theme::t(label).font(UI6).wrapping(text::Wrapping::None)).padding([7, 14]).style(theme::btn_primary).on_press_maybe(msg).into()
}

pub(super) fn secondary<'a>(label: impl text::IntoFragment<'a>, msg: Option<Message>) -> Element<'a, Message> {
    button(theme::t(label).font(UI5).wrapping(text::Wrapping::None)).padding([7, 14]).style(theme::btn).on_press_maybe(msg).into()
}

/// An action with the line that says what it does.
pub(super) fn act<'a>(button: Element<'a, Message>, note: &'a str) -> Element<'a, Message> {
    row![button, theme::t(note).color(TX2)].spacing(10).align_y(Alignment::Center).into()
}

/// A number change in a well: `0.0 → −24.0 dB` and what it is.
pub(super) fn change<'a>(from: String, to: String, what: String) -> Element<'a, Message> {
    let mut r = row![].spacing(8).align_y(Alignment::Center);
    if !from.is_empty() {
        r = r.push(theme::mono(from)).push(theme::t("→").color(TX3)).push(theme::mono(to));
    }
    container(r.push(theme::t(what).color(TX3))).padding([7, 10]).width(Length::Fill).style(|_| theme::framed(Some(WELL), LINE, 6.0)).into()
}

/// A sheet: icon, title, what it says line by line, the actions.
pub(super) fn sheet_box<'a>(i: Icon, t: String, lines: Vec<Element<'a, Message>>, actions: Element<'a, Message>) -> Element<'a, Message> {
    let mut c = column![big_icon(i), Space::new().height(6), title(t)].spacing(8);
    for l in lines {
        c = c.push(l);
    }
    c = c.push(Space::new().height(6)).push(actions);
    container(c)
        .width(420)
        .padding(iced::Padding { top: 22.0, right: 24.0, bottom: 20.0, left: 24.0 })
        .style(|_| theme::floating(PANEL, 10.0))
        .into()
}

/// A sheet with one text and, at most, one thing more under it.
pub(super) fn card<'a>(
    i: Icon,
    t: String,
    b: String,
    extra: Option<Element<'a, Message>>,
    actions: Element<'a, Message>,
) -> Element<'a, Message> {
    sheet_box(i, t, std::iter::once(body(b)).chain(extra).collect(), actions)
}

pub(super) fn right_actions<'a>(v: Vec<Element<'a, Message>>) -> Element<'a, Message> {
    let mut r = row![Space::new().width(Length::Fill)].spacing(8);
    for e in v {
        r = r.push(e);
    }
    r.into()
}

impl App {
    /// Is the window under a sheet? What `sheet` draws, asked without
    /// building it.
    pub(in crate::ui) fn covered(&self) -> bool {
        let driver = self.log.is_some() || self.older.is_some() || self.lost.is_some();
        let firmware = self.fw_confirm.is_some() || self.status.as_ref().is_some_and(|s| s.firmware.is_some());
        let Some(d) = self.device() else { return true };
        let standing = matches!(d.state, CardState::Halted { .. }) || (!self.meters_only && d.standing != Standing::Ok);
        let confirm = self.profile.is_some() && self.confirm.is_some();
        driver || firmware || standing || self.save_as.is_some() || confirm
    }

    /// What covers the window now, if anything.
    pub(super) fn sheet(&self) -> Option<Element<'_, Message>> {
        if let Some(log) = &self.log {
            return Some(log_sheet(log));
        }
        if let Some(s) = self.driver_sheet() {
            return Some(s);
        }
        if let Some(s) = self.firmware_sheet() {
            return Some(s);
        }
        if self.device().is_none() {
            return Some(self.problem_sheet());
        }
        let d = self.device()?;
        if let Some(s) = self.standing_sheet(d) {
            return Some(s);
        }
        if let Some(name) = &self.save_as {
            return Some(save_as_sheet(name));
        }
        self.confirm_sheet(d)
    }

    pub(super) fn driver_sheet(&self) -> Option<Element<'_, Message>> {
        if let Some(v) = &self.older {
            return Some(card(
                Icon::Refresh,
                "Driver is older than this window".into(),
                format!("Driver {v} has been running since before the update. This window is {}.", env!("CARGO_PKG_VERSION")),
                None,
                act(primary("Restart driver", Some(Message::Driver(DriverMsg::Restart))), "Sound does not stop."),
            ));
        }
        self.lost.as_ref()?;
        // A driver that went away while a card was shown: the window keeps
        // the last state under this sheet.
        Some(card(
            Icon::Refresh,
            "Driver is not running".into(),
            "The window waits for it and connects by itself. Start it with systemctl --user start audient-desk.".into(),
            None,
            act(primary("Start driver", Some(Message::Driver(DriverMsg::Restart))), "Sound does not stop."),
        ))
    }

    /// No card in use: the reason from the daemon (spec §8.9).
    pub(super) fn problem_sheet(&self) -> Element<'_, Message> {
        let problem = self.status.as_ref().and_then(|s| s.problems.first().cloned()).unwrap_or(Problem::NotFound);
        let title = problem.title();
        match problem {
            Problem::NotFound => card(
                Icon::Unplugged,
                title,
                "No Audient iD interface is connected over USB.".into(),
                None,
                act(primary("Scan again", Some(Message::Rescan)), "Connects by itself when you plug it in."),
            ),
            Problem::NoAccess => card(
                Icon::Lock,
                title,
                "The interface is connected, but this user may not open it. Install the udev rule:".into(),
                Some(
                    container(theme::mono("audient-desk udev install"))
                        .padding([5, 8])
                        .width(Length::Fill)
                        .style(|_| theme::framed(Some(WELL), LINE, 4.0))
                        .into(),
                ),
                primary("Copy command", Some(Message::Copy("audient-desk udev install".into()))),
            ),
            Problem::UsedBy { process, pid } => card(
                Icon::Grid,
                title,
                format!("{process} (pid {pid}) is writing to the interface. audient-desk stopped writing so the two do not fight."),
                None,
                act(primary(format!("Quit {process}"), Some(Message::QuitProcess(pid))), "State is written again after it exits."),
            ),
            Problem::InVirtualMachine => card(
                Icon::Vm,
                title,
                "The interface left this system, most likely passed to a VM. Sound keeps working there.".into(),
                None,
                act(secondary("Scan again", Some(Message::Rescan)), "State is written again when it returns."),
            ),
            Problem::Stopped => stopped("The interface"),
            Problem::UpdateMode => {
                let ask = |a| Some(Message::Firmware(FwMsg::Ask(a)));
                card(
                    Icon::Usb,
                    title,
                    "The interface plays no sound until it restarts. Install the firmware again, or restart it with the firmware it has."
                        .into(),
                    None,
                    row![
                        primary("Install firmware", ask(FwAction::Update { version: None, untested: false })),
                        secondary("From file…", Some(Message::Firmware(FwMsg::PickFile))),
                        secondary("Restart normally", ask(FwAction::Restart)),
                    ]
                    .spacing(8)
                    .into(),
                )
            }
        }
    }

    /// A card audient-desk must not write to (spec §8.9).
    pub(super) fn standing_sheet<'a>(&'a self, d: &'a DeviceStatus) -> Option<Element<'a, Message>> {
        if let CardState::Halted { .. } = &d.state {
            return Some(stopped(&d.name));
        }
        if self.meters_only {
            return None;
        }
        let meters = || primary("Show meters only", Some(Message::MetersOnly));
        Some(match &d.standing {
            Standing::Ok => return None,
            Standing::ProfileMismatch { problems } => card(
                Icon::Warning,
                "Profile does not match the device".into(),
                format!("{}. Nothing is written to it. Meters work.", problems.join("; ")),
                None,
                meters(),
            ),
            Standing::FirmwareUntested { version } => {
                let tested = self.profile.as_ref().and_then(|p| p.file.device.tested_firmware.last().cloned());
                let also = tested.map(|t| format!(" {t} is tested.")).unwrap_or_default();
                card(
                    Icon::Usb,
                    "Update the firmware to use the mixer".into(),
                    format!("Firmware {version} is not tested with audient-desk, so it writes nothing to the interface.{also}"),
                    None,
                    act(primary("Update", Some(Message::GoUpdate)), "Sound stops for about a minute."),
                )
            }
        })
    }

    pub(super) fn confirm_sheet<'a>(&'a self, d: &'a DeviceStatus) -> Option<Element<'a, Message>> {
        let p = self.profile.as_deref()?;
        let c = self.confirm.as_ref()?;
        let cancel = || secondary("Cancel", Some(Message::Confirm(false)));
        Some(match c {
            Confirm::Knob { output, source, lowered } => {
                let def = p.output(output);
                let name = def.map(|o| o.label.clone()).unwrap_or_default();
                let hw = def.map(|o| o.hw_name.clone()).unwrap_or_default();
                let words = model::source_words(p, &d.desk, source);
                let (b, ok) = match source {
                    OutSource::Mix(_) => (
                        format!("{words} goes straight to {hw}. Loudness is then set only by the {words} master."),
                        format!("Play {words}"),
                    ),
                    OutSource::Direct(_) => (
                        format!("{words} goes straight to {hw}. Loudness is then set only by the app that plays it."),
                        "Play direct".into(),
                    ),
                    OutSource::Sides(..) => (
                        format!(
                            "{words} go straight to {hw}. A side that is not Main mix is as loud as its mix master or the app that plays it."
                        ),
                        "Play them".into(),
                    ),
                };
                let note = match (source, lowered) {
                    (OutSource::Mix(m), Some(db)) => {
                        let cur = d.desk.mix_idx(m).map(|k| d.desk.mixes[k].master).unwrap_or(0.0);
                        change(fmt::level(cur), fmt::db(*db), format!("{words} master, lowered to the current volume"))
                    }
                    _ => change(String::new(), String::new(), "Nothing lowers it for you.".into()),
                };
                card(
                    Icon::Knob,
                    format!("{name} will bypass the volume knob"),
                    b,
                    Some(note),
                    right_actions(vec![cancel(), primary(ok, Some(Message::Confirm(true)))]),
                )
            }
            Confirm::PresetKnob { name, output } => {
                let out = p.output(output).map(|o| o.label.clone()).unwrap_or_else(|| output.clone());
                card(
                    Icon::Knob,
                    format!("{name} makes {out} bypass the volume knob"),
                    "The knob, Mute speakers and Quieter no longer change what it plays.".into(),
                    Some(change(String::new(), String::new(), "Nothing lowers it for you.".into())),
                    right_actions(vec![cancel(), primary("Load preset", Some(Message::Confirm(true)))]),
                )
            }
            Confirm::Unmute { name } => card(
                Icon::Sound,
                format!("{name} turns Mute speakers off"),
                "The speakers are muted now. They stay muted unless you choose to un-mute.".into(),
                Some(change("on".into(), "off".into(), "Mute speakers".into())),
                right_actions(vec![
                    cancel(),
                    secondary("Load, keep muted", Some(Message::ConfirmAlt)),
                    primary("Load and un-mute", Some(Message::Confirm(true))),
                ]),
            ),
            Confirm::Reset => card(
                Icon::Refresh,
                "Reset to the first-run state?".into(),
                "Mixes, outputs and names are cleared. Volume is left alone. Undo brings it back.".into(),
                None,
                right_actions(vec![cancel(), primary("Reset", Some(Message::Confirm(true)))]),
            ),
        })
    }

    /// Changed outside audient-desk: in the status line's place.
    pub(super) fn outside_banner<'a>(&'a self, what: &'a str) -> Element<'a, Message> {
        let b = |label: &'a str, m: Message| button(theme::t(label).font(UI5)).padding([3, 10]).style(theme::btn).on_press(m);
        container(
            row![
                theme::led(theme::Led::Warn),
                theme::t("Changed outside audient-desk").font(UI6),
                theme::t(what).color(TX2),
                Space::new().width(Length::Fill),
                b("Restore", Message::Restore),
                b("Accept", Message::Accept),
            ]
            .spacing(10)
            .align_y(Alignment::Center),
        )
        .padding([0, 10])
        .height(36)
        .width(Length::Fill)
        .center_y(36)
        .style(|_| iced::widget::container::Style {
            border: Border { color: NOTE_LINE, width: 1.0, radius: 0.0.into() },
            ..theme::fill(NOTE_BG, 0.0)
        })
        .into()
    }
}

fn stopped<'a>(device: &str) -> Element<'a, Message> {
    card(
        Icon::Unplugged,
        Problem::Stopped.title(),
        format!("{device} did not answer a request. audient-desk sends nothing to it until it is plugged in again."),
        None,
        theme::t("Replug its USB cable.").color(TX).into(),
    )
}

fn save_as_sheet(name: &str) -> Element<'_, Message> {
    let ok = !name.trim().is_empty();
    container(
        column![
            title("Save preset as"),
            text_input("Name", name)
                .id(EDIT_FIELD)
                .on_input(|t| Message::Preset(PresetMsg::SaveAs(Some(t))))
                .on_submit(Message::Preset(PresetMsg::SaveAsDone))
                .size(13)
                .padding([6, 8]),
            right_actions(vec![
                secondary("Cancel", Some(Message::Preset(PresetMsg::SaveAs(None)))),
                primary("Save", ok.then_some(Message::Preset(PresetMsg::SaveAsDone)))
            ]),
        ]
        .spacing(12),
    )
    .width(420)
    .padding(iced::Padding { top: 22.0, right: 24.0, bottom: 20.0, left: 24.0 })
    .style(|_| theme::floating(PANEL, 10.0))
    .into()
}

fn log_sheet(log: &iced::widget::text_editor::Content) -> Element<'_, Message> {
    use iced::widget::text_editor;
    // A read-only editor: the text can be selected and copied, not changed.
    let body = text_editor(log)
        .on_action(|x| Message::Driver(DriverMsg::LogAction(x)))
        .font(MONO)
        .size(12)
        .height(520)
        .wrapping(text::Wrapping::None)
        .padding(10)
        .style(|_, _| text_editor::Style {
            background: WELL.into(),
            border: Border { color: LINE, width: 1.0, radius: 6.0.into() },
            placeholder: TX3,
            value: TX,
            selection: theme::alpha(theme::MIX[1], 0.4),
        });
    container(
        column![
            row![
                title("Driver log"),
                Space::new().width(Length::Fill),
                secondary("Copy all", Some(Message::Driver(DriverMsg::CopyLog))),
                secondary("Close", Some(Message::Driver(DriverMsg::CloseLog)))
            ]
            .spacing(8)
            .align_y(Alignment::Center),
            body,
        ]
        .spacing(12),
    )
    .width(Length::Fill)
    .max_width(1000)
    .padding(20)
    .style(|_| theme::floating(PANEL, 10.0))
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ipc::Status;
    use crate::ui::link::Incoming;
    use crate::ui::state::tests::device;

    #[test]
    fn covered_says_what_sheet_draws() {
        let p = crate::profile::by_model("id14mk2").unwrap();
        let with = |d: DeviceStatus| {
            let mut app = App::detached();
            let _ = app.update(Message::Daemon(Incoming::Status(Status { device: Some(Box::new(d)), ..Default::default() })));
            app
        };
        let mut cases = vec![("no card", App::detached(), true), ("a card", with(device(&p)), false)];
        let untested = Standing::FirmwareUntested { version: "9.9.9".into() };
        cases.push(("untested firmware", with(DeviceStatus { standing: untested.clone(), ..device(&p) }), true));
        let mut app = with(DeviceStatus { standing: untested, ..device(&p) });
        app.meters_only = true;
        cases.push(("meters only", app, false));
        let mut app = with(device(&p));
        app.confirm = Some(Confirm::Unmute { name: "Streaming".into() });
        cases.push(("a question", app, true));
        let mut app = with(device(&p));
        app.log = Some(iced::widget::text_editor::Content::with_text("a line"));
        cases.push(("the log", app, true));
        let mut app = with(device(&p));
        app.save_as = Some(String::new());
        cases.push(("save as", app, true));
        let mut app = with(device(&p));
        app.fw_confirm = Some(FwAction::Revert);
        cases.push(("firmware question", app, true));
        let mut app = with(device(&p));
        let _ = app.update(Message::Daemon(Incoming::Lost("gone".into())));
        cases.push(("driver lost", app, true));
        for (name, app, covered) in cases {
            assert_eq!(app.covered(), covered, "{name}");
            assert_eq!(app.sheet().is_some(), covered, "{name}: the sheet");
        }
    }
}
