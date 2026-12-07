//! What the window does about a message: its state changes, and requests
//! go to the driver.

mod driver;
mod fields;
mod firmware;
mod presets;
mod wizard;

use std::time::{Duration, Instant};

use iced::{Subscription, Task};

use super::hotkeys;
use super::link::{self, Incoming};
use super::message::{Confirm, Drag, DriverMsg, Field, FieldMsg, FwAction, FwMsg, Menu, Message, Page, PresetMsg, WizardMsg};
use super::model::GroupKind;
use super::state::{App, Wizard, fall, rise};
use super::window_file;
use crate::desk::firstrun;
use crate::desk::ops::{Op, OpError};
use crate::ipc::{DaemonError, Reply, Req, Status};
use crate::profile;
use crate::systemd;

use driver::fetch_unit;
pub(super) use fields::EDIT_FIELD;
use fields::focus_edit;

impl App {
    pub(super) fn subscription(&self) -> Subscription<Message> {
        // Frames only while a meter falls: a still window draws nothing.
        let frames = if self.meters_move() { iced::window::frames().map(Message::Frame) } else { Subscription::none() };
        // A window without a driver listens to none.
        let driver = if self.link.live() { Subscription::run(link::events).map(Message::Daemon) } else { Subscription::none() };
        Subscription::batch([
            driver,
            iced::event::listen_with(hotkeys::events),
            iced::time::every(Duration::from_millis(250)).map(|_| Message::Tick),
            Subscription::run(super::raise_requests).map(|()| Message::Raise),
            frames,
        ])
    }

    pub(super) fn send(&self, req: Req) -> Task<Message> {
        self.send_then(req, |_| Message::Nothing)
    }

    pub(super) fn send_then(&self, req: Req, ok: impl Fn(Reply) -> Message + Send + 'static) -> Task<Message> {
        Task::perform(self.link.send(req.clone()), move |r| match r {
            Ok(reply) => ok(reply),
            Err(e) => refused(&req, e),
        })
    }

    /// A change: a drag's steps go one at a time, the newest one next; the
    /// window shows each at once.
    pub(super) fn apply(&mut self, op: Op) -> Task<Message> {
        let Some(key) = Drag::of(&op) else { return self.send(Req::Apply { op }) };
        self.apply_locally(&op);
        if self.in_flight.contains_key(&key) {
            self.queued.insert(key, op);
            return Task::none();
        }
        self.go(key, op)
    }

    pub(super) fn go(&mut self, key: Drag, op: Op) -> Task<Message> {
        self.in_flight.insert(key.clone(), op.clone());
        Task::perform(self.link.send(Req::Apply { op }), move |r| Message::Answered(key.clone(), r.map(drop).map_err(|e| e.to_string())))
    }

    pub(super) fn apply_locally(&mut self, op: &Op) {
        let Some(p) = self.profile.clone() else { return };
        if let Some(d) = self.device_mut() {
            let _ = crate::desk::ops::apply(&p, &mut d.desk, op);
        }
    }

    pub(super) fn update(&mut self, m: Message) -> Task<Message> {
        match m {
            Message::Nothing => {}
            Message::Failed(e) => {
                // A failed check answers here, not with Checked.
                self.fw_checking = false;
                self.error = Some((e, Instant::now()));
            }
            Message::Daemon(i) => self.incoming(i),
            Message::Apply(op) => return self.chosen(op),
            Message::Answered(key, r) => return self.answered(key, r),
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
            Message::Page(t) => return self.open_page(t),
            Message::Matrix(on) => {
                self.matrix = on;
                return self.leave_field();
            }
            Message::Fold(g) => return self.fold(g),
            Message::Menu(m) => return self.open_menu(m),
            Message::Solo(input, on) => {
                let op = if self.mods.control() { Op::SoloOnly { input } } else { Op::Solo { input, on: !on } };
                return self.apply(op);
            }
            Message::ClearClips => return self.send(Req::ClearClips),
            Message::Undo => return self.send(Req::Undo),
            Message::Redo => return self.send(Req::Redo),
            Message::Rescan => return self.send(Req::Rescan),
            Message::Restore => return self.send(Req::Restore),
            Message::Accept => return self.send(Req::Accept),
            Message::Mods(m) => self.mods = m,
            Message::Width(w) => self.width = w,
            Message::SideWidth(w, done) => {
                self.side = w;
                if done {
                    window_file::save_width(self.side_width());
                }
            }
            Message::Key(k) => return self.hotkey(k),
            Message::Field(m) => return self.field_update(m),
            Message::Preset(m) => return self.preset_update(m),
            Message::Driver(m) => return self.driver_update(m),
            Message::Wizard(m) => return self.wizard_update(m),
            Message::Firmware(m) => return self.firmware_update(m),
            Message::MetersOnly => self.meters_only = true,
            Message::GoUpdate => {
                self.meters_only = true;
                self.page = Page::Device;
            }
            Message::Copy(t) => return iced::clipboard::write(t),
            Message::QuitProcess(pid) => return self.quit_process(pid),
            Message::Raise => return raise(),
            Message::Frame(now) => self.frame(now),
            Message::Tick => self.tick(),
        }
        Task::none()
    }

