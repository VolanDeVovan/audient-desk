//! What covers the mixer: the error states of spec §8.9, confirmations,
//! Save as, the log; the Changed outside bar; and the first run (§8.8),
//! which takes the whole window.

use iced::widget::{Space, button, column, container, row, scrollable, text, text_input};
use iced::{Alignment, Border, Element, Length};

use super::mixer::out_icon;
use super::*;
use crate::access::Standing;
use crate::desk::OutSource;
use crate::desk::firstrun::{self, Connected, HearSelf};
use crate::ipc::Problem;
use crate::profile::{InputKind, OutKind};
use crate::ui::model::OutIcon;
use crate::ui::theme::{CTL_H, DARK, LINE2, MONO, NOTE_BG, NOTE_LINE, RAISED, WELL};

/// The first-run answers while the user gives them.
#[derive(Debug, Clone)]
pub struct Wizard {
    pub step: u8,
    pub speakers: bool,
    pub second_speakers: bool,
    pub headphones: bool,
    /// Analogue inputs: key, ticked, name.
    pub mics: Vec<(String, bool, String)>,
    /// `None` until the user picks; the suggestion stands in.
    pub hear: Option<HearSelf>,
}

#[derive(Debug, Clone)]
pub enum WizardMsg {
    Step(u8),
    Speakers(bool),
    SecondSpeakers(bool),
    Headphones(bool),
    Mic(usize, bool),
    MicName(usize, String),
    Hear(HearSelf),
    Write,
}

impl Wizard {
    pub fn new(p: &Profile) -> Wizard {
        let mics =
            p.file.inputs.iter().filter(|i| i.kind == InputKind::Analogue).map(|i| (i.key.clone(), false, i.label.clone())).collect();
        Wizard { step: 1, speakers: true, second_speakers: false, headphones: true, mics, hear: None }
    }

    pub fn connected(&self) -> Connected {
        Connected {
            speakers: self.speakers,
            second_speakers: self.second_speakers,
            headphones: self.headphones,
            mics: self.mics.iter().filter(|m| m.1).map(|m| (m.0.clone(), m.2.trim().to_string())).collect(),
        }
    }

    pub fn hear(&self) -> HearSelf {
        self.hear.unwrap_or_else(|| firstrun::suggest(&self.connected()))
    }
}

// ---- the parts of a sheet ---------------------------------------------------

/// The 40 px box with the sheet's icon, in the warning color.
fn big_icon<'a>(i: Icon) -> Element<'a, Message> {
    container(theme::icon(i, WARN, 20.0)).center(40).style(|_| theme::fill(RAISED, 8.0)).into()
}

fn title<'a>(s: impl text::IntoFragment<'a>) -> Element<'a, Message> {
    text(s).size(17).line_height(text::LineHeight::Absolute(24.0.into())).font(UI6).color(TX).into()
}

fn body<'a>(s: impl text::IntoFragment<'a>) -> Element<'a, Message> {
    theme::t(s).color(TX2).into()
}

fn primary<'a>(label: impl text::IntoFragment<'a>, msg: Option<Message>) -> Element<'a, Message> {
    button(theme::t(label).font(UI6).wrapping(text::Wrapping::None)).padding([7, 14]).style(theme::btn_primary).on_press_maybe(msg).into()
}

fn secondary<'a>(label: impl text::IntoFragment<'a>, msg: Option<Message>) -> Element<'a, Message> {
    button(theme::t(label).font(UI5).wrapping(text::Wrapping::None)).padding([7, 14]).style(theme::btn).on_press_maybe(msg).into()
}

/// An action with the line that says what it does.
fn act<'a>(button: Element<'a, Message>, note: &'a str) -> Element<'a, Message> {
    row![button, theme::t(note).color(TX2)].spacing(10).align_y(Alignment::Center).into()
}

/// A number change in a well: `0.0 → −24.0 dB` and what it is.
fn change<'a>(from: String, to: String, what: String) -> Element<'a, Message> {
    let mut r = row![].spacing(8).align_y(Alignment::Center);
    if !from.is_empty() {
        r = r.push(theme::mono(from)).push(theme::t("→").color(TX3)).push(theme::mono(to));
    }
    container(r.push(theme::t(what).color(TX3))).padding([7, 10]).width(Length::Fill).style(|_| theme::framed(Some(WELL), LINE, 6.0)).into()
}

