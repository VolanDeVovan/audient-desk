//! The mixer window: state, messages and the Mixer view (spec §8.1–§8.3).

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use iced::futures::SinkExt;
use iced::widget::{
    Space, button, canvas, center, column, container, mouse_area, opaque, row, scrollable, slider, stack, text, text_input,
};
use iced::{Alignment, Background, Border, Color, Element, Length, Subscription, Task, Theme};

use super::model::{self, Led, OutputRow, fmt_level, parse_level};
use super::widgets::{self, BG, DIM, Fader, Knob, LINE, MeterBar, PANEL, TEXT};
use crate::desk::ops::{Op, OpError, fmt_pan};
use crate::desk::{Desk, Listen, OFF_DB, OutSource};
use crate::device::Meters;
use crate::ipc::{CardState, Client, DaemonError, DeviceStatus, Encoding, Event, PresetInfo, Problem, Reply, Req, Status};
use crate::profile::{self, Profile};
use crate::ui::driver;

mod device;
mod firmware;
mod inputs;
mod matrix;
mod mixer;
mod sheets;

use sheets::{Wizard, WizardMsg};

const HOLD: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Mixer,
    Inputs,
    Device,
}

#[derive(Debug, Clone)]
pub enum Incoming {
    Status(Status),
    Meters(Meters),
    Panel(String),
    Lost(String),
    /// The running driver speaks an older protocol; its version.
    Older(String),
}

/// Keys that work outside text fields (spec §8.6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hotkey {
    Undo,
    Redo,
    Revert,
    Save,
    EditMix(usize),
    Dim,
    Cut,
    Alt,
    /// Escape: a value being typed is dropped.
    Cancel,
}

#[derive(Debug, Clone)]
pub enum Message {
    Daemon(Incoming),
    Apply(Op),
    Done(Result<(), String>),
    NeedsConfirm(Op, Option<f32>),
    Confirm(bool),
    Edit(usize),
    Tab(Tab),
    Undo,
    Redo,
    Rescan,
    Typing(String, usize, String),
    TypeDone,
    /// Typing a pan in the Matrix: input, mix, text (`L30`, `C`, `R100`).
    PanTyping(String, usize, String),
    PanDone,
    /// Renaming an input or pair: key, is a pair, text.
    Rename(String, bool, String),
    RenameDone(bool),
    Menu(Option<String>),
    /// Open or fold a strip group (Digital 1–8 starts folded).
    Fold(&'static str),
    /// Strips or the Matrix table (spec §8.2).
    Matrix(bool),
    Fader(String, usize, f32),
    Master(usize, f32),
    Speakers(f32),
    Phones(f32),
    SpeakersStep(f32),
    PhonesStep(f32),
    /// Clear held clip lights: bus meters or input meters, by row.
    ClearClips(bool, Vec<usize>),
    Tick,
    /// A second `mixer` asked this window to come forward.
    Raise,
    Presets(Vec<PresetInfo>),
    SaveAsName(String),
    PresetSaveAs,
    /// Load a preset; `true` once the user confirmed an output that
    /// bypasses the knob.
    PresetLoad(String, bool),
    /// The preset being loaded sets this output to bypass the knob.
    /// The preset that asked, and the output it would bypass.
    PresetConfirm(String, String),
    PresetDelete(String),
    PresetExport(String),
    PresetImport,
    SaveExport(String, String),
    ImportText(String),
    /// Reset; `false` asks first.
    Reset(bool),
    CancelSheet,
    Unit(driver::Unit),
    StartAtLogin(bool),
    RestartDriver,
    /// Hold to talk pressed or let go.
    Talk(bool),
    RestartPipeWire,
    ShowLog,
    Log(String),
    CloseLog,
    Wizard(WizardMsg),
    MetersOnly,
    GoUpdate,
    SelectDevice(DeviceChoice),
    Firmware(firmware::FwMsg),
    PresetSave,
    PresetRevert,
    SaveAsOpen(bool),
    Key(Hotkey),
    Restore,
    Accept,
    Copy(String),
    /// Ask the process with this pid to quit (BiD holding the card).
    QuitProcess(u32),
}

pub struct App {
    status: Option<Status>,
    profile: Option<Arc<Profile>>,
    lost: Option<String>,
    editing: usize,
    tab: Tab,
    typing: Option<(String, usize, String)>,
    typing_pan: Option<(String, usize, String)>,
    renaming: Option<(String, String)>,
    presets: Vec<PresetInfo>,
    save_as: String,
    /// The preset waiting for confirmation, and the output it concerns.
    confirm_preset: Option<(String, String)>,
    confirm_reset: bool,
    /// The card picked in the header when more than one is connected.
    selected: Option<String>,
    fw_confirm: Option<firmware::FwAction>,
    /// A firmware check is on its way.
    fw_checking: bool,
    wizard: Option<Wizard>,
    older: Option<String>,
    meters_only: bool,
    /// Hold to talk is held: only then does leaving the button end it.
    talking: bool,
    save_as_open: bool,
    unit: Option<driver::Unit>,
    log: Option<String>,
    menu: Option<String>,
    open_groups: Vec<&'static str>,
    matrix: bool,
    confirm: Option<(Op, Option<f32>)>,
    error: Option<(String, Instant)>,
    panel: Option<(String, Instant)>,
    meters: Option<Meters>,
    holds_in: Vec<(f32, Instant)>,
    holds_bus: Vec<(f32, Instant)>,
    /// Clip lights stay on until clicked: the firmware clears its own flag.
    clip_in: Vec<bool>,
    clip_bus: Vec<bool>,
    /// Requests go to one thread in the order they were made: a drag's
    /// last value must be the last applied.
    requests: std::sync::mpsc::Sender<Job>,
    /// Which changes the card may get, for the desk they were asked of:
    /// the view asks up to 20 times a second.
    offered: std::cell::RefCell<(Option<crate::desk::Desk>, std::collections::HashMap<String, bool>)>,
}

/// The window's listener, taken by its subscription.
static RAISE: std::sync::Mutex<Option<std::os::unix::net::UnixListener>> = std::sync::Mutex::new(None);

/// One window per user (spec §5.1): a window already open is raised (the
/// connection is the request) and this process ends.
pub fn run() -> iced::Result {
    use std::os::unix::net::{UnixListener, UnixStream};
    let path = crate::runtime::mixer_socket_path();
    // Two launches at once: the lock makes one of them find the other's
    // socket, not delete it. Held until this window listens.
    let lock = std::fs::File::create(path.with_extension("lock"));
    if let Ok(f) = &lock {
        let _ = rustix::fs::flock(f, rustix::fs::FlockOperation::LockExclusive);
    }
    if UnixStream::connect(&path).is_ok() {
        tracing::info!("the mixer window is open: raised it");
        return Ok(());
    }
    // Nobody answers: a socket left by a window that died. A window that
    // cannot listen still opens; only the raising is lost.
    let _ = std::fs::remove_file(&path);
    *RAISE.lock().unwrap() = UnixListener::bind(&path).inspect_err(|e| tracing::warn!("{}: {e}", path.display())).ok();
    drop(lock);
    iced::application(App::new, App::update, App::view)
        .title("audient-desk")
        .theme(|_: &App| App::theme())
        .subscription(App::subscription)
        // `window` replaces all window settings, so the size comes after.
        .window(iced::window::Settings { min_size: Some(iced::Size::new(900.0, 560.0)), ..Default::default() })
        .window_size((1200.0, 760.0))
        .run()
}

impl App {
    fn new() -> (App, Task<Message>) {
        let app = App {
            status: None,
            profile: None,
            lost: None,
            editing: 0,
            tab: Tab::Mixer,
            typing: None,
            typing_pan: None,
            renaming: None,
            presets: Vec::new(),
            save_as: String::new(),
            confirm_preset: None,
            confirm_reset: false,
            selected: None,
            fw_confirm: None,
            fw_checking: false,
            wizard: None,
            older: None,
            meters_only: false,
            talking: false,
            save_as_open: false,
            unit: None,
            log: None,
            menu: None,
            open_groups: vec!["Mics", "Computer"],
            matrix: false,
            confirm: None,
            error: None,
            panel: None,
            meters: None,
            holds_in: vec![],
            holds_bus: vec![],
            clip_in: vec![],
            clip_bus: vec![],
            requests: request_thread(),
            offered: Default::default(),
        };
        (app, Task::none())
    }

