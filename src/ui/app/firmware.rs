//! Firmware in the window (spec §6.5, §8.5): the lines on the Device page,
//! the confirmation, and the sheet while an update runs.

use iced::widget::{Space, button, column, container, progress_bar, row};
use iced::{Alignment, Element, Length};

use super::device::action;
use super::*;
use crate::firmware::dfu::Stage;
use crate::ipc::{FirmwareJob, FirmwareTask};
use crate::ui::theme::{MONO, OK, RAISED};

/// What the user asked for, before they confirm it.
#[derive(Debug, Clone, PartialEq)]
pub enum FwAction {
    Update { version: Option<String>, untested: bool },
    File(String),
    Revert,
    Restart,
}

#[derive(Debug, Clone)]
pub enum FwMsg {
    Check,
    Checked,
    Ask(FwAction),
    PickFile,
    Go,
    Dismiss,
}

fn fw(m: FwMsg) -> Message {
    Message::Firmware(m)
}

fn sheet<'a>(title: String, lines: Vec<Element<'a, Message>>, actions: Vec<Element<'a, Message>>) -> Element<'a, Message> {
    let mut c = column![
        container(theme::icon(Icon::Usb, WARN, 20.0)).center(40).style(|_| theme::fill(RAISED, 8.0)),
        Space::new().height(6),
        iced::widget::text(title).size(17).font(UI6).color(TX),
    ]
    .spacing(8);
    for l in lines {
        c = c.push(l);
    }
    let mut r = row![Space::new().width(Length::Fill)].spacing(8);
    for a in actions {
        r = r.push(a);
    }
    container(c.push(Space::new().height(6)).push(r))
        .width(440)
        .padding(iced::Padding { top: 22.0, right: 24.0, bottom: 20.0, left: 24.0 })
        .style(|_| theme::floating(PANEL, 10.0))
        .into()
}

fn btn<'a>(label: &'a str, msg: Message, primary: bool) -> Element<'a, Message> {
    button(theme::t(label).font(UI6)).padding([7, 14]).style(if primary { theme::btn_primary } else { theme::btn }).on_press(msg).into()
}

fn line<'a>(s: impl iced::widget::text::IntoFragment<'a>) -> Element<'a, Message> {
    theme::t(s).color(TX2).into()
}

impl App {
    pub(super) fn firmware_update(&mut self, m: FwMsg) -> Task<Message> {
        match m {
            FwMsg::Check => {
                self.fw_checking = true;
                // The result comes in the status; an error lands as usual.
                return self.send_then(Req::FirmwareCheck { device: self.dev() }, |_| fw(FwMsg::Checked));
            }
            FwMsg::Checked => self.fw_checking = false,
            FwMsg::Ask(a) => {
                self.fw_confirm = Some(a);
                // A finished job's sheet would hide the question.
                if self.status.as_ref().and_then(|s| s.firmware.as_ref()).is_some_and(|j| !j.running) {
                    return self.send(Req::FirmwareDismiss);
                }
            }
            FwMsg::PickFile => {
                return Task::perform(
                    async {
                        let f = rfd::AsyncFileDialog::new().add_filter("Firmware", &["img", "bin"]).pick_file().await?;
                        Some(f.path().display().to_string())
                    },
                    |p| p.map_or(Message::Done(Ok(())), |p| fw(FwMsg::Ask(FwAction::File(p)))),
                );
            }
            FwMsg::Go => {
                let req = match self.fw_confirm.take() {
                    Some(FwAction::Update { version, untested }) => {
                        Req::FirmwareUpdate { device: self.dev(), version, file: None, untested }
                    }
                    // A file of a version audient-desk has not tested is
                    // installed only with the warning shown, which the
                    // confirmation does.
                    Some(FwAction::File(f)) => Req::FirmwareUpdate { device: self.dev(), version: None, file: Some(f), untested: true },
                    Some(FwAction::Revert) => Req::FirmwareRevert { device: self.dev() },
                    Some(FwAction::Restart) => Req::FirmwareRestart { device: self.dev() },
                    None => return Task::none(),
                };
                return self.send(req);
            }
            FwMsg::Dismiss => {
                self.fw_confirm = None;
                return self.send(Req::FirmwareDismiss);
            }
        }
        Task::none()
    }