/// A sheet: icon, title, text, what else, the actions.
fn card<'a>(i: Icon, t: String, b: String, extra: Option<Element<'a, Message>>, actions: Element<'a, Message>) -> Element<'a, Message> {
    let mut c = column![big_icon(i), Space::new().height(6), title(t), body(b)].spacing(8);
    if let Some(e) = extra {
        c = c.push(e);
    }
    c = c.push(Space::new().height(6)).push(actions);
    container(c)
        .width(420)
        .padding(iced::Padding { top: 22.0, right: 24.0, bottom: 20.0, left: 24.0 })
        .style(|_| theme::floating(PANEL, 10.0))
        .into()
}

fn right_actions<'a>(v: Vec<Element<'a, Message>>) -> Element<'a, Message> {
    let mut r = row![Space::new().width(Length::Fill)].spacing(8);
    for e in v {
        r = r.push(e);
    }
    r.into()
}

impl App {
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

    fn driver_sheet(&self) -> Option<Element<'_, Message>> {
        if let Some(v) = &self.older {
            return Some(card(
                Icon::Refresh,
                "Driver is older than this window".into(),
                format!("Driver {v} has been running since before the update. This window is {}.", env!("CARGO_PKG_VERSION")),
                None,
                act(primary("Restart driver", Some(Message::RestartDriver)), "Sound does not stop."),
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
            act(primary("Start driver", Some(Message::RestartDriver)), "Sound does not stop."),
        ))
    }

