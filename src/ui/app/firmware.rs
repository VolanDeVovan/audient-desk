//! Firmware in the window (spec §6.5, §8.5): the offer on the Device page,
//! the confirmation, and the sheet while an update runs.

use super::*;
use iced::widget::{column, progress_bar, row};

use crate::firmware::dfu::Stage;
use crate::ipc::{FirmwareJob, FirmwareTask};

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

use super::device::action as small;

fn fw(m: FwMsg) -> Message {
    Message::Firmware(m)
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

    /// The firmware lines of the Interface section.
    pub(super) fn firmware_lines<'a>(&'a self, p: &'a Profile, d: &'a DeviceStatus) -> iced::widget::Column<'a, Message> {
        let f = &d.firmware_update;
        let tested = p.file.device.tested_firmware.contains(&d.firmware);
        let mut c = column![
            row![
                text(d.firmware.clone()).size(13),
                text(if tested { "tested" } else { "not tested with audient-desk" }).size(12).color(DIM)
            ]
            .spacing(8)
        ]
        .spacing(6);
        if let Some(u) = &f.update {
            c = c.push(text(format!("Firmware {} is available (you have {})", u.version, d.firmware)).size(13).color(widgets::AMBER));
            if !u.changelog.is_empty() {
                c = c.push(text(u.changelog.clone()).size(11).color(DIM));
            }
            c = c.push(small("Update", Some(fw(FwMsg::Ask(FwAction::Update { version: Some(u.version.clone()), untested: false })))));
        } else if f.checked {
            c = c.push(text("Up to date").size(12).color(DIM));
        }
        if let Some(u) = &f.untested {
            c = c.push(text(format!("{} is available, not yet tested with audient-desk", u.version)).size(12).color(DIM));
            c = c.push(small(
                "Install untested…",
                Some(fw(FwMsg::Ask(FwAction::Update { version: Some(u.version.clone()), untested: true }))),
            ));
        }
        if let Some(e) = &f.error {
            c = c.push(text(e.clone()).size(11).color(widgets::AMBER));
        }
        c.push(
            row![
                small(if self.fw_checking { "Checking…" } else { "Check for updates" }, (!self.fw_checking).then(|| fw(FwMsg::Check))),
                small("From file…", Some(fw(FwMsg::PickFile))),
            ]
            .spacing(6),
        )
        .push(small("Revert to factory firmware…", Some(fw(FwMsg::Ask(FwAction::Revert)))))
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
        Some(card(column![
            text(title).size(18),
            text(what).color(DIM),
            text("The interface plays no sound for about a minute while it restarts. Do not unplug it.").color(DIM),
            row![button(text("Cancel")).on_press(fw(FwMsg::Dismiss)), button(text(go)).on_press(fw(FwMsg::Go))].spacing(8),
        ]))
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
            let (line, frac) = match &job.stage {
                Some(Stage::Writing { done, total }) => ("Writing", *done as f32 / (*total).max(1) as f32),
                Some(Stage::Checking { done, total }) => ("Checking what was written", *done as f32 / (*total).max(1) as f32),
                Some(Stage::Downloading) => ("Downloading", 0.0),
                Some(Stage::Entering) => ("Switching to update mode", 0.0),
                Some(Stage::Reverting) => ("Deleting the update", 1.0),
                Some(Stage::Restarting) => ("Restarting", 1.0),
                None => ("Starting", 0.0),
            };
            card(column![
                text(doing).size(18),
                text(line).color(DIM),
                progress_bar(0.0..=1.0, frac).girth(6),
                text(format!("Do not unplug the {}.", job.name)).color(widgets::AMBER),
            ])
        }
        Some(Ok(v)) => card(column![
            text("Done").size(18),
            text(format!("The {} runs firmware {v}.", job.name)).color(DIM),
            button(text("Close")).on_press(fw(FwMsg::Dismiss)),
        ]),
        Some(Err(e)) => {
            // An interrupted write leaves the factory image running
            // (spec §6.5): installing again or keeping it are both safe.
            // A card that stopped answering takes nothing more until it
            // is replugged: no second try from here.
            if job.hung {
                return card(column![
                    text(format!("{doing} failed")).size(18),
                    text(e.clone()).color(DIM),
                    text(format!("The {} stopped responding. Unplug its USB cable and plug it in again.", job.name)).color(widgets::AMBER),
                    button(text("Close")).on_press(fw(FwMsg::Dismiss)),
                ]);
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
            card(column![
                text(format!("{doing} failed")).size(18),
                text(e.clone()).color(DIM),
                row![
                    button(text("Close")).on_press(fw(FwMsg::Dismiss)),
                    button(text("Try again")).on_press_maybe(retry),
                    button(text("Revert to factory firmware")).on_press(fw(FwMsg::Ask(FwAction::Revert))),
                ]
                .spacing(8),
            ])
        }
    }
}