    /// Something from the driver.
    fn incoming(&mut self, i: Incoming) {
        match i {
            Incoming::Status(s) => self.on_status(s),
            Incoming::Meters(m) => {
                let now = Instant::now();
                rise(&mut self.shown_in, &m.inputs, now);
                rise(&mut self.shown_bus, &m.buses, now);
                self.meters = Some(m);
            }
            Incoming::Panel(control) => self.panel = Some((format!("{control} changed on the interface"), Instant::now())),
            Incoming::Lost(why) => {
                self.lost = Some(why);
                self.meters = None;
                self.shown_in.clear();
                self.shown_bus.clear();
            }
            Incoming::Older(v) => {
                self.lost = Some(format!("the driver is version {v}"));
                self.older = Some(v);
            }
        }
    }

    /// A change chosen in the window.
    fn chosen(&mut self, op: Op) -> Task<Message> {
        // A choice in a menu closes it.
        if matches!(op, Op::OutputSource { .. } | Op::Loopback { .. } | Op::TalkbackSource { .. }) {
            self.menu = None;
        }
        if let Op::OutputSource { source: crate::desk::OutSource::Mix(m), .. } = &op
            && let Some(k) = self.device().and_then(|d| d.desk.mix_idx(m))
        {
            self.editing = k;
        }
        self.apply(op)
    }

    /// A coalesced change was answered: the next one of its kind goes.
    fn answered(&mut self, key: Drag, r: Result<(), String>) -> Task<Message> {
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
        Task::none()
    }

    fn open_page(&mut self, t: Page) -> Task<Message> {
        let left = self.leave_field();
        self.page = t;
        self.menu = None;
        if t == Page::Device {
            return Task::batch([left, self.fetch_presets(), fetch_unit()]);
        }
        left
    }

    fn fold(&mut self, g: GroupKind) -> Task<Message> {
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
        left
    }

    fn open_menu(&mut self, m: Option<Menu>) -> Task<Message> {
        self.menu = if self.menu == m && !matches!(m, Some(Menu::Output { .. })) { None } else { m };
        if self.menu == Some(Menu::Preset) {
            return self.fetch_presets();
        }
        Task::none()
    }

    /// Ask the process that holds the card to quit.
    fn quit_process(&mut self, pid: u32) -> Task<Message> {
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
        self.send(Req::Rescan)
    }

    /// A display frame: the meters fall.
    fn frame(&mut self, now: Instant) {
        let dt = self.last_frame.map_or(0.0, |t| now.saturating_duration_since(t).as_secs_f32().min(0.1));
        if let Some(m) = &self.meters {
            fall(&mut self.shown_in, &m.inputs, now, dt);
            fall(&mut self.shown_bus, &m.buses, now, dt);
        }
        self.last_frame = if self.meters_move() { Some(now) } else { None };
    }

    /// What was said a while ago goes from the status line.
    fn tick(&mut self) {
        let now = Instant::now();
        if self.error.as_ref().is_some_and(|(_, t)| now.duration_since(*t) > Duration::from_secs(6)) {
            self.error = None;
        }
        if self.panel.as_ref().is_some_and(|(_, t)| now.duration_since(*t) > Duration::from_secs(3)) {
            self.panel = None;
        }
    }