    /// No card in use: the reason from the daemon (spec §8.9).
    fn problem_sheet(&self) -> Element<'_, Message> {
        let problems = self.status.as_ref().map(|s| s.problems.clone()).unwrap_or_default();
        match problems.into_iter().next() {
            None | Some(Problem::NotFound) => card(
                Icon::Unplugged,
                "Interface not found".into(),
                "No Audient iD interface is connected over USB.".into(),
                None,
                act(primary("Scan again", Some(Message::Rescan)), "Connects by itself when you plug it in."),
            ),
            Some(Problem::NoAccess { device }) => card(
                Icon::Lock,
                "No access to the interface".into(),
                format!("{device} is connected, but this user may not open it. Install the udev rule:"),
                Some(
                    container(theme::mono("audient-desk udev install"))
                        .padding([5, 8])
                        .width(Length::Fill)
                        .style(|_| theme::framed(Some(WELL), LINE, 4.0))
                        .into(),
                ),
                primary("Copy command", Some(Message::Copy("audient-desk udev install".into()))),
            ),
            Some(Problem::UsedBy { device, process, pid }) => card(
                Icon::Grid,
                format!("Interface is used by {process}"),
                format!("{process} (pid {pid}) is writing to {device}. audient-desk stopped writing so the two do not fight."),
                None,
                act(primary(format!("Quit {process}"), Some(Message::QuitProcess(pid))), "State is written again after it exits."),
            ),
            Some(Problem::InVirtualMachine { device }) => card(
                Icon::Vm,
                "Interface is in a virtual machine".into(),
                format!("{device} left this system, most likely passed to a VM. Sound keeps working there."),
                None,
                act(secondary("Scan again", Some(Message::Rescan)), "State is written again when it returns."),
            ),
            Some(Problem::Stopped { device }) => stopped(&device),
            Some(Problem::UpdateMode { device }) => {
                use super::firmware::{FwAction, FwMsg};
                let ask = |a| Some(Message::Firmware(FwMsg::Ask(a)));
                card(
                    Icon::Usb,
                    "Interface is in firmware update mode".into(),
                    format!(
                        "{device} plays no sound until it restarts. Install the firmware again, or restart it with the firmware it has."
                    ),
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
    fn standing_sheet<'a>(&'a self, d: &'a DeviceStatus) -> Option<Element<'a, Message>> {
        if let CardState::Halted { .. } = &d.state {
            return Some(stopped(&d.name));
        }
        if self.meters_only {
            return None;
        }
        let meters = || primary("Show meters only", Some(Message::MetersOnly));
        Some(match &d.standing {
            Standing::Ok => return None,
            Standing::UnknownModel | Standing::ProfileNotVerified => card(
                Icon::Question,
                "Profile not verified".into(),
                format!("{} has no profile checked on real hardware. Meters work. Nothing is written to it.", d.name),
                None,
                meters(),
            ),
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

    fn confirm_sheet<'a>(&'a self, d: &'a DeviceStatus) -> Option<Element<'a, Message>> {
        let p = self.profile.as_deref()?;
        let c = self.confirm.as_ref()?;
        let cancel = || secondary("Cancel", Some(Message::Confirm(false)));
        Some(match c {
            Confirm::Knob { op: Op::OutputSource { output, source, .. }, lowered } => {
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
                        change(fmt_db(cur), format!("{} dB", fmt_db(*db)), format!("{words} master, lowered to the current volume"))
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
            Confirm::Knob { .. } => return None,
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

    pub(super) fn wizard_update(&mut self, m: WizardMsg) -> Task<Message> {
        let Some(w) = &mut self.wizard else { return Task::none() };
        match m {
            WizardMsg::Step(s) => w.step = s,
            WizardMsg::Speakers(v) => w.speakers = v,
            WizardMsg::SecondSpeakers(v) => w.second_speakers = v,
            WizardMsg::Headphones(v) => w.headphones = v,
            WizardMsg::Mic(k, v) => {
                if let Some(m) = w.mics.get_mut(k) {
                    m.1 = v;
                }
            }
            WizardMsg::MicName(k, t) => {
                if let Some(m) = w.mics.get_mut(k) {
                    // A row that is off shows an empty field: a name typed
                    // there says the microphone is connected.
                    m.1 = true;
                    m.2 = t;
                }
            }
            WizardMsg::Hear(h) => w.hear = Some(h),
            WizardMsg::Write => {
                let Some(p) = &self.profile else { return Task::none() };
                let desk = firstrun::desk(p, &w.connected(), w.hear());
                return self.send(Req::FirstRun { device: self.dev(), desk });
            }
        }
        Task::none()
    }

    // ---- first run ----------------------------------------------------------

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
        let clock = d.clock.as_ref().map(|c| format!("{} · {}", crate::ipc::khz(c.rate), c.in_use.label())).unwrap_or_else(|| "—".into());
        let verified = if p.file.device.verified {
            row![theme::led(theme::Led::On), theme::t(format!("Verified on {}", p.file.device.name))]
        } else {
            row![theme::led(theme::Led::Warn), theme::t(format!("Not verified on {}", p.file.device.name))]
        };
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

fn fmt_db(db: f32) -> String {
    model::fmt_level(db)
}

fn stopped<'a>(device: &str) -> Element<'a, Message> {
    card(
        Icon::Unplugged,
        "Interface stopped responding".into(),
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
                .on_input(|t| Message::SaveAs(Some(t)))
                .on_submit(Message::SaveAsDone)
                .size(13)
                .padding([6, 8]),
            right_actions(vec![secondary("Cancel", Some(Message::SaveAs(None))), primary("Save", ok.then_some(Message::SaveAsDone))]),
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
    let body =
        text_editor(log).on_action(Message::LogAction).font(MONO).size(12).height(520).wrapping(text::Wrapping::None).padding(10).style(
            |_, _| text_editor::Style {
                background: WELL.into(),
                border: Border { color: LINE, width: 1.0, radius: 6.0.into() },
                placeholder: TX3,
                value: TX,
                selection: theme::alpha(theme::MIX[1], 0.4),
            },
        );
    container(
        column![
            row![
                title("Driver log"),
                Space::new().width(Length::Fill),
                secondary("Copy all", Some(Message::CopyLog)),
                secondary("Close", Some(Message::CloseLog))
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
        let label = w.mics.iter().position(|m| m.0 == *key).map(|i| format!("Mic {}", i + 1)).unwrap_or_default();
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
    for (k, (_, on, name)) in w.mics.iter().enumerate() {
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

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A connected card for tests: the iD14 MKII, written, nothing else.
    pub(crate) fn device(p: &Profile) -> DeviceStatus {
        DeviceStatus {
            id: "sim".into(),
            model: p.model().to_string(),
            name: p.file.device.name.clone(),
            firmware: "1.1.2".into(),
            serial: None,
            standing: Standing::Ok,
            state: CardState::Ok,
            desk: Desk::factory(p),
            first_run_done: true,
            preset: None,
            preset_changed: false,
            undo: None,
            redo: None,
            changed_outside: None,
            unverified_skipped: 0,
            clock: None,
            talkback_dropped: None,
            broken_state: None,
            pipewire: None,
            firmware_update: Default::default(),
        }
    }
}
