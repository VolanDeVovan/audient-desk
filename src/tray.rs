//! The tray icon (spec §8.7): a StatusNotifierItem in the daemon's
//! process, talking to the daemon over its own socket like any client.

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

use ksni::blocking::TrayMethods;
use ksni::menu::{CheckmarkItem, RadioGroup, RadioItem, StandardItem, SubMenu};
use ksni::{MenuItem, Orientation, ToolTip};

use crate::desk::fmt;
use crate::desk::ops::{Level, Op};
use crate::desk::{Desk, Knob, Listen, Origin, OutSource};
use crate::ipc::{Client, DeviceStatus, Encoding, Event, PresetInfo, Reply, Req};
use crate::profile::{self, OutKind};

/// Whether the tray offers `op`: on the real card only changes whose
/// writes are verified (spec §6.2); the simulator takes all.
fn offers(p: &profile::Profile, desk: &Desk, op: &Op) -> bool {
    crate::runtime::simulated() || crate::desk::image::op_verified(p, desk, op)
}

/// The four icons of spec §8.7.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Look {
    Normal,
    /// Quieter, or the speakers in mono / one side.
    Quieter,
    Muted,
    Disconnected,
}

impl Look {
    pub fn of(desk: Option<&Desk>) -> Look {
        let Some(d) = desk else { return Look::Disconnected };
        let m = &d.monitor;
        if m.cut {
            Look::Muted
        } else if m.dim_applied() || m.listen != Listen::Stereo {
            Look::Quieter
        } else {
            Look::Normal
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Look::Normal => "audient-desk-tray-normal",
            Look::Quieter => "audient-desk-tray-dim",
            Look::Muted => "audient-desk-tray-cut",
            Look::Disconnected => "audient-desk-tray-disconnected",
        }
    }
}

enum Cmd {
    Apply(Op),
    /// Wheel steps on the volume the knob changed last.
    Step(i32),
    Preset(String),
    OpenMixer,
    Quit,
    Refresh,
}

struct DeskTray {
    /// Scroll short of a whole notch, from hosts that send fine deltas.
    wheel: i32,
    device: Option<DeviceStatus>,
    /// A firmware update in progress, shown as a line of the menu (spec §6.5).
    job: Option<crate::ipc::FirmwareJob>,
    presets: Vec<PresetInfo>,
    tx: Sender<Cmd>,
}

impl DeskTray {
    fn send(&self, c: Cmd) {
        let _ = self.tx.send(c);
    }
}

/// The headphone output's key and the mix it plays.
fn phones(d: &DeviceStatus) -> Option<(String, Option<String>)> {
    let p = profile::by_model(&d.model)?;
    let o = p.file.outputs.iter().find(|o| o.kind == OutKind::Phones)?;
    let playing = d.desk.outputs.iter().find(|x| x.key == o.key).and_then(|x| match &x.source {
        OutSource::Mix(m) => Some(m.clone()),
        _ => None,
    });
    Some((o.key.clone(), playing))
}

impl ksni::Tray for DeskTray {
    fn id(&self) -> String {
        "audient-desk".into()
    }

    fn title(&self) -> String {
        "audient-desk".into()
    }

    fn icon_name(&self) -> String {
        Look::of(self.device.as_ref().map(|d| &d.desk)).icon().into()
    }

    fn icon_theme_path(&self) -> String {
        icon_dir().map(|d| d.display().to_string()).unwrap_or_default()
    }

    fn tool_tip(&self) -> ToolTip {
        let description = match &self.device {
            None => "No interface".to_string(),
            Some(d) => {
                let m = &d.desk.monitor;
                // A level not read since the card opened may not be what plays.
                let level = if m.level_origin == Origin::Unknown { "– –".into() } else { fmt::level(m.level) };
                let mut s = format!("Speakers {level}");
                if m.cut {
                    s += " · muted";
                } else if m.dim_applied() {
                    s += " · quieter";
                }
                if let Some(p) = &d.preset {
                    s += &format!("\nPreset {p}{}", if d.preset_changed { " (changed)" } else { "" });
                }
                s
            }
        };
        ToolTip {
            title: self.device.as_ref().map(|d| d.name.clone()).unwrap_or_else(|| "audient-desk".into()),
            description,
            ..Default::default()
        }
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        self.send(Cmd::OpenMixer);
    }

    fn secondary_activate(&mut self, _x: i32, _y: i32) {
        if let Some(d) = &self.device {
            self.send(Cmd::Apply(Op::Cut { on: !d.desk.monitor.cut }));
        }
    }

