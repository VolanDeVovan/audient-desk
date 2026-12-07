//! Firmware in the window (spec §6.5, §8.5): the lines on the Device page,
//! the confirmation, and the sheet while an update runs.

use super::device::action;
use super::sheets::{body, primary, right_actions, secondary, sheet_box};
use super::*;
use crate::ipc::Stage;
use crate::ipc::{FirmwareJob, FirmwareTask};
use crate::ui::theme::{MONO, OK};
use iced::widget::{Space, column, progress_bar, row};
use iced::{Alignment, Element, Length};

fn fw(m: FwMsg) -> Message {
    Message::Firmware(m)
}

fn sheet<'a>(title: String, lines: Vec<Element<'a, Message>>, actions: Vec<Element<'a, Message>>) -> Element<'a, Message> {
    sheet_box(Icon::Usb, title, lines, right_actions(actions))
}

fn btn<'a>(label: &'a str, msg: Message, main: bool) -> Element<'a, Message> {
    if main { primary(label, Some(msg)) } else { secondary(label, Some(msg)) }
}

impl App {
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
            vec![body(what), body("The interface plays no sound for about a minute while it restarts. Do not unplug it.")],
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
            let what = job.stage.as_ref().map_or("Starting", Stage::words);
            // The stages after the write have no count of their own: the bar stays full.
            let frac = match &job.stage {
                Some(Stage::Reverting | Stage::Restarting) => 1.0,
                Some(s) => s.progress().unwrap_or(0.0),
                None => 0.0,
            };
            sheet(
                doing,
                vec![
                    body(what),
                    progress_bar(0.0..=1.0, frac).girth(6).into(),
                    theme::t(format!("Do not unplug the {}.", job.name)).color(WARN).into(),
                ],
                vec![],
            )
        }
        Some(Ok(v)) => {
            sheet("Done".into(), vec![body(format!("The {} runs firmware {v}.", job.name))], vec![btn("Close", fw(FwMsg::Dismiss), true)])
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
