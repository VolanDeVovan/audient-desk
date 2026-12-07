//! Firmware: the check, the question and the update.

use iced::Task;

use super::*;

impl App {
    pub(super) fn firmware_update(&mut self, m: FwMsg) -> Task<Message> {
        match m {
            FwMsg::Check => {
                self.fw_checking = true;
                // The result comes in the status; an error lands as usual.
                return self.send_then(Req::FirmwareCheck, |_| Message::Firmware(FwMsg::Checked));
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
                    |p| p.map_or(Message::Nothing, |p| Message::Firmware(FwMsg::Ask(FwAction::File(p)))),
                );
            }
            FwMsg::Go => {
                let req = match self.fw_confirm.take() {
                    Some(FwAction::Update { version, untested }) => Req::FirmwareUpdate { version, file: None, untested },
                    // A file of a version audient-desk has not tested is
                    // installed only with the warning shown, which the
                    // confirmation does.
                    Some(FwAction::File(f)) => Req::FirmwareUpdate { version: None, file: Some(f), untested: true },
                    Some(FwAction::Revert) => Req::FirmwareRevert,
                    Some(FwAction::Restart) => Req::FirmwareRestart,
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
}