    fn scroll(&mut self, delta: i32, orientation: Orientation) {
        if orientation == Orientation::Vertical && delta != 0 {
            // Most hosts send ±120 per notch, some ±1 and some fine deltas
            // (15, 30): those add up to a notch before a step goes out.
            let steps = if delta.abs() == 1 {
                delta
            } else {
                self.wheel += delta;
                let s = self.wheel / 120;
                self.wheel -= s * 120;
                s
            };
            if steps != 0 {
                self.send(Cmd::Step(-steps));
            }
        }
    }

    fn menu_about_to_show(&mut self) {
        self.send(Cmd::Refresh);
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let mut items: Vec<MenuItem<Self>> = vec![
            StandardItem { label: "Open mixer".into(), activate: Box::new(|t: &mut Self| t.send(Cmd::OpenMixer)), ..Default::default() }
                .into(),
            MenuItem::Separator,
        ];
        if let Some(j) = self.job.as_ref().filter(|j| j.running) {
            items.insert(
                1,
                StandardItem {
                    label: format!("{} · do not unplug", j.stage.as_ref().map_or("Starting".into(), |s| s.line())),
                    enabled: false,
                    ..Default::default()
                }
                .into(),
            );
        } else if let Some(u) = self.device.as_ref().and_then(|d| d.firmware_update.update.as_ref()) {
            // The window's Device page has the changes and the Update button.
            items.insert(
                1,
                StandardItem {
                    label: format!("Firmware {} is available…", u.version),
                    activate: Box::new(|t: &mut Self| t.send(Cmd::OpenMixer)),
                    ..Default::default()
                }
                .into(),
            );
        }
        if let Some(d) = &self.device {
            let m = &d.desk.monitor;
            let (cut, dim) = (m.cut, m.dim);
            let profile = profile::by_model(&d.model);
            // As in the window: only what is verified on the card is offered.
            let offers = |op: &Op| profile.as_ref().is_some_and(|p| offers(p, &d.desk, op));
            items.push(
                CheckmarkItem {
                    label: "Mute speakers".into(),
                    checked: cut,
                    enabled: offers(&Op::Cut { on: !cut }),
                    activate: Box::new(move |t: &mut Self| t.send(Cmd::Apply(Op::Cut { on: !cut }))),
                    ..Default::default()
                }
                .into(),
            );
            items.push(
                CheckmarkItem {
                    label: "Quieter".into(),
                    // While Talk is on, Quieter is Talk's (protocol §9).
                    checked: m.dim_applied(),
                    enabled: !m.talkback && offers(&Op::Dim { on: !dim }),
                    activate: Box::new(move |t: &mut Self| t.send(Cmd::Apply(Op::Dim { on: !dim }))),
                    ..Default::default()
                }
                .into(),
            );
            if let (Some((out, playing)), Some(p)) = (phones(d), profile.clone()) {
                let keys: Vec<String> = d.desk.mixes.iter().map(|m| m.key.clone()).collect();
                let options = d
                    .desk
                    .mixes
                    .iter()
                    .enumerate()
                    .map(|(k, m)| RadioItem {
                        label: if d.desk.mix_empty(&p, k) { format!("{} (empty)", m.name) } else { m.name.clone() },
                        enabled: offers(&Op::OutputSource { output: out.clone(), source: OutSource::Mix(m.key.clone()), confirmed: false }),
                        ..Default::default()
                    })
                    .collect();
                let selected = playing.and_then(|m| keys.iter().position(|k| *k == m)).unwrap_or(usize::MAX);
                items.push(
                    SubMenu {
                        label: "Headphones play".into(),
                        submenu: vec![
                            RadioGroup {
                                selected,
                                select: Box::new(move |t: &mut Self, i| {
                                    if let Some(k) = keys.get(i) {
                                        t.send(Cmd::Apply(Op::OutputSource {
                                            output: out.clone(),
                                            source: OutSource::Mix(k.clone()),
                                            confirmed: false,
                                        }));
                                    }
                                }),
                                options,
                            }
                            .into(),
                        ],
                        ..Default::default()
                    }
                    .into(),
                );
            }
            if let Some(p) = profile.clone() {
                // Apps record: the mixes, the Computer pairs, Mics only.
                let mut keys: Vec<Option<String>> = Vec::new();
                let mut options = Vec::new();
                let mut option = |key: Option<String>, label: String| {
                    options.push(RadioItem { label, enabled: offers(&Op::Loopback { mix: key.clone() }), ..Default::default() });
                    keys.push(key);
                };
                for (k, m) in d.desk.mixes.iter().enumerate() {
                    option(Some(m.key.clone()), if d.desk.mix_empty(&p, k) { format!("{} (empty)", m.name) } else { m.name.clone() });
                }
                for x in d.desk.pairs.iter().filter(|x| p.computer_pair_codes(&x.key).is_some()) {
                    option(Some(x.key.clone()), x.name.clone());
                }
                option(None, "Mics only".into());
                let selected = keys.iter().position(|k| *k == d.desk.loopback).unwrap_or(usize::MAX);
                items.push(
                    SubMenu {
                        label: "Apps record".into(),
                        submenu: vec![
                            RadioGroup {
                                selected,
                                select: Box::new(move |t: &mut Self, i| {
                                    if let Some(k) = keys.get(i) {
                                        t.send(Cmd::Apply(Op::Loopback { mix: k.clone() }));
                                    }
                                }),
                                options,
                            }
                            .into(),
                        ],
                        ..Default::default()
                    }
                    .into(),
                );
                if p.file.clock.is_some() {
                    use crate::desk::Clock;
                    let clocks = [Clock::Internal, Clock::Optical];
                    let options = clocks
                        .iter()
                        .map(|c| {
                            // The preference; what runs and why, when they differ.
                            let note = d
                                .clock
                                .as_ref()
                                .filter(|s| *c == d.desk.clock && s.in_use != *c)
                                .and_then(|s| s.message.as_ref().map(|m| format!(" — {}", m.text(true))))
                                .unwrap_or_default();
                            RadioItem {
                                label: format!("{}{note}", c.label()),
                                enabled: offers(&Op::PreferredClock { clock: *c }),
                                ..Default::default()
                            }
                        })
                        .collect();
                    items.push(
                        SubMenu {
                            label: "Clock".into(),
                            submenu: vec![
                                RadioGroup {
                                    selected: clocks.iter().position(|c| *c == d.desk.clock).unwrap_or(0),
                                    select: Box::new(move |t: &mut Self, i| {
                                        if let Some(c) = clocks.get(i) {
                                            t.send(Cmd::Apply(Op::PreferredClock { clock: *c }));
                                        }
                                    }),
                                    options,
                                }
                                .into(),
                            ],
                            ..Default::default()
                        }
                        .into(),
                    );
                }
            }
            let names: Vec<String> = self.presets.iter().map(|p| p.name.clone()).collect();
            if !names.is_empty() {
                let selected = d.preset.as_ref().and_then(|c| names.iter().position(|n| n == c)).unwrap_or(usize::MAX);
                let options = self
                    .presets
                    .iter()
                    .map(|p| RadioItem {
                        label: if d.preset.as_ref() == Some(&p.name) && d.preset_changed {
                            format!("{} (changed)", p.name)
                        } else {
                            p.name.clone()
                        },
                        ..Default::default()
                    })
                    .collect();
                items.push(
                    SubMenu {
                        label: "Preset".into(),
                        submenu: vec![
                            RadioGroup {
                                selected,
                                select: Box::new(move |t: &mut Self, i| {
                                    if let Some(n) = names.get(i) {
                                        t.send(Cmd::Preset(n.clone()));
                                    }
                                }),
                                options,
                            }
                            .into(),
                        ],
                        ..Default::default()
                    }
                    .into(),
                );
            }
            items.push(MenuItem::Separator);
        }
        items.push(
            StandardItem { label: "Quit driver".into(), activate: Box::new(|t: &mut Self| t.send(Cmd::Quit)), ..Default::default() }.into(),
        );
        items
    }
}

