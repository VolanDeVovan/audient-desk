//! The status line (spec §8.1).

use super::*;

impl App {
    pub(super) fn status_bar(&self) -> Element<'_, Message> {
        // Changed outside takes the status line's place (spec §8.9).
        if let Some(d) = self.device()
            && let Some(what) = &d.changed_outside
            && self.lost.is_none()
        {
            return self.outside_banner(what);
        }
        let sep = || container(Space::new()).width(1).height(12).style(|_| theme::fill(theme::LINE2, 0.0));
        let mut left = row![].spacing(10).align_y(Alignment::Center);
        let (led, what) = match (&self.lost, self.device()) {
            (Some(_), _) if self.older.is_some() => (theme::Led::Warn, "Driver is older than this window".to_string()),
            (Some(why), _) => (theme::Led::Bad, format!("Driver not reachable: {why}")),
            (None, Some(d)) => match &d.state {
                CardState::Ok => (theme::Led::On, "Driver running".to_string()),
                CardState::ReadOnly { reason } => (theme::Led::Warn, format!("Read-only: {reason}")),
                CardState::Halted { .. } => (theme::Led::Bad, "Interface stopped responding".to_string()),
            },
            (None, None) => (theme::Led::Warn, "Driver running · waiting for an interface".to_string()),
        };
        left = left.push(row![theme::led(led), theme::t(what)].spacing(7).align_y(Alignment::Center));
        if self.lost.is_none()
            && let Some(c) = self.device().and_then(|d| d.clock.as_ref())
        {
            left = left.push(sep()).push(theme::t(model::clock_line(c)));
            if let Some(msg) = &c.message {
                left = left.push(sep()).push(
                    row![theme::led(theme::Led::Warn), theme::t(msg.text(self.narrow())).color(WARN)].spacing(7).align_y(Alignment::Center),
                );
            }
        }
        let right = if let Some((e, _)) = &self.error {
            theme::t(e.clone()).color(theme::CLIP)
        } else if let Some((p, _)) = &self.panel {
            theme::t(p.clone()).color(TX2)
        } else if let Some(b) = self.device().and_then(|d| d.broken_state.as_ref())
            && self.lost.is_none()
        {
            // The first run alone does not say why it came back (spec §5.5).
            theme::t(format!("Saved settings were unreadable, kept as {}", file_name(b))).color(WARN)
        } else if let (Some(d), Some(p)) = (self.device(), &self.profile)
            && self.lost.is_none()
        {
            match d.pipewire.as_ref().and_then(|pw| model::pipewire_hint(p, &d.desk, pw)) {
                Some(h) => theme::t(h).color(WARN),
                None => theme::t(match self.page {
                    Page::Mixer => model::hint(p, &d.desk, self.editing),
                    Page::Inputs => "A name here is also the name apps see in the system".into(),
                    Page::Device => format!("Config: {}", config_dir()),
                })
                .color(TX2),
            }
        } else {
            theme::t("")
        };
        container(row![left, Space::new().width(Length::Fill), right].align_y(Alignment::Center))
            .padding([0, 10])
            .height(26)
            .width(Length::Fill)
            .center_y(26)
            .style(|_| theme::fill(PANEL, 0.0))
            .into()
    }
}

/// Where the settings live, with the home folder as `~`.
fn config_dir() -> String {
    let dir = crate::runtime::config_dir();
    match std::env::var_os("HOME").and_then(|h| dir.strip_prefix(h).ok().map(|r| r.to_path_buf())) {
        Some(rest) => format!("~/{}", rest.display()),
        None => dir.display().to_string(),
    }
}

/// The file's own name: the folder is in the Device page's hint.
fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}