    pub(super) fn on_status(&mut self, mut s: Status) {
        self.truth = Some(s.clone());
        self.lost = None;
        self.older = None;
        // A card that went away stays on screen, under the sheet that says so.
        if s.device.is_none() {
            self.ghost = self.device().cloned().or(self.ghost.take());
        } else {
            self.ghost = None;
        }
        if let Some(d) = &s.device
            && self.profile.as_ref().is_none_or(|p| p.model() != d.model)
        {
            self.profile = profile::by_model(&d.model);
        }
        if let (Some(d), Some(p)) = (s.device.as_deref_mut(), self.profile.clone()) {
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

    pub(super) fn confirmed(&mut self, yes: bool, unmute: Option<bool>) -> Task<Message> {
        let Some(c) = self.confirm.take() else { return Task::none() };
        if !yes {
            return Task::none();
        }
        match c {
            Confirm::Knob { output, source, .. } => {
                if let crate::desk::OutSource::Mix(m) = &source
                    && let Some(k) = self.device().and_then(|d| d.desk.mix_idx(m))
                {
                    self.editing = k;
                }
                self.apply(Op::OutputSource { output, source, confirmed: true })
            }
            Confirm::PresetKnob { name, .. } => self.load_preset(name, true, None),
            Confirm::Unmute { name } => self.load_preset(name, true, unmute),
            Confirm::Reset => self.send(Req::Reset),
        }
    }
}

/// What the daemon's refusal of a request means for the window.
fn refused(req: &Req, e: crate::ipc::ClientError) -> Message {
    use crate::ipc::ClientError;
    match (req, e) {
        (
            Req::Apply { op: Op::OutputSource { output, source, .. }, .. },
            ClientError::Daemon(DaemonError::Op(OpError::NeedsConfirm { lowers_master_to, .. })),
        ) => Message::Ask(Confirm::Knob { output: output.clone(), source: source.clone(), lowered: lowers_master_to }),
        // The confirmation names the preset that asked, not the one
        // clicked last.
        (Req::PresetLoad { name, .. }, ClientError::Daemon(DaemonError::Op(OpError::NeedsConfirm { output, .. }))) => {
            Message::Ask(Confirm::PresetKnob { name: name.clone(), output })
        }
        (Req::PresetLoad { .. }, ClientError::Daemon(DaemonError::PresetUnmutes(name))) => Message::Ask(Confirm::Unmute { name }),
        (_, e) => Message::Failed(e.to_string()),
    }
}

/// How an action that answers nothing ended.
pub(super) fn done(r: Result<(), String>) -> Message {
    match r {
        Ok(()) => Message::Nothing,
        Err(e) => Message::Failed(e),
    }
}

/// Bring the window forward. On Wayland only the attention request does
/// anything: a window can neither focus nor un-minimise itself there (spec
/// §5.1).
fn raise() -> Task<Message> {
    iced::window::latest().and_then(|id| {
        Task::batch([
            iced::window::minimize(id, false),
            iced::window::request_user_attention(id, Some(iced::window::UserAttention::Informational)),
            iced::window::gain_focus(id),
        ])
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desk::Desk;
    use crate::ipc::DeviceStatus;
    use crate::ui::link::Link;
    use crate::ui::state::tests::device;

    #[test]
    fn a_drag_sends_one_step_at_a_time_and_the_newest_next() {
        let mut app = App::detached();
        let op = |db| Op::SendLevel { input: "mic1".into(), mix: "a".into(), db };
        let _ = app.apply(op(-10.0));
        let _ = app.apply(op(-9.0));
        let _ = app.apply(op(-8.0));
        let key = Drag::of(&op(0.0)).unwrap();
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
        let dev = DeviceStatus { desk: Desk::factory(&p), ..device(&p) };
        let _ = app.update(Message::Daemon(Incoming::Status(Status { device: Some(Box::new(dev)), ..Default::default() })));
        let (link, rx) = Link::recorded();
        app.link = link;
        let sent = || rx.try_iter().filter_map(|(r, _)| if let Req::Apply { op, .. } = r { Some(op) } else { None }).collect::<Vec<_>>();
        let _ = app.update(Message::Page(Page::Inputs));
        let name = Field::Rename { key: "mic1".into(), pair: false };
        let _ = app.update(Message::Field(FieldMsg::Type(name, "Voice".into())));
        let _ = app.update(Message::Page(Page::Mixer));
        assert_eq!(sent(), vec![Op::RenameInput { input: "mic1".into(), name: "Voice".into() }]);
        let send = Field::Send { input: "mic1".into(), mix: 1 };
        let _ = app.update(Message::Field(FieldMsg::Type(send, "-6".into())));
        let _ = app.update(Message::Edit(0));
        assert!(app.typing.is_none());
        assert!(sent().is_empty(), "a half-typed level is dropped");
    }

    #[test]
    fn an_echo_does_not_pull_a_dragged_control_back() {
        let p = profile::by_model("id14mk2").unwrap();
        let mut app = App::detached();
        let dev = |desk: Desk| DeviceStatus { desk, ..device(&p) };
        let _ =
            app.update(Message::Daemon(Incoming::Status(Status { device: Some(Box::new(dev(Desk::factory(&p)))), ..Default::default() })));
        let _ = app.apply(Op::Master { mix: "a".into(), db: -3.0 });
        // The daemon's status from before the change arrives.
        let _ =
            app.update(Message::Daemon(Incoming::Status(Status { device: Some(Box::new(dev(Desk::factory(&p)))), ..Default::default() })));
        assert_eq!(app.device().unwrap().desk.mixes[1].master, -3.0);
    }

    #[test]
    fn a_refused_change_goes_back_on_screen() {
        let p = profile::by_model("id14mk2").unwrap();
        let mut app = App::detached();
        let dev = |desk: Desk| DeviceStatus { desk, ..device(&p) };
        let _ =
            app.update(Message::Daemon(Incoming::Status(Status { device: Some(Box::new(dev(Desk::factory(&p)))), ..Default::default() })));
        let op = Op::Master { mix: "a".into(), db: -3.0 };
        let _ = app.apply(op.clone());
        assert_eq!(app.device().unwrap().desk.mixes[1].master, -3.0);
        let _ = app.update(Message::Answered(Drag::of(&op).unwrap(), Err("read-only".into())));
        assert_eq!(app.device().unwrap().desk.mixes[1].master, Desk::factory(&p).mixes[1].master);
    }
}