/// Where the tray icons are installed next to the binary
/// (`bin/../share/icons`), for hosts that do not search the theme.
fn icon_dir() -> Option<PathBuf> {
    let d = std::env::current_exe().ok()?.parent()?.parent()?.join("share/icons");
    d.is_dir().then_some(d)
}

/// Run the tray until the daemon goes away. Returns at once if there is
/// no session bus or no tray host.
pub fn run(socket: PathBuf) {
    let (tx, rx) = channel();
    let tray = DeskTray { wheel: 0, device: None, job: None, presets: Vec::new(), tx };
    // The unit starts with the session, often before the bar: register
    // anyway, and ksni registers again when a tray host appears (spec §6.4).
    let handle = match tray.assume_sni_available(true).spawn() {
        Ok(h) => h,
        Err(e) => {
            tracing::info!("no tray: {e}");
            return;
        }
    };
    let events = {
        let handle = handle.clone();
        let socket = socket.clone();
        std::thread::Builder::new()
            .name("audient-tray-events".into())
            .spawn(move || {
                // The daemon hangs up on a subscriber that falls behind, and
                // may restart: subscribe again, so the menu never shows a
                // state that has gone.
                loop {
                    if let Ok(mut c) = Client::connect(&socket, Encoding::Binary)
                        && let Ok(Reply::Status(first)) = c.request(Req::Subscribe { meters: false })
                    {
                        handle.update(|t| {
                            t.job = first.firmware.clone();
                            t.device = first.device.map(|d| *d);
                        });
                        while let Ok(e) = c.next_event() {
                            if let Event::Status(s) = e {
                                handle.update(|t| {
                                    t.job = s.firmware.clone();
                                    t.device = s.device.map(|d| *d);
                                });
                            }
                        }
                    }
                    handle.update(|t| t.device = None);
                    std::thread::sleep(std::time::Duration::from_secs(2));
                }
            })
            .ok()
    };
    commands(&socket, rx, &handle);
    handle.shutdown().wait();
    drop(events);
}