    /// A window with a given status, for rendering without a daemon.
    pub fn preview(status: Status, meters: Option<Meters>) -> App {
        let mut app = App::new().0;
        let _ = app.update(Message::Daemon(Incoming::Status(status)));
        if let Some(m) = meters {
            let _ = app.update(Message::Daemon(Incoming::Meters(m)));
        }
        app
    }

    pub fn set_presets(&mut self, v: Vec<PresetInfo>) {
        self.presets = v;
    }

    pub fn select_mix(&mut self, k: usize) {
        self.editing = k;
    }

    /// Show a page by name, for screenshots: `mixer`, `matrix`, `inputs`,
    /// `device`.
    pub fn show(&mut self, page: &str) {
        self.matrix = page == "matrix";
        if page == "presets" {
            self.menu = Some("preset".into());
        }
        if let Some(step) = page.strip_prefix("firstrun").and_then(|s| s.parse().ok())
            && let Some(w) = &mut self.wizard
        {
            w.step = step;
            w.mics[0].1 = true;
            w.mics[0].2 = "MV7".into();
        }
        self.tab = match page {
            "inputs" => Tab::Inputs,
            "device" => Tab::Device,
            _ => Tab::Mixer,
        };
    }

    pub fn theme() -> Theme {
        Theme::custom(
            "audient-desk",
            iced::theme::Palette {
                background: BG,
                text: TEXT,
                primary: widgets::TEAL,
                success: widgets::GREEN,
                warning: widgets::AMBER,
                danger: widgets::RED,
            },
        )
    }

    /// The card on screen: the one picked in the header, else the first.
    fn device(&self) -> Option<&DeviceStatus> {
        let devices = &self.status.as_ref()?.devices;
        devices.iter().find(|d| Some(&d.id) == self.selected.as_ref()).or_else(|| devices.first())
    }

    /// The card requests go to; `None` lets the daemon pick the only one.
    fn dev(&self) -> Option<String> {
        self.device().map(|d| d.id.clone())
    }

    fn subscription(&self) -> Subscription<Message> {
        Subscription::batch([
            Subscription::run(daemon_events).map(Message::Daemon),
            iced::event::listen_with(hotkey).map(Message::Key),
            iced::time::every(Duration::from_millis(100)).map(|_| Message::Tick),
            Subscription::run(raise_requests).map(|()| Message::Raise),
        ])
    }

    fn send(&self, req: Req) -> Task<Message> {
        self.send_then(req, |_| Message::Done(Ok(())))
    }

    fn send_then(&self, req: Req, ok: impl Fn(Reply) -> Message + Send + 'static) -> Task<Message> {
        let (back, answer) = iced::futures::channel::oneshot::channel();
        let _ = self.requests.send((req.clone(), back));
        let op = match &req {
            Req::Apply { op, .. } => Some(op.clone()),
            _ => None,
        };
        let preset = match &req {
            Req::PresetLoad { name, .. } => Some(name.clone()),
            _ => None,
        };
        Task::perform(
            async move {
                answer.await.unwrap_or_else(|_| Err(crate::ipc::ClientError::Io(std::io::Error::other("the request thread stopped"))))
            },
            move |r| match r {
                Ok(reply) => ok(reply),
                Err(crate::ipc::ClientError::Daemon(DaemonError::Op(OpError::NeedsConfirm { output, lowers_master_to }))) => match &op {
                    Some(op) => Message::NeedsConfirm(op.clone(), lowers_master_to),
                    // The confirmation names the preset that asked, not
                    // the one clicked last.
                    None => match &preset {
                        Some(name) => Message::PresetConfirm(name.clone(), output),
                        None => Message::Done(Err(format!("{output} will bypass the volume knob"))),
                    },
                },
                Err(e) => Message::Done(Err(e.to_string())),
            },
        )
    }