    /// The firmware lines of the Interface group.
    pub(super) fn firmware_lines<'a>(&'a self, p: &'a Profile, d: &'a DeviceStatus) -> Element<'a, Message> {
        let f = &d.firmware_update;
        let tested = p.file.device.tested_firmware.contains(&d.firmware);
        let mut head = row![
            theme::mono(d.firmware.clone()),
            theme::t(if tested { "tested" } else { "not tested" }).color(if tested { OK } else { WARN }),
        ]
        .spacing(8)
        .align_y(Alignment::Center);
        if f.checked && f.update.is_none() {
            head = head.push(theme::t("· up to date").color(TX2));
        }
        let mut c = column![head].spacing(6);
        if let Some(u) = &f.update {
            c = c.push(
                row![
                    theme::t(format!("{} is available", u.version)).color(WARN),
                    Space::new().width(Length::Fill),
                    action("Update", Some(fw(FwMsg::Ask(FwAction::Update { version: Some(u.version.clone()), untested: false })))),
                ]
                .align_y(Alignment::Center),
            );
            if !u.changelog.is_empty() {
                c = c.push(theme::t(u.changelog.clone()).color(TX2));
            }
        }
        if let Some(u) = &f.untested {
            c = c.push(
                row![
                    theme::t(format!("{} is not yet tested", u.version)).color(TX2),
                    Space::new().width(Length::Fill),
                    action(
                        "Install untested…",
                        Some(fw(FwMsg::Ask(FwAction::Update { version: Some(u.version.clone()), untested: true })))
                    ),
                ]
                .align_y(Alignment::Center),
            );
        }
        if let Some(e) = &f.error {
            c = c.push(theme::t(e.clone()).color(WARN));
        }
        c.push(
            row![
                action(if self.fw_checking { "Checking…" } else { "Check for updates" }, (!self.fw_checking).then(|| fw(FwMsg::Check))),
                action("From file…", Some(fw(FwMsg::PickFile))),
                // With the other actions, last; in a narrow column it wraps.
                action("Factory…", Some(fw(FwMsg::Ask(FwAction::Revert)))),
            ]
            .spacing(6)
            .wrap()
            .vertical_spacing(6),
        )
        .padding([6, 0])
        .into()
    }

    /// The running or finished update, or the question before one.
    pub(super) fn firmware_sheet(&self) -> Option<Element<'_, Message>> {
        if let Some(job) = self.status.as_ref().and_then(|s| s.firmware.as_ref()) {
            return Some(job_sheet(job, self.profile.as_deref()));
        }
        let a = self.fw_confirm.as_ref()?;
        let (title, what, go) = match a {
            FwAction::Update { version, untested } => (
                match version {
                    Some(v) => format!("Install firmware {v}?"),
                    None => "Install the firmware?".to_string(),
                },
                if *untested {
                    "audient-desk has not tested this version: with it the mixer only shows meters and writes nothing."
                } else {
                    "The newest firmware audient-desk is tested with."
                },
                "Install",
            ),
            FwAction::File(path) => (
                format!(
                    "Install firmware from {}?",
                    std::path::Path::new(path).file_name().map(|n| n.to_string_lossy()).unwrap_or_default()
                ),
                "A version audient-desk has not tested leaves the mixer showing meters only.",
                "Install",
            ),
            FwAction::Revert => (
                "Revert to the factory firmware?".to_string(),
                "This deletes the firmware update. The interface then runs the firmware it left the factory with, which may be older.",
                "Revert",
            ),
            FwAction::Restart => {
                ("Restart the interface?".to_string(), "It leaves firmware update mode and runs the firmware it has.", "Restart")
            }
        };
        Some(sheet(
            title,
            vec![line(what), line("The interface plays no sound for about a minute while it restarts. Do not unplug it.")],
            vec![btn("Cancel", fw(FwMsg::Dismiss), false), btn(go, fw(FwMsg::Go), true)],
        ))
    }
}

fn job_sheet<'a>(job: &'a FirmwareJob, profile: Option<&Profile>) -> Element<'a, Message> {
    let doing = match &job.task {
        FirmwareTask::Update { version: Some(v) } => format!("Installing firmware {v}"),
        FirmwareTask::Update { version: None } => "Installing firmware".into(),
        FirmwareTask::Revert => "Reverting to the factory firmware".into(),
        FirmwareTask::Restart => "Restarting the interface".into(),
    };
    match &job.outcome {
        None => {
            let (what, frac) = match &job.stage {
                Some(Stage::Writing { done, total }) => ("Writing", *done as f32 / (*total).max(1) as f32),
                Some(Stage::Checking { done, total }) => ("Checking what was written", *done as f32 / (*total).max(1) as f32),
                Some(Stage::Downloading) => ("Downloading", 0.0),
                Some(Stage::Entering) => ("Switching to update mode", 0.0),
                Some(Stage::Reverting) => ("Deleting the update", 1.0),
                Some(Stage::Restarting) => ("Restarting", 1.0),
                None => ("Starting", 0.0),
            };
            sheet(
                doing,
                vec![
                    line(what),
                    progress_bar(0.0..=1.0, frac).girth(6).into(),
                    theme::t(format!("Do not unplug the {}.", job.name)).color(WARN).into(),
                ],
                vec![],
            )
        }
        Some(Ok(v)) => {
            sheet("Done".into(), vec![line(format!("The {} runs firmware {v}.", job.name))], vec![btn("Close", fw(FwMsg::Dismiss), true)])
        }
        Some(Err(e)) => {
            // An interrupted write leaves the factory image running
            // (spec §6.5): installing again or keeping it are both safe.
            // A card that stopped answering takes nothing more until it
            // is replugged: no second try from here.
            if job.hung {
                return sheet(
                    format!("{doing} failed"),
                    vec![
                        theme::t(e.clone()).font(MONO).color(TX2).into(),
                        theme::t(format!("The {} stopped responding. Unplug its USB cable and plug it in again.", job.name))
                            .color(WARN)
                            .into(),
                    ],
                    vec![btn("Close", fw(FwMsg::Dismiss), true)],
                );
            }
            // The same source again: the file, or the index version.
            let retry = match (&job.task, &job.file) {
                (FirmwareTask::Update { .. }, Some(f)) => Some(fw(FwMsg::Ask(FwAction::File(f.clone())))),
                (FirmwareTask::Update { version }, None) => {
                    let tested = version.as_ref().is_some_and(|v| profile.is_some_and(|p| p.tested_firmware(v)));
                    Some(fw(FwMsg::Ask(FwAction::Update { version: version.clone(), untested: !tested })))
                }
                _ => None,
            };
            let mut actions =
                vec![btn("Close", fw(FwMsg::Dismiss), false), btn("Revert to factory", fw(FwMsg::Ask(FwAction::Revert)), false)];
            if let Some(r) = retry {
                actions.push(btn("Try again", r, true));
            }
            sheet(format!("{doing} failed"), vec![theme::t(e.clone()).color(TX2).into()], actions)
        }
    }
}