fn commands(socket: &std::path::Path, rx: Receiver<Cmd>, handle: &ksni::blocking::Handle<DeskTray>) {
    let mut client: Option<Client> = None;
    let mut refresh = true;
    loop {
        let cmd = match rx.recv_timeout(Duration::from_secs(2)) {
            Ok(c) => Some(c),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => None,
            Err(_) => return,
        };
        if handle.is_closed() {
            return;
        }
        if client.is_none() {
            client = Client::connect(socket, Encoding::Binary).ok();
        }
        let Some(c) = client.as_mut() else {
            if !socket.exists() {
                return;
            }
            continue;
        };
        let r = match cmd {
            None => Ok(()),
            Some(Cmd::Refresh) => {
                refresh = true;
                Ok(())
            }
            Some(Cmd::Apply(op)) => c.request(Req::Apply { op }).map(drop),
            Some(Cmd::Step(n)) => {
                // A step is relative: it starts from the daemon's state now,
                // not from the menu's copy, which may be behind.
                let d = match c.request(Req::Status) {
                    Ok(Reply::Status(s)) => s.device.map(|d| *d),
                    _ => None,
                };
                match d {
                    Some(d) => {
                        let by = n as f32;
                        let op = Op::Step {
                            level: if d.desk.monitor.knob_last == Some(Knob::Phones) { Level::Phones } else { Level::Speakers },
                            by,
                        };
                        c.request(Req::Apply { op }).map(drop)
                    }
                    None => Ok(()),
                }
            }
            Some(Cmd::Preset(name)) => {
                // The tray has no room for the confirmation: a preset that
                // needs one is left for the window.
                use crate::ipc::{ClientError, DaemonError};
                match c.request(Req::PresetLoad { name, confirmed: false, unmute: None }) {
                    Err(ClientError::Daemon(
                        DaemonError::Op(crate::desk::ops::OpError::NeedsConfirm { .. }) | DaemonError::PresetUnmutes(_),
                    )) => {
                        open_mixer();
                        Ok(())
                    }
                    Err(e @ ClientError::Daemon(_)) => {
                        tracing::info!("tray: preset not loaded: {e}");
                        Ok(())
                    }
                    r => r.map(|_| ()),
                }
            }
            Some(Cmd::OpenMixer) => {
                open_mixer();
                Ok(())
            }
            Some(Cmd::Quit) => {
                // Refused during a firmware update: the tray stays, so the
                // update can still be followed.
                let r = c.request(Req::Quit);
                if r.is_ok() {
                    return;
                }
                r.map(|_| ())
            }
        };
        if r.is_err() {
            client = None;
            continue;
        }
        if refresh && let Ok(Reply::Presets(v)) = c.request(Req::Presets) {
            refresh = false;
            handle.update(|t| t.presets = v);
        }
    }
}

fn open_mixer() {
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::process::Command::new(exe)
            .arg("mixer")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            // Reaped, or each click on an open window (which exits at once,
            // raising it) would leave a zombie.
            .map(|mut c| std::thread::spawn(move || c.wait()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The bar plugin is released with the program: one version for both.
    #[test]
    fn the_bar_plugin_carries_the_programs_version() {
        let plugin: serde_json::Value = serde_json::from_str(include_str!("../assets/dms/audient-desk/plugin.json")).unwrap();
        assert_eq!(plugin["version"], env!("CARGO_PKG_VERSION"));
    }

    #[test]
    fn the_icon_follows_mute_then_quieter_or_mono() {
        let p = profile::by_model("id14mk2").unwrap();
        let mut d = Desk::factory(&p);
        assert_eq!(Look::of(None), Look::Disconnected);
        assert_eq!(Look::of(Some(&d)), Look::Normal);
        d.monitor.listen = Listen::Mono;
        assert_eq!(Look::of(Some(&d)), Look::Quieter);
        d.monitor.cut = true;
        assert_eq!(Look::of(Some(&d)), Look::Muted);
    }
}