    fn fetch_presets(&self) -> Task<Message> {
        self.send_then(Req::Presets { device: self.dev() }, |r| match r {
            Reply::Presets(v) => Message::Presets(v),
            _ => Message::Done(Ok(())),
        })
    }

    fn apply(&self, op: Op) -> Task<Message> {
        self.send(Req::Apply { device: self.dev(), op })
    }

    fn update(&mut self, m: Message) -> Task<Message> {
        match m {
            Message::Daemon(Incoming::Status(s)) => {
                self.lost = None;
                let shown = s.devices.iter().find(|d| Some(&d.id) == self.selected.as_ref()).or_else(|| s.devices.first());
                if let Some(d) = shown
                    && self.profile.as_ref().is_none_or(|p| p.model() != d.model)
                {
                    self.profile = profile::by_model(&d.model).map(Arc::new);
                }
                if let Some(d) = shown {
                    self.editing = self.editing.min(d.desk.mixes.len().saturating_sub(1));
                    if d.first_run_done {
                        self.wizard = None;
                    } else if self.wizard.is_none()
                        && let Some(p) = &self.profile
                    {
                        self.wizard = Some(Wizard::new(p));
                    }
                }
                self.older = None;
                self.status = Some(s);
            }
            Message::Daemon(Incoming::Meters(m)) => {
                let now = Instant::now();
                hold(&mut self.holds_in, &m.inputs, now);
                hold(&mut self.holds_bus, &m.buses, now);
                latch(&mut self.clip_in, &m.in_clip);
                latch(&mut self.clip_bus, &m.bus_clip);
                self.meters = Some(m);
            }
            Message::Daemon(Incoming::Panel(what)) => self.panel = Some((format!("{what} changed on the interface"), Instant::now())),
            Message::Daemon(Incoming::Lost(why)) => {
                self.lost = Some(why);
                self.meters = None;
            }
            Message::Daemon(Incoming::Older(v)) => {
                self.lost = Some(format!("the driver is version {v}"));
                self.older = Some(v);
                self.status = None;
            }
            Message::Apply(op) => {
                // A choice in an output's menu closes it.
                if matches!(op, Op::OutputSource { .. } | Op::Loopback { .. }) {
                    self.menu = None;
                }
                return self.apply(op);
            }
            Message::Fader(input, mix, db) => return self.apply(Op::SendLevel { input, mix: self.mix_key(mix), db }),
            Message::Master(k, db) => return self.apply(Op::Master { mix: self.mix_key(k), db }),
            Message::Speakers(db) => return self.apply(Op::MonitorLevel { db }),
            Message::Phones(db) => return self.apply(Op::PhonesLevel { db }),
            Message::SpeakersStep(by) => return self.apply(Op::MonitorStep { by }),
            Message::PhonesStep(by) => return self.apply(Op::PhonesStep { by }),
            Message::Done(Ok(())) => {}
            Message::Done(Err(e)) => {
                // A failed check answers here, not with Checked.
                self.fw_checking = false;
                self.error = Some((e, Instant::now()));
            }
            Message::NeedsConfirm(op, lowered) => self.confirm = Some((op, lowered)),
            Message::Confirm(yes) => {
                if let Some((Op::OutputSource { output, source, .. }, _)) = self.confirm.take()
                    && yes
                {
                    return self.apply(Op::OutputSource { output, source, confirmed: true });
                }
            }
            Message::Edit(k) => {
                self.editing = k;
                self.stop_typing();
            }
            Message::Tab(t) => {
                self.tab = t;
                self.stop_typing();
                if t == Tab::Device {
                    return Task::batch([self.fetch_presets(), fetch_unit()]);
                }
            }
            Message::Presets(v) => self.presets = v,
            Message::SaveAsName(t) => self.save_as = t,
            Message::PresetSaveAs => {
                let name = self.save_as.trim().to_string();
                if !name.is_empty() {
                    self.save_as.clear();
                    self.save_as_open = false;
                    return self.send(Req::PresetSave { device: self.dev(), name }).chain(self.fetch_presets());
                }
            }
            Message::PresetLoad(name, confirmed) => {
                self.confirm_preset = None;
                return self.send(Req::PresetLoad { device: self.dev(), name, confirmed });
            }
            Message::PresetConfirm(name, output) => self.confirm_preset = Some((name, output)),
            Message::PresetDelete(name) => return self.send(Req::PresetDelete { device: self.dev(), name }).chain(self.fetch_presets()),
            Message::PresetExport(name) => {
                return self.send_then(Req::PresetExport { device: self.dev(), name: name.clone() }, move |r| match r {
                    Reply::Text(t) => Message::SaveExport(name.clone(), t),
                    _ => Message::Done(Ok(())),
                });
            }
            Message::PresetImport => {
                return Task::perform(
                    async {
                        let f = rfd::AsyncFileDialog::new().add_filter("Preset", &["toml"]).pick_file().await?;
                        Some(String::from_utf8_lossy(&f.read().await).into_owned())
                    },
                    |t| t.map_or(Message::Done(Ok(())), Message::ImportText),
                );
            }
            Message::Reset(false) => self.confirm_reset = true,
            Message::Reset(true) => {
                self.confirm_reset = false;
                return self.send(Req::Reset { device: self.dev() });
            }
            Message::CancelSheet => {
                self.confirm_reset = false;
                self.confirm_preset = None;
            }
            Message::Unit(u) => self.unit = Some(u),
            Message::StartAtLogin(on) => {
                return Task::perform(
                    async move { tokio::task::spawn_blocking(move || driver::set_enabled(on)).await.unwrap_or_else(|e| Err(e.to_string())) },
                    Message::Done,
                )
                .chain(fetch_unit());
            }
            Message::Talk(on) => {
                if on || std::mem::replace(&mut self.talking, false) {
                    self.talking = on;
                    return self.send(Req::Apply { device: self.dev(), op: Op::Talkback { on } });
                }
            }
            Message::RestartDriver => {
                return Task::perform(
                    async move { tokio::task::spawn_blocking(driver::restart).await.unwrap_or_else(|e| Err(e.to_string())) },
                    Message::Done,
                )
                .chain(fetch_unit());
            }
            Message::RestartPipeWire => return self.send(Req::RestartPipeWire),
            Message::ShowLog => {
                let u = self.unit.clone().unwrap_or_default();
                return Task::perform(
                    async move { tokio::task::spawn_blocking(move || driver::log(&u)).await.unwrap_or_default() },
                    Message::Log,
                );
            }
            Message::SaveExport(name, toml) => {
                return Task::perform(
                    async move {
                        let Some(f) = rfd::AsyncFileDialog::new().set_file_name(format!("{name}.toml")).save_file().await else {
                            return Ok(());
                        };
                        f.write(toml.as_bytes()).await.map_err(|e| e.to_string())
                    },
                    Message::Done,
                );
            }
            Message::ImportText(toml) => return self.send(Req::PresetImport { device: self.dev(), toml }).chain(self.fetch_presets()),
            Message::Log(t) => self.log = Some(t),
            Message::CloseLog => self.log = None,
            Message::Wizard(m) => return self.wizard_update(m),
            Message::MetersOnly => self.meters_only = true,
            Message::Firmware(m) => return self.firmware_update(m),
            Message::SelectDevice(c) => {
                self.selected = Some(c.0);
                self.editing = 0;
                self.stop_typing();
                return self.fetch_presets();
            }
            Message::GoUpdate => {
                self.meters_only = true;
                self.tab = Tab::Device;
            }
            Message::PresetSave => {
                self.menu = None;
                if let Some(name) = self.device().and_then(|d| d.preset.clone()) {
                    return self.send(Req::PresetSave { device: self.dev(), name }).chain(self.fetch_presets());
                }
            }
            Message::PresetRevert => {
                self.menu = None;
                if let Some(name) = self.device().and_then(|d| d.preset.clone()) {
                    return self.update(Message::PresetLoad(name, false));
                }
            }
            Message::SaveAsOpen(on) => {
                self.menu = None;
                self.save_as_open = on;
            }
            Message::Key(k) => return self.hotkey(k),
            Message::Restore => return self.send(Req::Restore { device: self.dev() }),
            Message::Accept => return self.send(Req::Accept { device: self.dev() }),
            Message::Copy(t) => return iced::clipboard::write(t),
            Message::QuitProcess(pid) => {
                let r = rustix::process::Pid::from_raw(pid as i32)
                    .ok_or_else(|| "bad pid".to_string())
                    .and_then(|p| rustix::process::kill_process(p, rustix::process::Signal::TERM).map_err(|e| e.to_string()));
                if let Err(e) = r {
                    self.error = Some((format!("could not quit process {pid}: {e}"), Instant::now()));
                }
                return self.send(Req::Rescan);
            }
            Message::Undo => return self.send(Req::Undo { device: self.dev() }),
            Message::Redo => return self.send(Req::Redo { device: self.dev() }),
            Message::Rescan => return self.send(Req::Rescan),
            Message::Typing(input, mix, t) => {
                let opened = self.typing.as_ref().is_none_or(|(i, m, _)| (i, m) != (&input, &mix));
                self.typing = Some((input, mix, t));
                if opened {
                    return focus_edit();
                }
            }
            Message::TypeDone => {
                if let Some((_, _, t)) = &self.typing
                    && parse_level(t).is_none()
                {
                    self.error = Some((format!("{t}: type a level such as -6 or -inf"), Instant::now()));
                }
                if let Some((input, mix, t)) = self.typing.take()
                    && let Some(db) = parse_level(&t)
                {
                    let op = if input.is_empty() {
                        Op::Master { mix: self.mix_key(mix), db }
                    } else {
                        Op::SendLevel { input, mix: self.mix_key(mix), db }
                    };
                    return self.apply(op);
                }
            }
            Message::PanTyping(input, mix, t) => {
                let opened = self.typing_pan.as_ref().is_none_or(|(i, m, _)| (i, m) != (&input, &mix));
                self.typing_pan = Some((input, mix, t));
                if opened {
                    return focus_edit();
                }
            }
            Message::PanDone => {
                if let Some((input, mix, t)) = self.typing_pan.take() {
                    match crate::desk::ops::parse_pan(&t) {
                        Some(pan) => return self.apply(Op::SendPan { input, mix: self.mix_key(mix), pan }),
                        None => self.error = Some((format!("{t}: pan is L100 … C … R100"), Instant::now())),
                    }
                }
            }
            Message::Rename(key, _, t) => {
                let opened = self.renaming.as_ref().is_none_or(|(k, _)| k != &key);
                self.renaming = Some((key, t));
                if opened {
                    return focus_edit();
                }
            }
            Message::RenameDone(pair) => {
                if let Some((key, name)) = self.renaming.take() {
                    let name = name.trim().to_string();
                    if !name.is_empty() {
                        return self.apply(if pair { Op::RenamePair { pair: key, name } } else { Op::RenameInput { input: key, name } });
                    }
                }
            }
            Message::Menu(m) => {
                self.menu = if self.menu == m { None } else { m };
                if self.menu.as_deref() == Some("preset") {
                    return self.fetch_presets();
                }
            }
            Message::Matrix(on) => {
                self.matrix = on;
                self.stop_typing();
            }
            Message::Fold(g) => {
                self.stop_typing();
                if let Some(i) = self.open_groups.iter().position(|x| *x == g) {
                    self.open_groups.remove(i);
                } else {
                    self.open_groups.push(g);
                }
            }
            Message::ClearClips(buses, rows) => {
                let latched = if buses { &mut self.clip_bus } else { &mut self.clip_in };
                for r in rows {
                    if let Some(c) = latched.get_mut(r) {
                        *c = false;
                    }
                }
            }
            // On Wayland only the attention request does anything: a window
            // can neither focus nor un-minimise itself there (spec §5.1).
            Message::Raise => {
                return iced::window::latest().and_then(|id| {
                    Task::batch([
                        iced::window::minimize(id, false),
                        iced::window::request_user_attention(id, Some(iced::window::UserAttention::Informational)),
                        iced::window::gain_focus(id),
                    ])
                });
            }
            Message::Tick => {
                let now = Instant::now();
                if self.error.as_ref().is_some_and(|(_, t)| now.duration_since(*t) > Duration::from_secs(6)) {
                    self.error = None;
                }
                if self.panel.as_ref().is_some_and(|(_, t)| now.duration_since(*t) > Duration::from_secs(3)) {
                    self.panel = None;
                }
            }
        }
        Task::none()
    }

