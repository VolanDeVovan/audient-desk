//! The driver's unit, its log and PipeWire, from the Device page.

use iced::Task;

use super::*;

impl App {
    /// The driver is restarted, set to start at login, or its log shown.
    pub(super) fn driver_update(&mut self, m: DriverMsg) -> Task<Message> {
        match m {
            DriverMsg::Unit(u) => self.unit = Some(u),
            DriverMsg::StartAtLogin(on) => {
                return Task::perform(
                    async move { tokio::task::spawn_blocking(move || systemd::set_enabled(on)).await.unwrap_or_else(|e| Err(e.to_string())) },
                    done,
                )
                .chain(fetch_unit());
            }
            DriverMsg::Restart => {
                return Task::perform(
                    async move { tokio::task::spawn_blocking(crate::ipc::restart_driver).await.unwrap_or_else(|e| Err(e.to_string())) },
                    done,
                )
                .chain(fetch_unit());
            }
            DriverMsg::RestartPipeWire => {
                return Task::perform(
                    async { tokio::task::spawn_blocking(systemd::restart_pipewire).await.unwrap_or_else(|e| Err(e.to_string())) },
                    done,
                );
            }
            DriverMsg::ShowLog => {
                let u = self.unit.clone().unwrap_or_default();
                return Task::perform(
                    async move { tokio::task::spawn_blocking(move || systemd::log(&u)).await.unwrap_or_default() },
                    |x| Message::Driver(DriverMsg::Log(x)),
                );
            }
            DriverMsg::Log(t) => {
                let mut c = iced::widget::text_editor::Content::with_text(&t);
                // Open at the newest lines.
                c.perform(iced::widget::text_editor::Action::Move(iced::widget::text_editor::Motion::DocumentEnd));
                self.log = Some(c);
            }
            DriverMsg::LogAction(a) => {
                if let Some(c) = &mut self.log
                    && !a.is_edit()
                {
                    c.perform(a);
                }
            }
            DriverMsg::CopyLog => {
                if let Some(c) = &self.log {
                    return iced::clipboard::write(c.text());
                }
            }
            DriverMsg::CloseLog => self.log = None,
        }
        Task::none()
    }
}

pub(super) fn fetch_unit() -> Task<Message> {
    Task::perform(async { tokio::task::spawn_blocking(systemd::unit).await.unwrap_or_default() }, |x| Message::Driver(DriverMsg::Unit(x)))
}
