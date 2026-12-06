//! The mixer window: state, messages, the daemon link, the header and the
//! status line (spec §8.1). The pages and overlays are in the submodules.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use iced::futures::SinkExt;
use iced::widget::{Space, button, column, container, opaque, row, stack, text};
use iced::{Alignment, Color, Element, Length, Subscription, Task, keyboard};
use iced_aw::DropDown;
use iced_aw::drop_down::Alignment as Drop;

use super::controls::Bar;
use super::model::{self, GroupKind};
use super::theme::{self, BG, Icon, LINE, PANEL, TX, TX2, TX3, UI5, UI6, WARN};
use crate::desk::ops::{Op, OpError};
use crate::desk::{Desk, OFF_DB};
use crate::device::Meters;
use crate::ipc::{CardState, Client, DaemonError, DeviceStatus, Encoding, Event, PresetInfo, Reply, Req, Status};
use crate::profile::{self, Profile};
use crate::ui::driver;

mod device;
mod firmware;
mod inputs;
mod menus;
mod mixer;
mod sheets;
mod side;

use sheets::{Wizard, WizardMsg};

const HOLD: Duration = Duration::from_secs(2);
/// How fast a meter falls once the signal drops, in dB per second. The
/// card is read at 20 Hz; the window draws every frame between reads, so
/// a level rises at once and falls smoothly instead of in 50 ms steps.
const FALL_DB_S: f32 = 24.0;
/// Below this width the window takes its 900 px layout (spec §8.6).
const NARROW: f32 = 1080.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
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
    Presets,
    Close,
    EditMix(usize),
    Dim,
    Mono,
    Cut,
    Alt,
    /// Escape: a value being typed or an open menu is dropped.
    Cancel,
}

/// The one open menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Menu {
    Device,
    Preset,
    /// An output's source menu; `sides` opens Left and right separately.
    Output {
        key: String,
        sides: bool,
    },
    Talk,
}

/// A value being typed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Field {
    Send { input: String, mix: usize },
    Master(usize),
    Pan { input: String, mix: usize },
    Rename { key: String, pair: bool },
}

/// What a sheet asks before something is done.
#[derive(Debug, Clone, PartialEq)]
pub enum Confirm {
    /// An output source that bypasses the knob; the master it lowers.
    Knob {
        op: Op,
        lowered: Option<f32>,
    },
    /// A preset that makes an output bypass the knob.
    PresetKnob {
        name: String,
        output: String,
    },
    /// A preset that turns Mute speakers off.
    Unmute {
        name: String,
    },
    Reset,
}

#[derive(Debug, Clone)]
pub enum Message {
    Daemon(Incoming),
    Apply(Op),
    /// A coalesced change was answered: the next one of its kind goes.
    Answered(String, Result<(), String>),
    Done(Result<(), String>),
    NeedsConfirm(Op, Option<f32>),
    Ask(Confirm),
    Confirm(bool),
    /// The second choice of a sheet: Keep muted.
    ConfirmAlt,
    Edit(usize),
    Page(Page),
    Matrix(bool),
    Fold(GroupKind),
    Menu(Option<Menu>),
    /// An input's Solo; Ctrl+click leaves it alone.
    Solo(String, bool),
    ClearClips,
    Type(Field, String),
    TypeDone,
    Undo,
    Redo,
    Rescan,
    Mods(keyboard::Modifiers),
    Width(f32),
    /// The right column's edge is dragged; `true` when it is let go.
    SideWidth(f32, bool),
    Key(Hotkey),
    Tick,
    /// A display frame while a meter moves.
    Frame(Instant),
    /// A second `mixer` asked this window to come forward.
    Raise,
    Presets(Vec<PresetInfo>),
    /// The preset picked in the Device page's list.
    PresetPick(String),
    PresetLoad(String),
    PresetSave,
    PresetRevert,
    SaveAs(Option<String>),
    SaveAsDone,
    PresetDelete(String),
    PresetExport(String),
    PresetImport,
    SaveExport(String, String),
    ImportText(String),
    Unit(driver::Unit),
    StartAtLogin(bool),
    RestartDriver,
    RestartPipeWire,
    ShowLog,
    Log(String),
    /// Selection, scrolling and Ctrl+C in the log; edits are dropped.
    LogAction(iced::widget::text_editor::Action),
    CopyLog,
    CloseLog,
    Wizard(WizardMsg),
    MetersOnly,
    GoUpdate,
    SelectDevice(String),
    Firmware(firmware::FwMsg),
    Restore,
    Accept,
    Copy(String),
    /// Ask the process with this pid to quit (BiD holding the card).
    QuitProcess(u32),
}

pub struct App {
    status: Option<Status>,
    /// The daemon's last status as it came, without the local changes: a
    /// refused change is undone on screen by showing it again.
    truth: Option<Status>,
    profile: Option<Arc<Profile>>,
    lost: Option<String>,
    older: Option<String>,
    editing: usize,
    page: Page,
    matrix: bool,
    width: f32,
    /// The right column's width as dragged; kept in `window.toml`.
    side: f32,
    folded_digital: bool,
    folded_computer: bool,
    menu: Option<Menu>,
    typing: Option<(Field, String)>,
    presets: Vec<PresetInfo>,
    preset_pick: Option<String>,
    save_as: Option<String>,
    confirm: Option<Confirm>,
    /// The card picked in the device menu when more than one is connected.
    selected: Option<String>,
    fw_confirm: Option<firmware::FwAction>,
    fw_checking: bool,
    wizard: Option<Wizard>,
    meters_only: bool,
    /// The last card shown, drawn under the sheet once it is gone.
    ghost: Option<DeviceStatus>,
    unit: Option<driver::Unit>,
    log: Option<iced::widget::text_editor::Content>,
    error: Option<(String, Instant)>,
    panel: Option<(String, Instant)>,
    meters: Option<Meters>,
    /// What the meters show: the card's levels with their fall and hold.
    shown_in: Vec<Shown>,
    shown_bus: Vec<Shown>,
    last_frame: Option<Instant>,
    mods: keyboard::Modifiers,
    /// Requests go to one thread in the order they were made: a drag's
    /// last value must be the last applied.
    requests: std::sync::mpsc::Sender<Job>,
    /// A drag's change on its way to the daemon, by kind: one at a time
    /// goes, the newest waits in `queued`, the ones between are dropped.
    in_flight: HashMap<String, Op>,
    queued: HashMap<String, Op>,
    /// Which changes the card may get, for the desk they were asked of.
    offered: std::cell::RefCell<(Option<Desk>, HashMap<String, bool>)>,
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
    let s = theme::settings();
    iced::application(App::new, App::update, App::view)
        .title("audient-desk")
        .theme(|_: &App| theme::theme())
        .subscription(App::subscription)
        .default_font(s.default_font)
        .font(theme::fonts()[0].clone())
        .settings(s)
        // `window` replaces all window settings, so the size comes after.
        .window(iced::window::Settings {
            min_size: Some(iced::Size::new(900.0, 560.0)),
            // The basename of the desktop file: without it a Wayland panel
            // cannot match the window to its icon and name.
            platform_specific: iced::window::settings::PlatformSpecific { application_id: "audient-desk".into(), ..Default::default() },
            ..Default::default()
        })
        .window_size((1200.0, 760.0))
        .run()
}