    /// A field that is no longer drawn must not keep the keys.
    fn stop_typing(&mut self) {
        self.typing = None;
        self.typing_pan = None;
        self.renaming = None;
    }

    fn hotkey(&mut self, k: Hotkey) -> Task<Message> {
        if k == Hotkey::Cancel {
            self.stop_typing();
            return Task::none();
        }
        // Nothing reaches the mixer under a sheet.
        if self.sheet().is_some() {
            return Task::none();
        }
        // A field being typed in takes the keys without Ctrl.
        let typing = self.typing.is_some() || self.typing_pan.is_some() || self.renaming.is_some();
        if typing && matches!(k, Hotkey::Dim | Hotkey::EditMix(_)) {
            return Task::none();
        }
        let Some(d) = self.device() else { return Task::none() };
        let m = d.desk.monitor.clone();
        let mixes = d.desk.mixes.len();
        let own = d.preset.as_ref().is_some_and(|n| !crate::desk::preset::BUILTIN.contains(&n.as_str()));
        match k {
            Hotkey::Cancel => Task::none(),
            Hotkey::Undo => self.update(Message::Undo),
            Hotkey::Redo => self.update(Message::Redo),
            Hotkey::Revert => self.update(Message::PresetRevert),
            Hotkey::Save if own => self.update(Message::PresetSave),
            Hotkey::Save => self.update(Message::SaveAsOpen(true)),
            Hotkey::EditMix(i) if i < mixes => self.update(Message::Edit(i)),
            Hotkey::EditMix(_) => Task::none(),
            Hotkey::Dim => self.apply(Op::Dim { on: !m.dim }),
            Hotkey::Cut => self.apply(Op::Cut { on: !m.cut }),
            Hotkey::Alt => self.apply(Op::Alt { on: !m.alt }),
        }
    }

    fn mix_key(&self, k: usize) -> String {
        self.device().and_then(|d| d.desk.mixes.get(k)).map(|m| m.key.clone()).unwrap_or_default()
    }

    // ---- view ---------------------------------------------------------------

    pub fn view(&self) -> Element<'_, Message> {
        let body: Element<'_, Message> = match (self.device(), &self.profile) {
            (Some(d), Some(p)) => {
                let page = match self.tab {
                    Tab::Mixer => self.mixer(p, d),
                    Tab::Inputs => self.inputs_page(p, d),
                    Tab::Device => self.device_page(p, d),
                };
                // Outputs and Volume stay on every page (spec §8.1).
                row![page, self.right(p, d)].height(Length::Fill).into()
            }
            _ => self.no_device(),
        };
        let main = column![self.header(), body, self.status_bar()];
        let base = container(main).style(|_| bg(BG)).width(Length::Fill).height(Length::Fill);
        let mut layers = stack![base];
        if self.menu.as_deref() == Some("preset")
            && let Some(d) = self.device()
        {
            layers =
                layers.push(mouse_area(container(Space::new()).width(Length::Fill).height(Length::Fill)).on_press(Message::Menu(None)));
            layers = layers.push(container(self.preset_menu(d)).align_right(Length::Fill).padding(iced::Padding {
                top: 40.0,
                right: 80.0,
                bottom: 0.0,
                left: 0.0,
            }));
        }
        if let Some(sheet) = self.sheet() {
            layers = layers.push(opaque(center(sheet).style(|_| bg(Color { a: 0.6, ..Color::BLACK }))));
        }
        layers.into()
    }

    fn header(&self) -> Element<'_, Message> {
        let name = self.device().map(|d| d.name.clone()).unwrap_or_else(|| "audient-desk".into());
        let tab = |t: Tab, label: &'static str| {
            button(text(label).size(14)).style(move |_, _| flat(if self.tab == t { TEXT } else { DIM })).on_press(Message::Tab(t))
        };
        let preset = self.device().map(|d| {
            let n = d.preset.clone().unwrap_or_else(|| "—".into());
            let mut r = row![text("Preset").color(DIM).size(13), text(n).size(13)].spacing(8).align_y(Alignment::Center);
            if d.preset_changed {
                r = r.push(text("●").size(9).color(widgets::AMBER));
            }
            button(r.push(text("▾").size(11).color(DIM))).style(|_, _| flat(TEXT)).on_press(Message::Menu(Some("preset".into())))
        });
        let undo = button(text("↶").size(16))
            .style(|_, _| flat(TEXT))
            .on_press_maybe(self.device().and_then(|d| d.undo.as_ref()).map(|_| Message::Undo));
        let redo = button(text("↷").size(16))
            .style(|_, _| flat(TEXT))
            .on_press_maybe(self.device().and_then(|d| d.redo.as_ref()).map(|_| Message::Redo));
        // More than one card: the name becomes a switch (spec §5.4).
        let devices = self.status.as_ref().map(|s| s.devices.as_slice()).unwrap_or_default();
        let title: Element<'_, Message> = if devices.len() > 1 {
            let choices: Vec<DeviceChoice> = devices.iter().map(DeviceChoice::of).collect();
            let current = self.device().map(DeviceChoice::of);
            iced::widget::pick_list(choices, current, Message::SelectDevice).text_size(14).into()
        } else {
            text(name).size(15).into()
        };
        let mut bar = row![
            title,
            Space::new().width(24),
            tab(Tab::Mixer, "Mixer"),
            tab(Tab::Inputs, "Inputs"),
            tab(Tab::Device, "Device"),
            Space::new().width(Length::Fill),
        ]
        .spacing(8)
        .align_y(Alignment::Center);
        if let Some(p) = preset {
            bar = bar.push(p);
        }
        container(bar.push(Space::new().width(16)).push(undo).push(redo)).padding([6, 12]).style(|_| panel_style(PANEL)).into()
    }

    fn status_bar(&self) -> Element<'_, Message> {
        // Changed outside takes the status bar's place (spec §8.9).
        if let Some(d) = self.device()
            && let Some(what) = &d.changed_outside
        {
            return container(
                row![
                    text("●").color(widgets::AMBER).size(10),
                    text(format!("Changed outside audient-desk: {what}")).size(12),
                    Space::new().width(Length::Fill),
                    button(text("Restore").size(12)).padding([2, 10]).on_press(Message::Restore),
                    button(text("Accept").size(12)).padding([2, 10]).on_press(Message::Accept),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            )
            .padding([5, 12])
            .style(|_| panel_style(PANEL))
            .into();
        }
        let (dot, left) = match (&self.lost, self.device()) {
            (Some(why), _) => (widgets::RED, format!("Driver not reachable: {why}")),
            (None, Some(d)) => match &d.state {
                CardState::Ok => (
                    widgets::GREEN,
                    match &d.clock {
                        Some(c) => format!(
                            "Driver running  |  {} kHz · {} clock{}",
                            fmt_khz(c.rate),
                            c.source,
                            if c.locked { "" } else { " · not locked" }
                        ),
                        None => "Driver running".to_string(),
                    },
                ),
                CardState::ReadOnly { reason } => (widgets::AMBER, format!("Read-only: {reason}")),
                CardState::Halted { .. } => (widgets::RED, "Interface stopped responding".to_string()),
            },
            (None, None) => (widgets::AMBER, "No interface".to_string()),
        };
        let right = if let Some((e, _)) = &self.error {
            text(e.clone()).color(widgets::RED)
        } else if let Some((p, _)) = &self.panel {
            text(p.clone()).color(DIM)
        } else if let (Some(d), Some(p)) = (self.device(), &self.profile)
            && let Some(h) = d.pipewire.as_ref().and_then(|pw| model::pipewire_hint(p, &d.desk, pw))
        {
            text(h).color(widgets::AMBER)
        } else if let (Some(d), Some(p)) = (self.device(), &self.profile) {
            text(model::hint(p, &d.desk, self.editing)).color(DIM)
        } else {
            text("")
        };
        container(
            row![text("●").color(dot).size(10), text(left).size(12), Space::new().width(Length::Fill), right.size(12)]
                .spacing(8)
                .align_y(Alignment::Center),
        )
        .padding([5, 12])
        .style(|_| panel_style(PANEL))
        .into()
    }

    fn no_device(&self) -> Element<'_, Message> {
        let problems = self.status.as_ref().map(|s| s.problems.clone()).unwrap_or_default();
        let mut action = button(text("Scan again")).on_press(Message::Rescan);
        match problems.first() {
            Some(Problem::NoAccess { .. }) => {
                action = button(text("Copy command")).on_press(Message::Copy("sudo audient-desk udev install".into()));
            }
            Some(Problem::UsedBy { process, pid, .. }) => {
                action = button(text(format!("Quit {process}"))).on_press(Message::QuitProcess(*pid));
            }
            Some(Problem::UpdateMode { .. }) => {
                use firmware::{FwAction, FwMsg};
                let ask = |a| Message::Firmware(FwMsg::Ask(a));
                action = button(text("Restart normally")).on_press(ask(FwAction::Restart));
                let more = iced::widget::row![
                    button(text("Install firmware")).on_press(ask(FwAction::Update { version: None, untested: false })),
                    button(text("Install from file…")).on_press(Message::Firmware(FwMsg::PickFile)),
                    action,
                ]
                .spacing(8);
                return center(
                    column![
                        text("Interface is in firmware update mode").size(20),
                        text("It plays no sound until it restarts. Install the firmware again, or restart it with the firmware it has.")
                            .color(DIM),
                        more
                    ]
                    .spacing(12)
                    .align_x(Alignment::Center),
                )
                .into();
            }
            _ => {}
        }
        let (title, what) = match problems.first() {
            None if self.lost.is_some() => {
                ("Driver is not running".to_string(), "Start it with `systemctl --user start audient-desk`.".to_string())
            }
            None | Some(Problem::NotFound) => ("Interface not found".into(), "Connect the iD14 MKII by USB.".into()),
            Some(Problem::NoAccess { .. }) => {
                ("No access to the interface".into(), "Run `audient-desk udev install` as root, then replug the interface.".into())
            }
            Some(Problem::UsedBy { process, pid, .. }) => {
                (format!("Interface is used by {process}"), format!("Quit {process} (pid {pid}); audient-desk takes over then."))
            }
            Some(Problem::InVirtualMachine { .. }) => ("Interface is in a virtual machine".into(), "Give it back to this computer.".into()),
            Some(Problem::UpdateMode { .. }) => ("Interface is in firmware update mode".into(), String::new()),
            Some(Problem::Stopped { .. }) => (
                "Interface stopped responding".into(),
                "Unplug its USB cable and plug it in again; nothing is sent to it until then.".into(),
            ),
        };
        center(column![text(title).size(20), text(what).color(DIM), action].spacing(12).align_x(Alignment::Center)).into()
    }

    fn sheet(&self) -> Option<Element<'_, Message>> {
        if let Some(log) = &self.log {
            return Some(device::sheet_log(log));
        }
        if let Some(s) = self.older_sheet() {
            return Some(s);
        }
        if let Some(s) = self.firmware_sheet() {
            return Some(s);
        }
        let d = self.device()?;
        if let Some(s) = self.problem_sheet(d) {
            return Some(s);
        }
        // The first run waits for a card audient-desk may write to.
        if !d.first_run_done
            && d.state == CardState::Ok
            && let (Some(p), Some(w)) = (&self.profile, &self.wizard)
        {
            return Some(self.wizard_sheet(p, d, w));
        }
        if self.save_as_open {
            return Some(self.save_as_sheet());
        }
        if self.confirm_reset {
            return Some(card(column![
                text("Reset to the first-run state?").size(18),
                text("Mixes, outputs and names are cleared. Volume is left alone. Undo brings it back.").color(DIM),
                row![button(text("Cancel")).on_press(Message::CancelSheet), button(text("Reset")).on_press(Message::Reset(true))]
                    .spacing(8),
            ]));
        }
        if let Some((name, output)) = &self.confirm_preset {
            let p = self.profile.as_ref()?;
            let out = p.output(output).map(|o| o.label.clone()).unwrap_or_else(|| output.clone());
            return Some(card(column![
                text(format!("{name}: {out} will bypass the volume knob")).size(18),
                text("The knob, Mute speakers and Quieter will no longer change what it plays.").color(DIM),
                row![
                    button(text("Cancel")).on_press(Message::CancelSheet),
                    button(text("Load")).on_press(Message::PresetLoad(name.clone(), true))
                ]
                .spacing(8),
            ]));
        }
        if let Some((Op::OutputSource { output, source, .. }, lowered)) = &self.confirm {
            let p = self.profile.as_ref()?;
            let name = p.output(output).map(|o| o.label.clone()).unwrap_or_default();
            let what = match (source, lowered) {
                (OutSource::Mix(m), Some(db)) => {
                    format!("{} master, lowered to the current volume ({})", d.desk.mix_name(m), fmt_level(*db))
                }
                _ => "Nothing lowers it for you.".into(),
            };
            return Some(card(column![
                text(format!("{name} will bypass the volume knob")).size(18),
                text("The knob, Mute speakers and Quieter will no longer change what it plays.").color(DIM),
                text(what).color(DIM),
                row![button(text("Cancel")).on_press(Message::Confirm(false)), button(text("Switch")).on_press(Message::Confirm(true))]
                    .spacing(8),
            ]));
        }
        None
    }
}