impl App {
    fn new() -> (App, Task<Message>) {
        (App::with_link(request_thread()), Task::none())
    }

    /// A window that talks to no daemon: its requests go nowhere. Tests and
    /// screenshots must never reach a running driver, hence a card.
    fn detached() -> App {
        App::with_link(std::sync::mpsc::channel().0)
    }

    fn with_link(requests: std::sync::mpsc::Sender<Job>) -> App {
        App {
            status: None,
            truth: None,
            profile: None,
            lost: None,
            older: None,
            editing: 0,
            page: Page::Mixer,
            matrix: false,
            width: 1200.0,
            side: side::load_width(),
            folded_digital: true,
            folded_computer: false,
            menu: None,
            typing: None,
            presets: Vec::new(),
            preset_pick: None,
            save_as: None,
            confirm: None,
            selected: None,
            fw_confirm: None,
            fw_checking: false,
            wizard: None,
            meters_only: false,
            ghost: None,
            unit: None,
            log: None,
            error: None,
            panel: None,
            meters: None,
            shown_in: vec![],
            shown_bus: vec![],
            last_frame: None,
            mods: keyboard::Modifiers::empty(),
            requests,
            in_flight: HashMap::new(),
            queued: HashMap::new(),
            offered: Default::default(),
        }
    }

    // ---- for screenshots ----------------------------------------------------