/// Keys outside text fields: a focused text input or fader captures what
/// it uses, and only what nobody took reaches here.
fn hotkey(e: iced::Event, status: iced::event::Status, _: iced::window::Id) -> Option<Hotkey> {
    use iced::keyboard::Event as K;
    // A held key would toggle Mute speakers at the repeat rate.
    let iced::Event::Keyboard(K::KeyPressed { key, physical_key, modifiers: m, repeat: false, .. }) = e else { return None };
    // The field takes Escape too; it still cancels the typing.
    if key == iced::keyboard::Key::Named(iced::keyboard::key::Named::Escape) {
        return Some(Hotkey::Cancel);
    }
    if status == iced::event::Status::Captured {
        return None;
    }
    // By the key's place, not its letter: Ctrl+Z is Ctrl+Я on a Russian
    // layout and must still undo.
    let c = key.to_latin(physical_key)?.to_ascii_lowercase();
    match (m.control(), m.shift(), m.alt(), c) {
        (true, false, false, 'z') => Some(Hotkey::Undo),
        (true, true, false, 'z') | (true, false, false, 'y') => Some(Hotkey::Redo),
        (true, false, false, 'r') => Some(Hotkey::Revert),
        (true, false, false, 's') => Some(Hotkey::Save),
        (true, false, false, 'm') => Some(Hotkey::Cut),
        (true, false, false, 'a') => Some(Hotkey::Alt),
        (false, false, false, 'd') => Some(Hotkey::Dim),
        (false, false, false, '1') => Some(Hotkey::EditMix(0)),
        (false, false, false, '2') => Some(Hotkey::EditMix(1)),
        (false, false, false, '3') => Some(Hotkey::EditMix(2)),
        _ => None,
    }
}

/// The one field opened for typing a value or a name; it gets the focus.
pub(super) const EDIT_FIELD: &str = "edit-field";

fn focus_edit() -> Task<Message> {
    iced::widget::operation::focus(EDIT_FIELD)
}

type Job = (Req, iced::futures::channel::oneshot::Sender<Result<Reply, crate::ipc::ClientError>>);

fn request_thread() -> std::sync::mpsc::Sender<Job> {
    let (tx, rx) = std::sync::mpsc::channel::<Job>();
    std::thread::Builder::new()
        .name("audient-requests".into())
        .spawn(move || {
            let mut client: Option<Client> = None;
            for (req, back) in rx {
                let r = match &mut client {
                    Some(c) => c.request(req),
                    None => crate::daemon::connect(Encoding::Binary).and_then(|mut c| {
                        let r = c.request(req);
                        client = Some(c);
                        r
                    }),
                };
                // A broken connection is made again for the next request.
                if matches!(r, Err(crate::ipc::ClientError::Io(_) | crate::ipc::ClientError::NotRunning)) {
                    client = None;
                }
                let _ = back.send(r);
            }
        })
        .expect("spawn the request thread");
    tx
}

fn fetch_unit() -> Task<Message> {
    Task::perform(async { tokio::task::spawn_blocking(driver::unit).await.unwrap_or_default() }, Message::Unit)
}

fn fmt_khz(hz: u32) -> String {
    let k = hz as f32 / 1000.0;
    if k.fract() == 0.0 { format!("{k:.0}") } else { format!("{k:.1}") }
}

fn latch(latched: &mut Vec<bool>, flags: &[bool]) {
    latched.resize(flags.len(), false);
    for (l, f) in latched.iter_mut().zip(flags) {
        *l |= *f;
    }
}

fn hold(holds: &mut Vec<(f32, Instant)>, levels: &[f32], now: Instant) {
    holds.resize(levels.len(), (OFF_DB, now));
    for (h, &l) in holds.iter_mut().zip(levels) {
        if l >= h.0 || now.duration_since(h.1) > HOLD {
            *h = (l, now);
        }
    }
}