    /// A window with a given status, for rendering without a daemon.
    pub fn preview(status: Status, meters: Option<Meters>) -> App {
        let mut app = App::detached();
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

    pub fn set_width(&mut self, w: f32) {
        let _ = self.update(Message::Width(w));
    }

    /// Something from the daemon, as if it came over the socket.
    pub fn feed(&mut self, i: Incoming) {
        let _ = self.update(Message::Daemon(i));
    }

    /// Show a page by name, for screenshots: `mixer`, `matrix`, `inputs`,
    /// `device`, `names` (Device with a rename PipeWire has not taken), `menus` (the preset menu), `source` (an output's sides
    /// menu), `confirm`, `firstrun1`…`firstrun4`.
    pub fn show(&mut self, page: &str) {
        self.matrix = page == "matrix";
        self.page = match page {
            "inputs" => Page::Inputs,
            "device" | "names" => Page::Device,
            _ => Page::Mixer,
        };
        match page {
            "menus" => self.menu = Some(Menu::Preset),
            "source" => self.menu = Some(Menu::Output { key: "speakers".into(), sides: true }),
            "talk" => self.menu = Some(Menu::Talk),
            "confirm" => {
                let op = Op::OutputSource { output: "speakers".into(), source: crate::desk::OutSource::Mix("a".into()), confirmed: false };
                let lowered = self.device().map(|d| d.desk.monitor.level);
                self.confirm = Some(Confirm::Knob { op, lowered });
            }
            "unmute" => self.confirm = Some(Confirm::Unmute { name: "Streaming".into() }),
            "log" => {
                let lines = [
                    "12-06 16:55:50  Started audient-desk driver for Audient iD interfaces.",
                    "12-06 16:56:12  ERROR firmware: usb: short DFU answer: 56 of 64 bytes",
                    "12-06 16:57:01  ERROR nusb::error: interface is busy (errno 16)",
                    "12-06 17:03:24  audient-desk.service: Consumed 4.804s CPU time over 7min 32.517s wall clock time, 11.7M memory peak.",
                    "12-06 17:03:24  Stopped audient-desk driver for Audient iD interfaces.",
                ];
                let _ = self.update(Message::Log(lines.join("\n")));
            }
            _ => {}
        }
        if let Some(step) = page.strip_prefix("firstrun").and_then(|s| s.parse().ok()) {
            if self.wizard.is_none() {
                self.wizard = self.profile.as_deref().map(Wizard::new);
            }
            if let Some(w) = &mut self.wizard {
                w.step = step;
                w.mics[0].1 = true;
                w.mics[0].2 = "MV7".into();
            }
        }
    }

    // ---- state helpers ------------------------------------------------------

    /// The pages are laid out narrow when the room left of the right
    /// column is what a 1080 px window leaves beside a column at its least.
    fn narrow(&self) -> bool {
        self.width - self.side_width() < NARROW - side::MIN_WIDTH
    }

    /// The card on screen: the one picked in the menu, else the first.
    fn device(&self) -> Option<&DeviceStatus> {
        let devices = &self.status.as_ref()?.devices;
        devices.iter().find(|d| Some(&d.id) == self.selected.as_ref()).or_else(|| devices.first())
    }

    /// The card requests go to; `None` lets the daemon pick the only one.
    fn dev(&self) -> Option<String> {
        self.device().map(|d| d.id.clone())
    }

    fn device_mut(&mut self) -> Option<&mut DeviceStatus> {
        let sel = self.selected.clone();
        let devices = &mut self.status.as_mut()?.devices;
        let k = devices.iter().position(|d| Some(&d.id) == sel.as_ref()).unwrap_or(0);
        devices.get_mut(k)
    }

    fn mix_key(&self, k: usize) -> String {
        self.device().and_then(|d| d.desk.mixes.get(k)).map(|m| m.key.clone()).unwrap_or_default()
    }

    /// Is a group folded into a narrow column? At 900 px the two foldable
    /// groups work as an accordion: one of them is open.
    fn folded(&self, g: GroupKind) -> bool {
        match g {
            GroupKind::Mics => false,
            GroupKind::Digital => self.folded_digital || (self.narrow() && !self.folded_computer),
            GroupKind::Computer => self.folded_computer,
        }
    }

    /// One meter channel of an input row or a bus column.
    fn bar(&self, bus: bool, k: usize) -> Bar {
        let Some(m) = &self.meters else { return Bar::SILENT };
        let (shown, clips) = if bus { (&self.shown_bus, &m.bus_clip) } else { (&self.shown_in, &m.in_clip) };
        let s = shown.get(k);
        Bar { level: s.map_or(OFF_DB, |s| s.level), peak: s.map_or(OFF_DB, |s| s.peak), clip: clips.get(k).copied().unwrap_or(false) }
    }

    fn bus_bars(&self, p: &Profile, k: usize) -> Vec<Bar> {
        p.file.buses.get(k).map(|b| b.columns.iter().map(|c| self.bar(true, usize::from(*c))).collect()).unwrap_or_default()
    }

    fn tap_levels(&self, p: &Profile, taps: &[model::Tap]) -> Vec<f32> {
        taps.iter()
            .flat_map(|t| match t {
                model::Tap::Bus(k) => self.bus_bars(p, *k),
                model::Tap::Row(r) => vec![self.bar(false, *r)],
            })
            .map(|b| b.level)
            .collect()
    }

    /// Whether the window offers `op`: on the real card only changes whose
    /// writes are verified (spec §6.2, §8.6); the simulator takes all.
    fn offers(&self, p: &Profile, desk: &Desk, op: &Op) -> bool {
        if crate::runtime::simulated() {
            return true;
        }
        let mut c = self.offered.borrow_mut();
        if c.0.as_ref() != Some(desk) {
            *c = (Some(desk.clone()), Default::default());
        }
        *c.1.entry(format!("{op:?}")).or_insert_with(|| crate::desk::image::op_verified(p, desk, op))
    }

    // ---- requests -----------------------------------------------------------

    fn subscription(&self) -> Subscription<Message> {
        // Frames only while a meter falls: a still window draws nothing.
        let frames = if self.meters_move() { iced::window::frames().map(Message::Frame) } else { Subscription::none() };
        Subscription::batch([
            Subscription::run(daemon_events).map(Message::Daemon),
            iced::event::listen_with(events),
            iced::time::every(Duration::from_millis(250)).map(|_| Message::Tick),
            Subscription::run(raise_requests).map(|()| Message::Raise),
            frames,
        ])
    }

    fn meters_move(&self) -> bool {
        let Some(m) = &self.meters else { return false };
        let moving = |shown: &[Shown], levels: &[f32]| shown.iter().zip(levels).any(|(s, &l)| s.moving(l));
        moving(&self.shown_in, &m.inputs) || moving(&self.shown_bus, &m.buses)
    }

    fn send(&self, req: Req) -> Task<Message> {
        self.send_then(req, |_| Message::Done(Ok(())))
    }

    fn send_then(&self, req: Req, ok: impl Fn(Reply) -> Message + Send + 'static) -> Task<Message> {
        let (back, answer) = iced::futures::channel::oneshot::channel();
        let _ = self.requests.send((req.clone(), back));
        Task::perform(
            async move {
                answer.await.unwrap_or_else(|_| Err(crate::ipc::ClientError::Io(std::io::Error::other("the request thread stopped"))))
            },
            move |r| match r {
                Ok(reply) => ok(reply),
                Err(e) => refused(&req, e),
            },
        )
    }

    fn fetch_presets(&self) -> Task<Message> {
        self.send_then(Req::Presets { device: self.dev() }, |r| match r {
            Reply::Presets(v) => Message::Presets(v),
            _ => Message::Done(Ok(())),
        })
    }

    /// A change: a drag's steps go one at a time, the newest one next; the
    /// window shows each at once.
    fn apply(&mut self, op: Op) -> Task<Message> {
        let Some(key) = coalesce_key(&op) else { return self.send(Req::Apply { device: self.dev(), op }) };
        self.apply_locally(&op);
        if self.in_flight.contains_key(&key) {
            self.queued.insert(key, op);
            return Task::none();
        }
        self.go(key, op)
    }

    fn go(&mut self, key: String, op: Op) -> Task<Message> {
        self.in_flight.insert(key.clone(), op.clone());
        let (back, answer) = iced::futures::channel::oneshot::channel();
        let _ = self.requests.send((Req::Apply { device: self.dev(), op }, back));
        Task::perform(
            async move { answer.await.map_err(|_| "the request thread stopped".to_string()).and_then(|r| r.map_err(|e| e.to_string())) },
            move |r| Message::Answered(key.clone(), r.map(|_| ())),
        )
    }

    fn apply_locally(&mut self, op: &Op) {
        let Some(p) = self.profile.clone() else { return };
        if let Some(d) = self.device_mut() {
            let _ = crate::desk::ops::apply(&p, &mut d.desk, op);
        }
    }

    // ---- update -------------------------------------------------------------

    fn update(&mut self, m: Message) -> Task<Message> {
        match m {
            Message::Daemon(Incoming::Status(s)) => self.on_status(s),
            Message::Daemon(Incoming::Meters(m)) => {
                let now = Instant::now();
                rise(&mut self.shown_in, &m.inputs, now);
                rise(&mut self.shown_bus, &m.buses, now);
                self.meters = Some(m);
            }
            Message::Daemon(Incoming::Panel(what)) => self.panel = Some((format!("{what} changed on the interface"), Instant::now())),
            Message::Daemon(Incoming::Lost(why)) => {
                self.lost = Some(why);
                self.meters = None;
                self.shown_in.clear();
                self.shown_bus.clear();
            }
            Message::Daemon(Incoming::Older(v)) => {
                self.lost = Some(format!("the driver is version {v}"));
                self.older = Some(v);
            }
            Message::Apply(op) => {
                // A choice in a menu closes it.
                if matches!(op, Op::OutputSource { .. } | Op::Loopback { .. } | Op::TalkbackSource { .. }) {
                    self.menu = None;
                }
                if let Op::OutputSource { source: crate::desk::OutSource::Mix(m), .. } = &op
                    && let Some(k) = self.device().and_then(|d| d.desk.mix_idx(m))
                {
                    self.editing = k;
                }
                return self.apply(op);
            }
            Message::Answered(key, r) => {
                self.in_flight.remove(&key);
                if let Err(e) = r {
                    self.queued.remove(&key);
                    self.error = Some((e, Instant::now()));
                    // A refusal sends no status: the control goes back to
                    // what the daemon holds.
                    if let Some(t) = self.truth.clone() {
                        self.on_status(t);
                    }
                } else if let Some(op) = self.queued.remove(&key) {
                    return self.go(key, op);
                }
            }
            Message::Done(Ok(())) => {}
            Message::Done(Err(e)) => {
                // A failed check answers here, not with Checked.
                self.fw_checking = false;
                self.error = Some((e, Instant::now()));
            }
            Message::NeedsConfirm(op, lowered) => self.confirm = Some(Confirm::Knob { op, lowered }),
            Message::Ask(c) => {
                self.menu = None;
                self.confirm = Some(c);
            }
            Message::Confirm(yes) => return self.confirmed(yes, Some(true)),
            Message::ConfirmAlt => return self.confirmed(true, Some(false)),
            Message::Edit(k) => {
                let left = self.leave_field();
                self.editing = k;
                return left;
            }
            Message::Page(t) => {
                let left = self.leave_field();
                self.page = t;
                self.menu = None;
                if t == Page::Device {
                    return Task::batch([left, self.fetch_presets(), fetch_unit()]);
                }
                return left;
            }
            Message::Matrix(on) => {
                self.matrix = on;
                return self.leave_field();
            }
            Message::Fold(g) => {
                let left = self.leave_field();
                let fold = !self.folded(g);
                match g {
                    GroupKind::Digital => self.folded_digital = fold,
                    GroupKind::Computer => self.folded_computer = fold,
                    GroupKind::Mics => {}
                }
                // At 900 px one of the two is open.
                if self.narrow() {
                    match g {
                        GroupKind::Digital => self.folded_computer = !fold,
                        GroupKind::Computer => self.folded_digital = !fold,
                        GroupKind::Mics => {}
                    }
                }
                return left;
            }
            Message::Menu(m) => {
                self.menu = if self.menu == m && !matches!(m, Some(Menu::Output { .. })) { None } else { m };
                if self.menu == Some(Menu::Preset) {
                    return self.fetch_presets();
                }
            }
            Message::Solo(input, on) => {
                let op = if self.mods.control() { Op::SoloOnly { input } } else { Op::Solo { input, on: !on } };
                return self.apply(op);
            }
            Message::ClearClips => return self.send(Req::ClearClips { device: self.dev() }),
            Message::Type(f, t) => {
                let opened = self.typing.as_ref().is_none_or(|(g, _)| *g != f);
                if opened {
                    let left = self.leave_field();
                    // A name is typed into a field that is always there and
                    // has the focus already; focusing it again would move
                    // the caret to the end.
                    let focus = if matches!(f, Field::Rename { .. }) { Task::none() } else { focus_edit() };
                    self.typing = Some((f, t));
                    return Task::batch([left, focus]);
                }
                self.typing = Some((f, t));
            }
            Message::TypeDone => return self.typed(),
            Message::Undo => return self.send(Req::Undo { device: self.dev() }),
            Message::Redo => return self.send(Req::Redo { device: self.dev() }),
            Message::Rescan => return self.send(Req::Rescan),
            Message::Mods(m) => self.mods = m,
            Message::Width(w) => self.width = w,
            Message::SideWidth(w, done) => {
                self.side = w;
                if done {
                    side::save_width(self.side_width());
                }
            }
            Message::Key(k) => return self.hotkey(k),
            Message::Presets(v) => self.presets = v,
            Message::PresetPick(n) => self.preset_pick = Some(n),
            Message::PresetLoad(name) => {
                self.menu = None;
                return self.load_preset(name, false, None);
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
                    return self.load_preset(name, false, None);
                }
            }
            Message::SaveAs(t) => {
                self.menu = None;
                let opened = self.save_as.is_none() && t.is_some();
                self.save_as = t;
                if opened {
                    return focus_edit();
                }
            }
            Message::SaveAsDone => {
                let name = self.save_as.as_deref().unwrap_or_default().trim().to_string();
                if !name.is_empty() {
                    self.save_as = None;
                    self.preset_pick = Some(name.clone());
                    return self.send(Req::PresetSave { device: self.dev(), name }).chain(self.fetch_presets());
                }
            }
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
            Message::Unit(u) => self.unit = Some(u),
            Message::StartAtLogin(on) => {
                return Task::perform(
                    async move { tokio::task::spawn_blocking(move || driver::set_enabled(on)).await.unwrap_or_else(|e| Err(e.to_string())) },
                    Message::Done,
                )
                .chain(fetch_unit());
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
            Message::Log(t) => {
                let mut c = iced::widget::text_editor::Content::with_text(&t);
                // Open at the newest lines.
                c.perform(iced::widget::text_editor::Action::Move(iced::widget::text_editor::Motion::DocumentEnd));
                self.log = Some(c);
            }
            Message::LogAction(a) => {
                if let Some(c) = &mut self.log
                    && !a.is_edit()
                {
                    c.perform(a);
                }
            }
            Message::CopyLog => {
                if let Some(c) = &self.log {
                    return iced::clipboard::write(c.text());
                }
            }
            Message::CloseLog => self.log = None,
            Message::Wizard(m) => return self.wizard_update(m),
            Message::MetersOnly => self.meters_only = true,
            Message::GoUpdate => {
                self.meters_only = true;
                self.page = Page::Device;
            }
            Message::Firmware(m) => return self.firmware_update(m),
            Message::SelectDevice(id) => {
                // The name goes to the card it was typed for.
                let left = self.leave_field();
                self.selected = Some(id);
                self.menu = None;
                self.editing = 0;
                return Task::batch([left, self.fetch_presets()]);
            }
            Message::Restore => return self.send(Req::Restore { device: self.dev() }),
            Message::Accept => return self.send(Req::Accept { device: self.dev() }),
            Message::Copy(t) => return iced::clipboard::write(t),
            Message::QuitProcess(pid) => {
                // Only the process the driver names now: a pid from a status
                // that has passed may belong to something else.
                let holds = self
                    .status
                    .as_ref()
                    .is_some_and(|s| s.problems.iter().any(|p| matches!(p, crate::ipc::Problem::UsedBy { pid: q, .. } if *q == pid)));
                if !holds || pid == 0 {
                    return self.send(Req::Rescan);
                }
                let r = rustix::process::Pid::from_raw(pid as i32)
                    .ok_or_else(|| "bad pid".to_string())
                    .and_then(|p| rustix::process::kill_process(p, rustix::process::Signal::TERM).map_err(|e| e.to_string()));
                if let Err(e) = r {
                    self.error = Some((format!("could not quit process {pid}: {e}"), Instant::now()));
                }
                return self.send(Req::Rescan);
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
            Message::Frame(now) => {
                let dt = self.last_frame.map_or(0.0, |t| now.saturating_duration_since(t).as_secs_f32().min(0.1));
                if let Some(m) = &self.meters {
                    fall(&mut self.shown_in, &m.inputs, now, dt);
                    fall(&mut self.shown_bus, &m.buses, now, dt);
                }
                self.last_frame = if self.meters_move() { Some(now) } else { None };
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

    fn on_status(&mut self, mut s: Status) {
        self.truth = Some(s.clone());
        self.lost = None;
        self.older = None;
        // A card that went away stays on screen, under the sheet that says so.
        if s.devices.is_empty() {
            self.ghost = self.device().cloned().or(self.ghost.take());
        } else {
            self.ghost = None;
        }
        let shown = s.devices.iter().position(|d| Some(&d.id) == self.selected.as_ref()).unwrap_or(0);
        if let Some(d) = s.devices.get(shown)
            && self.profile.as_ref().is_none_or(|p| p.model() != d.model)
        {
            self.profile = profile::by_model(&d.model).map(Arc::new);
        }
        if let (Some(d), Some(p)) = (s.devices.get_mut(shown), self.profile.clone()) {
            // Changes still on their way: the echo of an older step must
            // not pull a control back. They are absolute, so applying one
            // again is harmless.
            for op in self.in_flight.values().chain(self.queued.values()) {
                let _ = crate::desk::ops::apply(&p, &mut d.desk, op);
            }
            self.editing = self.editing.min(d.desk.mixes.len().saturating_sub(1));
            if d.first_run_done {
                self.wizard = None;
            } else if self.wizard.is_none() {
                self.wizard = Some(Wizard::new(&p));
            }
        }
        self.status = Some(s);
    }

    fn load_preset(&self, name: String, confirmed: bool, unmute: Option<bool>) -> Task<Message> {
        self.send(Req::PresetLoad { device: self.dev(), name, confirmed, unmute })
    }

    fn confirmed(&mut self, yes: bool, unmute: Option<bool>) -> Task<Message> {
        let Some(c) = self.confirm.take() else { return Task::none() };
        if !yes {
            return Task::none();
        }
        match c {
            Confirm::Knob { op: Op::OutputSource { output, source, .. }, .. } => {
                if let crate::desk::OutSource::Mix(m) = &source
                    && let Some(k) = self.device().and_then(|d| d.desk.mix_idx(m))
                {
                    self.editing = k;
                }
                self.apply(Op::OutputSource { output, source, confirmed: true })
            }
            Confirm::Knob { .. } => Task::none(),
            Confirm::PresetKnob { name, .. } => self.load_preset(name, true, None),
            Confirm::Unmute { name } => self.load_preset(name, true, unmute),
            Confirm::Reset => self.send(Req::Reset { device: self.dev() }),
        }
    }

    /// The field typed in is left without Enter: a name is kept, as a name
    /// field does elsewhere; a half-typed number is dropped, since applying
    /// it could jump a level the user never confirmed.
    fn leave_field(&mut self) -> Task<Message> {
        if matches!(self.typing, Some((Field::Rename { .. }, _))) {
            return self.typed();
        }
        self.typing = None;
        Task::none()
    }

    fn typed(&mut self) -> Task<Message> {
        let Some((f, t)) = self.typing.take() else { return Task::none() };
        let level = || model::parse_level(&t);
        let bad = |what: &str| Some((format!("{t}: {what}"), Instant::now()));
        match f {
            Field::Send { input, mix } => match level() {
                Some(db) => return self.apply(Op::SendLevel { input, mix: self.mix_key(mix), db }),
                None => self.error = bad("type a level such as -6 or -inf"),
            },
            Field::Master(mix) => match level() {
                Some(db) => return self.apply(Op::Master { mix: self.mix_key(mix), db }),
                None => self.error = bad("type a level such as -6 or -inf"),
            },
            Field::Pan { input, mix } => match crate::desk::ops::parse_pan(&t) {
                Some(pan) => return self.apply(Op::SendPan { input, mix: self.mix_key(mix), pan }),
                None => self.error = bad("pan is L100 … C … R100"),
            },
            Field::Rename { key, pair } => {
                let name = t.trim().to_string();
                if !name.is_empty() {
                    return self.apply(if pair { Op::RenamePair { pair: key, name } } else { Op::RenameInput { input: key, name } });
                }
            }
        }
        Task::none()
    }

    fn hotkey(&mut self, k: Hotkey) -> Task<Message> {
        if k == Hotkey::Cancel {
            self.typing = None;
            self.menu = None;
            return Task::none();
        }
        if k == Hotkey::Close {
            return iced::window::latest().and_then(iced::window::close);
        }
        // Nothing reaches the mixer under a sheet or the first run.
        if self.sheet().is_some() || self.save_as.is_some() || self.first_run_shown() {
            return Task::none();
        }
        // A field being typed in takes the keys without Ctrl.
        // Undo and Mute speakers too: a field's Ctrl+Z is not the mixer's.
        if self.typing.is_some() && matches!(k, Hotkey::Dim | Hotkey::Mono | Hotkey::EditMix(_) | Hotkey::Undo | Hotkey::Redo | Hotkey::Cut)
        {
            return Task::none();
        }
        let Some(d) = self.device() else { return Task::none() };
        let m = d.desk.monitor.clone();
        let mixes = d.desk.mixes.len();
        let own = d.preset.as_ref().is_some_and(|n| !crate::desk::preset::BUILTIN.contains(&n.as_str()));
        match k {
            Hotkey::Cancel | Hotkey::Close => Task::none(),
            Hotkey::Undo => self.update(Message::Undo),
            Hotkey::Redo => self.update(Message::Redo),
            Hotkey::Revert => self.update(Message::PresetRevert),
            Hotkey::Save if own => self.update(Message::PresetSave),
            Hotkey::Save => self.update(Message::SaveAs(Some(String::new()))),
            Hotkey::Presets => self.update(Message::Menu(Some(Menu::Preset))),
            Hotkey::EditMix(i) if i < mixes => self.update(Message::Edit(i)),
            Hotkey::EditMix(_) => Task::none(),
            // While Talk is on, Quieter is Talk's (protocol §9).
            Hotkey::Dim if m.talkback => Task::none(),
            Hotkey::Dim => self.apply(Op::Dim { on: !m.dim }),
            Hotkey::Mono => self.apply(Op::Listen { mode: model::listen_toggle(m.listen) }),
            Hotkey::Cut => self.apply(Op::Cut { on: !m.cut }),
            Hotkey::Alt => self.apply(Op::Alt { on: !m.alt }),
        }
    }

    // ---- view ---------------------------------------------------------------

    /// The first run takes the whole window (spec §8.8).
    fn first_run_shown(&self) -> bool {
        self.profile.is_some()
            && self.wizard.is_some()
            && self.device().is_some_and(|d| !d.first_run_done && d.state == CardState::Ok)
            && self.status.as_ref().is_none_or(|s| s.firmware.is_none())
    }

    pub fn view(&self) -> Element<'_, Message> {
        if let (Some(d), Some(p), Some(w)) = (self.device(), &self.profile, &self.wizard)
            && self.first_run_shown()
        {
            return self.first_run(p, d, w);
        }
        let body: Element<'_, Message> = match (self.device().or(self.ghost.as_ref()), &self.profile) {
            (Some(d), Some(p)) => {
                let page = match self.page {
                    Page::Mixer => self.mixer(p, d),
                    Page::Inputs => self.inputs_page(p, d),
                    Page::Device => self.device_page(p, d),
                };
                // The right column stays on every page (spec §8.1).
                row![page, self.right(p, d)].height(Length::Fill).into()
            }
            _ => Space::new().width(Length::Fill).height(Length::Fill).into(),
        };
        let main = column![self.header(), body, self.status_bar()];
        let base = container(main).style(|_| theme::fill(BG, 0.0)).width(Length::Fill).height(Length::Fill);
        let mut layers = stack![base];
        if let Some(sheet) = self.sheet() {
            let scrim = container(sheet).center(Length::Fill).style(|_| theme::fill(Color::from_rgba8(8, 9, 10, 0.55), 0.0));
            layers = layers.push(opaque(scrim));
        }
        layers.into()
    }

    fn header(&self) -> Element<'_, Message> {
        let d = self.device();
        let name = d.map(|d| d.name.clone()).unwrap_or_else(|| "No interface".into());
        let dev_btn = button(
            row![theme::logo(18.0), text(name).font(UI6).size(14), theme::icon(Icon::Chevron, TX2, 14.0)]
                .spacing(8)
                .align_y(Alignment::Center),
        )
        .padding([6, 8])
        .style(theme::ghost(TX, 5.0))
        .on_press(Message::Menu(Some(Menu::Device)));
        let dev = DropDown::new(dev_btn, self.device_menu(), self.menu == Some(Menu::Device))
            .width(286)
            .alignment(Drop::Bottom)
            .on_dismiss(Message::Menu(None));
        let tab = |t: Page, label: &'static str| {
            let on = self.page == t;
            let line = container(Space::new())
                .height(2)
                .width(Length::Fill)
                .style(move |_| theme::fill(if on { TX } else { Color::TRANSPARENT }, 1.0));
            // The underline is as wide as the label: a stack takes the size
            // of its first layer.
            button(iced::widget::stack![
                container(text(label).font(UI5).size(14).color(if on { TX } else { TX2 })).height(40).center_y(40),
                container(line).height(40).align_bottom(40),
            ])
            .padding([0, 2])
            .style(theme::ghost(TX, 0.0))
            .on_press(Message::Page(t))
        };
        let tabs = row![tab(Page::Mixer, "Mixer"), tab(Page::Inputs, "Inputs"), tab(Page::Device, "Device")].spacing(22);
        let mut bar = row![dev, Space::new().width(22), tabs, Space::new().width(Length::Fill)].align_y(Alignment::Center);
        if let Some(d) = d {
            let n = d.preset.clone().unwrap_or_else(|| "None".into());
            let mut r = row![text("Preset").color(TX3), text(n).color(TX)].spacing(6).align_y(Alignment::Center);
            if d.preset_changed {
                r = r.push(container(Space::new()).width(6).height(6).style(|_| theme::fill(TX2, 3.0)));
            }
            let pbtn = button(r.push(theme::icon(Icon::Chevron, TX2, 14.0)))
                .padding([0, 10])
                .height(28)
                .style(theme::ghost(TX, 5.0))
                .on_press(Message::Menu(Some(Menu::Preset)));
            bar = bar.push(
                DropDown::new(pbtn, self.preset_menu(d), self.menu == Some(Menu::Preset))
                    .width(250)
                    .alignment(Drop::Bottom)
                    .on_dismiss(Message::Menu(None)),
            );
            bar = bar.push(Space::new().width(10)).push(theme::vline(LINE, 20.0)).push(Space::new().width(10));
            let ur = |i: Icon, msg: Option<Message>| {
                button(theme::icon(i, if msg.is_some() { TX2 } else { theme::NA }, 18.0))
                    .padding(5)
                    .width(28)
                    .height(28)
                    .style(theme::ghost(TX, 5.0))
                    .on_press_maybe(msg)
            };
            bar = bar
                .push(ur(Icon::Undo, d.undo.as_ref().map(|_| Message::Undo)))
                .push(Space::new().width(4))
                .push(ur(Icon::Redo, d.redo.as_ref().map(|_| Message::Redo)));
        }
        container(bar)
            .padding([0, 8])
            .height(40)
            .width(Length::Fill)
            .style(|_| iced::widget::container::Style {
                border: iced::Border { color: LINE, width: 0.0, radius: 0.0.into() },
                ..theme::fill(PANEL, 0.0)
            })
            .into()
    }

    fn status_bar(&self) -> Element<'_, Message> {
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

/// What the daemon's refusal of a request means for the window.
fn refused(req: &Req, e: crate::ipc::ClientError) -> Message {
    use crate::ipc::ClientError;
    match (req, e) {
        (Req::Apply { op, .. }, ClientError::Daemon(DaemonError::Op(OpError::NeedsConfirm { lowers_master_to, .. }))) => {
            Message::NeedsConfirm(op.clone(), lowers_master_to)
        }
        // The confirmation names the preset that asked, not the one
        // clicked last.
        (Req::PresetLoad { name, .. }, ClientError::Daemon(DaemonError::Op(OpError::NeedsConfirm { output, .. }))) => {
            Message::Ask(Confirm::PresetKnob { name: name.clone(), output })
        }
        (Req::PresetLoad { .. }, ClientError::Daemon(DaemonError::PresetUnmutes(name))) => Message::Ask(Confirm::Unmute { name }),
        (_, e) => Message::Done(Err(e.to_string())),
    }
}

/// Changes a drag makes many of: one of each kind is on its way at a time.
fn coalesce_key(op: &Op) -> Option<String> {
    match op {
        Op::MonitorLevel { .. } => Some("monitor level".into()),
        Op::PhonesLevel { .. } => Some("phones level".into()),
        _ => op.gesture(),
    }
}

/// Window events the app follows: keys outside text fields, modifiers for
/// Ctrl+click, the width.
fn events(e: iced::Event, status: iced::event::Status, _: iced::window::Id) -> Option<Message> {
    use iced::keyboard::Event as K;
    match e {
        iced::Event::Keyboard(K::ModifiersChanged(m)) => Some(Message::Mods(m)),
        iced::Event::Window(iced::window::Event::Resized(s)) => Some(Message::Width(s.width)),
        // A held key would toggle Mute speakers at the repeat rate.
        iced::Event::Keyboard(K::KeyPressed { key, physical_key, modifiers: m, repeat: false, .. }) => {
            // The field takes Escape too; it still cancels the typing.
            if key == keyboard::Key::Named(keyboard::key::Named::Escape) {
                return Some(Message::Key(Hotkey::Cancel));
            }
            if status == iced::event::Status::Captured {
                return None;
            }
            // By the key's place, not its letter: Ctrl+Z is Ctrl+Я on a
            // Russian layout and must still undo.
            let c = key.to_latin(physical_key)?.to_ascii_lowercase();
            let k = match (m.control(), m.shift(), m.alt(), c) {
                (true, false, false, 'z') => Hotkey::Undo,
                (true, true, false, 'z') | (true, false, false, 'y') => Hotkey::Redo,
                (true, false, false, 'r') => Hotkey::Revert,
                (true, false, false, 's') => Hotkey::Save,
                (true, false, false, 'o') => Hotkey::Presets,
                (true, false, false, 'w' | 'q') => Hotkey::Close,
                (true, false, false, 'm') => Hotkey::Cut,
                (true, false, false, 'a') => Hotkey::Alt,
                (false, false, false, 'd') => Hotkey::Dim,
                (false, false, false, 'm') => Hotkey::Mono,
                (false, false, false, '1') => Hotkey::EditMix(0),
                (false, false, false, '2') => Hotkey::EditMix(1),
                (false, false, false, '3') => Hotkey::EditMix(2),
                _ => return None,
            };
            Some(Message::Key(k))
        }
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

/// Where the settings live, with the home folder as `~`.
fn config_dir() -> String {
    let dir = crate::runtime::config_dir();
    match std::env::var_os("HOME").and_then(|h| dir.strip_prefix(h).ok().map(|r| r.to_path_buf())) {
        Some(rest) => format!("~/{}", rest.display()),
        None => dir.display().to_string(),
    }
}

fn fetch_unit() -> Task<Message> {
    Task::perform(async { tokio::task::spawn_blocking(driver::unit).await.unwrap_or_default() }, Message::Unit)
}

/// One meter channel as drawn: the level falls at `FALL_DB_S`, the peak
/// stays for `HOLD`, then falls the same way.
#[derive(Debug, Clone, Copy)]
struct Shown {
    level: f32,
    peak: f32,
    /// When the peak was last raised.
    since: Instant,
}

impl Shown {
    /// Below the meter's floor nothing is drawn, so nothing moves.
    const FLOOR: f32 = -66.0;

    fn moving(&self, card: f32) -> bool {
        (self.level > card && self.level > Self::FLOOR) || (self.peak > self.level && self.peak > Self::FLOOR)
    }
}

/// A read from the card: a level rises at once.
fn rise(shown: &mut Vec<Shown>, levels: &[f32], now: Instant) {
    shown.resize(levels.len(), Shown { level: OFF_DB, peak: OFF_DB, since: now });
    for (s, &l) in shown.iter_mut().zip(levels) {
        s.level = s.level.max(l);
        if l >= s.peak {
            s.peak = l;
            s.since = now;
        }
    }
}

/// A frame `dt` seconds after the last: levels fall toward the card's.
fn fall(shown: &mut [Shown], levels: &[f32], now: Instant, dt: f32) {
    let step = FALL_DB_S * dt;
    for (s, &l) in shown.iter_mut().zip(levels) {
        s.level = (s.level - step).max(l);
        if s.level < Shown::FLOOR {
            s.level = l;
        }
        if now.saturating_duration_since(s.since) > HOLD {
            s.peak = (s.peak - step).max(s.level);
        }
        if s.peak < Shown::FLOOR {
            s.peak = s.level;
        }
    }
}

/// Raise requests from a second `mixer`: each connection is one.
fn raise_requests() -> impl iced::futures::Stream<Item = ()> {
    iced::stream::channel(4, async |mut out: iced::futures::channel::mpsc::Sender<()>| {
        use iced::futures::StreamExt;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_drag_sends_one_step_at_a_time_and_the_newest_next() {
        let mut app = App::detached();
        let op = |db| Op::SendLevel { input: "mic1".into(), mix: "a".into(), db };
        let _ = app.apply(op(-10.0));
        let _ = app.apply(op(-9.0));
        let _ = app.apply(op(-8.0));
        let key = coalesce_key(&op(0.0)).unwrap();
        assert_eq!(app.in_flight.get(&key), Some(&op(-10.0)));
        assert_eq!(app.queued.get(&key), Some(&op(-8.0)), "the steps between are dropped");
        let _ = app.update(Message::Answered(key.clone(), Ok(())));
        assert_eq!(app.in_flight.get(&key), Some(&op(-8.0)));
        assert!(app.queued.is_empty());
        let _ = app.update(Message::Answered(key.clone(), Ok(())));
        assert!(app.in_flight.is_empty());
    }

    #[test]
    fn a_typed_name_is_kept_when_the_page_changes_and_a_number_is_not() {
        let p = profile::by_model("id14mk2").unwrap();
        let mut app = App::detached();
        let dev = DeviceStatus { desk: Desk::factory(&p), ..sheets::tests::device(&p) };
        let _ = app.update(Message::Daemon(Incoming::Status(Status { devices: vec![dev], ..Default::default() })));
        let (tx, rx) = std::sync::mpsc::channel::<Job>();
        app.requests = tx;
        let sent = || rx.try_iter().filter_map(|(r, _)| if let Req::Apply { op, .. } = r { Some(op) } else { None }).collect::<Vec<_>>();
        let _ = app.update(Message::Page(Page::Inputs));
        let name = Field::Rename { key: "mic1".into(), pair: false };
        let _ = app.update(Message::Type(name, "Voice".into()));
        let _ = app.update(Message::Page(Page::Mixer));
        assert_eq!(sent(), vec![Op::RenameInput { input: "mic1".into(), name: "Voice".into() }]);
        let send = Field::Send { input: "mic1".into(), mix: 1 };
        let _ = app.update(Message::Type(send, "-6".into()));
        let _ = app.update(Message::Edit(0));
        assert!(app.typing.is_none());
        assert!(sent().is_empty(), "a half-typed level is dropped");
    }

    #[test]
    fn an_echo_does_not_pull_a_dragged_control_back() {
        let p = profile::by_model("id14mk2").unwrap();
        let mut app = App::detached();
        let dev = |desk: Desk| DeviceStatus { desk, ..sheets::tests::device(&p) };
        let _ = app.update(Message::Daemon(Incoming::Status(Status { devices: vec![dev(Desk::factory(&p))], ..Default::default() })));
        let _ = app.apply(Op::Master { mix: "a".into(), db: -3.0 });
        // The daemon's status from before the change arrives.
        let _ = app.update(Message::Daemon(Incoming::Status(Status { devices: vec![dev(Desk::factory(&p))], ..Default::default() })));
        assert_eq!(app.device().unwrap().desk.mixes[1].master, -3.0);
    }

    #[test]
    fn a_refused_change_goes_back_on_screen() {
        let p = profile::by_model("id14mk2").unwrap();
        let mut app = App::detached();
        let dev = |desk: Desk| DeviceStatus { desk, ..sheets::tests::device(&p) };
        let _ = app.update(Message::Daemon(Incoming::Status(Status { devices: vec![dev(Desk::factory(&p))], ..Default::default() })));
        let op = Op::Master { mix: "a".into(), db: -3.0 };
        let _ = app.apply(op.clone());
        assert_eq!(app.device().unwrap().desk.mixes[1].master, -3.0);
        let _ = app.update(Message::Answered(coalesce_key(&op).unwrap(), Err("read-only".into())));
        assert_eq!(app.device().unwrap().desk.mixes[1].master, Desk::factory(&p).mixes[1].master);
    }

    #[test]
    fn keys_go_by_their_place_and_skip_what_a_control_took() {
        use iced::keyboard::key::{Code, Physical};
        let press = |c: char, code: Code, m: keyboard::Modifiers| {
            iced::Event::Keyboard(keyboard::Event::KeyPressed {
                key: keyboard::Key::Character(c.to_string().into()),
                modified_key: keyboard::Key::Character(c.to_string().into()),
                physical_key: Physical::Code(code),
                location: keyboard::Location::Standard,
                modifiers: m,
                text: None,
                repeat: false,
            })
        };
        let id = iced::window::Id::unique();
        let ignored = iced::event::Status::Ignored;
        let k = |e| match events(e, ignored, id) {
            Some(Message::Key(k)) => Some(k),
            _ => None,
        };
        assert_eq!(k(press('я', Code::KeyZ, keyboard::Modifiers::CTRL)), Some(Hotkey::Undo));
        assert_eq!(k(press('m', Code::KeyM, keyboard::Modifiers::empty())), Some(Hotkey::Mono));
        assert_eq!(k(press('o', Code::KeyO, keyboard::Modifiers::CTRL)), Some(Hotkey::Presets));
        assert_eq!(k(press('w', Code::KeyW, keyboard::Modifiers::CTRL)), Some(Hotkey::Close));
        assert!(events(press('d', Code::KeyD, keyboard::Modifiers::empty()), iced::event::Status::Captured, id).is_none());
    }

    #[test]
    fn meters_rise_at_once_and_fall_smoothly() {
        let t0 = Instant::now();
        let mut shown = Vec::new();
        rise(&mut shown, &[-6.0], t0);
        assert_eq!((shown[0].level, shown[0].peak), (-6.0, -6.0));
        // The signal stops: the level falls by FALL_DB_S per second, not at once.
        rise(&mut shown, &[-128.0], t0);
        fall(&mut shown, &[-128.0], t0 + Duration::from_millis(100), 0.1);
        assert!((shown[0].level - (-6.0 - FALL_DB_S * 0.1)).abs() < 1e-3);
        assert!(shown[0].moving(-128.0));
        // The peak stays for HOLD, then falls toward the level.
        assert_eq!(shown[0].peak, -6.0);
        let late = t0 + HOLD + Duration::from_millis(100);
        fall(&mut shown, &[-128.0], late, 0.1);
        assert!(shown[0].peak < -6.0 && shown[0].peak >= shown[0].level);
        // Under the floor nothing is drawn, so the meter rests.
        for k in 0..100 {
            fall(&mut shown, &[-128.0], late + Duration::from_millis(100 * k), 0.1);
        }
        assert_eq!((shown[0].level, shown[0].peak), (-128.0, -128.0));
        assert!(!shown[0].moving(-128.0));
    }
}