/// Raise requests from a second `mixer`: each connection is one.
fn raise_requests() -> impl iced::futures::Stream<Item = ()> {
    iced::stream::channel(4, async |mut out: iced::futures::channel::mpsc::Sender<()>| {
        use iced::futures::{SinkExt, StreamExt};
        let Some(listener) = RAISE.lock().unwrap().take() else { return };
        let (tx, mut rx) = iced::futures::channel::mpsc::unbounded::<()>();
        std::thread::spawn(move || {
            for c in listener.incoming() {
                if c.is_ok() && tx.unbounded_send(()).is_err() {
                    return;
                }
            }
        });
        while let Some(()) = rx.next().await {
            let _ = out.send(()).await;
        }
    })
}

/// Events from the daemon, reconnecting when it goes away.
fn daemon_events() -> impl iced::futures::Stream<Item = Incoming> {
    iced::stream::channel(64, async |mut out: iced::futures::channel::mpsc::Sender<Incoming>| {
        loop {
            let (tx, rx) = std::sync::mpsc::channel::<Incoming>();
            let reader = tokio::task::spawn_blocking(move || {
                let mut c = match crate::daemon::connect(Encoding::Binary) {
                    Ok(c) => c,
                    Err(crate::ipc::ClientError::DaemonOlder { daemon, .. }) => {
                        let _ = tx.send(Incoming::Older(daemon));
                        return;
                    }
                    Err(e) => {
                        let _ = tx.send(Incoming::Lost(e.to_string()));
                        return;
                    }
                };
                match c.request(Req::Subscribe { meters: true }) {
                    Ok(crate::ipc::Reply::Status(s)) => {
                        let _ = tx.send(Incoming::Status(s));
                    }
                    Ok(_) => {}
                    Err(e) => {
                        let _ = tx.send(Incoming::Lost(e.to_string()));
                        return;
                    }
                }
                loop {
                    let msg = match c.next_event() {
                        Ok(Event::Status(s)) => Incoming::Status(s),
                        Ok(Event::Meters { meters, .. }) => Incoming::Meters(meters),
                        Ok(Event::Panel { what, .. }) => Incoming::Panel(what),
                        Err(e) => {
                            let _ = tx.send(Incoming::Lost(e.to_string()));
                            return;
                        }
                    };
                    if tx.send(msg).is_err() {
                        return;
                    }
                }
            });
            let rx = Arc::new(Mutex::new(rx));
            loop {
                let rx2 = rx.clone();
                let next = tokio::task::spawn_blocking(move || rx2.lock().unwrap().recv()).await;
                match next {
                    Ok(Ok(m)) => {
                        let lost = matches!(m, Incoming::Lost(_) | Incoming::Older(_));
                        if out.send(m).await.is_err() {
                            return;
                        }
                        if lost {
                            break;
                        }
                    }
                    _ => break,
                }
            }
            let _ = reader.await;
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    })
}

// ---- styles -----------------------------------------------------------------

fn bg(c: Color) -> container::Style {
    container::Style { background: Some(Background::Color(c)), text_color: Some(TEXT), ..Default::default() }
}

fn panel_style(c: Color) -> container::Style {
    container::Style {
        background: Some(Background::Color(c)),
        border: Border { color: LINE, width: 0.0, radius: 4.0.into() },
        text_color: Some(TEXT),
        ..Default::default()
    }
}

fn flat(c: Color) -> button::Style {
    button::Style { background: None, text_color: c, border: Border::default(), ..Default::default() }
}

fn value_style() -> button::Style {
    button::Style {
        background: Some(Background::Color(BG)),
        text_color: TEXT,
        border: Border { color: LINE, width: 1.0, radius: 3.0.into() },
        ..Default::default()
    }
}

fn pill(on: bool, c: Color, edited: bool) -> button::Style {
    button::Style {
        background: Some(Background::Color(if on { c } else { Color::from_rgb(0.16, 0.165, 0.18) })),
        text_color: if on { BG } else { DIM },
        border: Border { color: if edited { c } else { Color::TRANSPARENT }, width: 1.0, radius: 3.0.into() },
        ..Default::default()
    }
}

impl App {
    /// Whether the window offers `op`: on the real card only changes whose
    /// writes are verified (spec §6.2, §8.6); the simulator takes all.
    fn offers(&self, p: &Profile, desk: &crate::desk::Desk, op: &Op) -> bool {
        if crate::runtime::simulated() {
            return true;
        }
        let mut c = self.offered.borrow_mut();
        if c.0.as_ref() != Some(desk) {
            *c = (Some(desk.clone()), Default::default());
        }
        *c.1.entry(format!("{op:?}")).or_insert_with(|| crate::desk::image::op_verified(p, desk, op))
    }
}

fn toggle_btn<'a>(label: &'a str, on: bool, c: Color, msg: Message) -> button::Button<'a, Message> {
    button(text(label).size(12).align_x(Alignment::Center).width(Length::Fill))
        .width(30)
        .padding([3, 4])
        .style(move |_, _| pill(on, c, false))
        .on_press(msg)
}

fn knob_badge<'a>(on: bool) -> Element<'a, Message> {
    if on {
        container(text("knob").size(10).color(DIM)).padding([0, 6]).style(|_| panel_style(BG)).into()
    } else {
        text("").size(10).into()
    }
}

fn card<'a>(content: iced::widget::Column<'a, Message>) -> Element<'a, Message> {
    container(content.spacing(12)).max_width(480).padding(20).style(|_| panel_style(PANEL)).into()
}

/// A card in the header's switch: its id, shown with the model's name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceChoice(String, String);

impl DeviceChoice {
    fn of(d: &DeviceStatus) -> Self {
        DeviceChoice(d.id.clone(), format!("{} · {}", d.name, d.id))
    }
}

impl std::fmt::Display for DeviceChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.1)
    }
}
