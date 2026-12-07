//! The hub: one thread that owns the card's session and the clients, and
//! takes every message in turn.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, SyncSender};
use std::time::{Duration, Instant};

use anyhow::Result;

use super::bus::Bus;
use super::requests::Answer;
use super::server::Client;
use super::session::{Ctx, Effects, Session};
use super::status::device_status;
use super::{Config, firmware, neighbours, pipewire};
use crate::desk::Desk;
use crate::device::{Cmd, Report};
use crate::ipc::{CardState, ClientMsg, DaemonError, Event, Problem, Reply, ServerMsg, Status};
use crate::profile::{self, Profile};
use crate::store::Settings;
use crate::transport::Policy;
use crate::transport::usb::{CardInfo, OpenError};

pub(super) const SCAN: Duration = Duration::from_secs(1);
const NEIGHBOURS_CHECK: Duration = Duration::from_secs(5);
const SAVE: Duration = Duration::from_secs(1);
/// How long card writes wait for PipeWire to mute the Mix recording node.
const MUTE_WAIT: Duration = Duration::from_secs(2);

pub(super) enum Msg {
    Joined(u64, SyncSender<ServerMsg>),
    Left(u64),
    Client(u64, ClientMsg),
    Report(String, Report),
    Outside(String, String),
    Graph(pipewire::Graph),
    Index(String, Result<Vec<crate::firmware::index::Release>, crate::firmware::index::IndexError>),
    Firmware(firmware::Progress),
    /// The image an update waited for, downloaded and checked.
    Image(Result<crate::firmware::container::Firmware, String>),
    /// The Mix recording node of this card is muted: the writes held for
    /// that mute request (by its number) may go.
    Muted(String, u64),
    /// The answer to a client's request, worked out off the loop.
    Replied(u64, u64, Result<Reply, DaemonError>),
    Stop,
}

pub(super) struct Hub {
    /// Another process seen holding the card's node at the last check, by
    /// the card's instance: a second sighting lets go of the card.
    pub(super) holder: Option<(String, u32)>,
    pub(super) cfg: Config,
    pub(super) bus: Box<dyn Bus>,
    pub(super) tx: Sender<Msg>,
    pub(super) clients: BTreeMap<u64, Client>,
    pub(super) session: Option<Session>,
    /// A second card on the bus has been said to be ignored, by instance.
    pub(super) ignored: Option<String>,
    pub(super) problems: Vec<Problem>,
    /// The state changed since it was saved.
    pub(super) dirty: bool,
    pub(super) pipewire: Option<pipewire::PipeWire>,
    pub(super) graph: Option<pipewire::Graph>,
    pub(super) fw: firmware::State,
    /// settings.toml as read at the start and at the last Rescan.
    pub(super) settings: Settings,
}

impl Hub {
    pub(super) fn new(cfg: Config, bus: Box<dyn Bus>, tx: Sender<Msg>) -> Self {
        let pipewire = (cfg.neighbours && bus.real()).then(|| {
            let tx = tx.clone();
            pipewire::PipeWire::spawn(move |g| {
                let _ = tx.send(Msg::Graph(g));
            })
        });
        let settings = cfg.store.load_settings().value.unwrap_or_default();
        Hub {
            settings,
            cfg,
            bus,
            tx,
            clients: BTreeMap::new(),
            session: None,
            ignored: None,
            problems: vec![],
            dirty: false,
            pipewire,
            graph: None,
            holder: None,
            fw: firmware::State::default(),
        }
    }

    pub(super) fn run(mut self, rx: Receiver<Msg>) -> Result<()> {
        let mut last_scan = Instant::now() - SCAN;
        let mut last_save = Instant::now();
        loop {
            if last_scan.elapsed() >= SCAN {
                last_scan = Instant::now();
                self.scan();
            }
            // PipeWire that does not answer must not hold the card: what the
            // recording may hear then is the lesser harm.
            if let Some(s) = &mut self.session
                && s.sync.held.as_ref().is_some_and(|(at, _, _)| at.elapsed() >= MUTE_WAIT)
            {
                tracing::warn!("PipeWire did not confirm the Mix recording mute; writing");
                s.release_held();
            }
            if last_save.elapsed() >= SAVE {
                last_save = Instant::now();
                self.save();
            }
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(Msg::Stop) | Err(RecvTimeoutError::Disconnected) => break,
                Ok(Msg::Joined(id, tx)) => {
                    self.clients.insert(id, Client { tx, subscribed: false, meters: false });
                }
                Ok(Msg::Left(id)) => {
                    self.clients.remove(&id);
                    self.update_watch();
                }
                Ok(Msg::Client(id, m)) => match self.handle(id, m.id, m.req) {
                    Answer::Now(result) => self.reply(id, m.id, result),
                    Answer::Later => {}
                    Answer::Quit => {
                        self.reply(id, m.id, Ok(Reply::Done));
                        break;
                    }
                },
                Ok(Msg::Report(inst, r)) => {
                    if self.session.as_ref().is_some_and(|s| s.inst == inst) {
                        self.report(r);
                    }
                }
                Ok(Msg::Index(slug, r)) => self.index_in(slug, r),
                Ok(Msg::Firmware(p)) => self.firmware_progress(p),
                Ok(Msg::Image(r)) => self.firmware_image(r),
                Ok(Msg::Replied(client, id, result)) => self.reply(client, id, result),
                Ok(Msg::Muted(inst, n)) => {
                    if let Some(s) = self.session.as_mut().filter(|s| s.inst == inst)
                        && s.sync.held.as_ref().is_some_and(|(_, g, _)| *g == n)
                    {
                        s.release_held();
                    }
                }
                Ok(Msg::Graph(g)) => {
                    self.graph = Some(g);
                    self.broadcast();
                }
                Ok(Msg::Outside(inst, what)) => {
                    if let Some(s) = self.session.as_mut().filter(|s| s.inst == inst) {
                        s.changed_outside = Some(what);
                        self.broadcast();
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
        self.save();
        // The worker takes its queue in order, so a write under way is
        // finished before the stop: a batch cut short would leave Mute
        // speakers on, which the next start keeps as the quieter state.
        if let Some(s) = &mut self.session {
            if let Some(c) = &s.cmd {
                let _ = c.send(Cmd::Stop);
            }
            if let Some(h) = s.worker.take() {
                let _ = h.join();
            }
        }
        // A stop (SIGTERM) during an update waits for it: a cut write
        // leaves the card in update mode.
        if let Some(h) = self.fw.thread.take() {
            if self.fw.running() {
                tracing::info!("waiting for the firmware update to finish");
            }
            let _ = h.join();
            // Its result, so that a hang leaves the halt marker for the
            // next daemon.
            while let Ok(m) = rx.try_recv() {
                if let Msg::Firmware(p) = m {
                    self.firmware_finished_at_exit(p);
                }
            }
        }
        let _ = std::fs::remove_file(&self.cfg.socket);
        Ok(())
    }

    /// Restart PipeWire and answer once systemctl has: it takes a second
    /// or two, on a thread of its own, so the window can say why a restart
    /// failed while the card is served meanwhile. The PipeWire thread
    /// reconnects and mutes the node it brings back, if "Mics only" wants it.
    pub(super) fn restart_pipewire(&mut self, client: u64, id: u64) -> Answer {
        if self.pipewire.is_none() {
            return Answer::Now(Err(DaemonError::Other("PipeWire is not managed here".into())));
        }
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let result = neighbours::restart_pipewire().map(|()| Reply::Done).map_err(DaemonError::Other);
            match &result {
                Ok(_) => tracing::info!("restarted PipeWire"),
                Err(e) => tracing::warn!("{e}"),
            }
            let _ = tx.send(Msg::Replied(client, id, result));
        });
        Answer::Later
    }

    pub(super) fn reply(&mut self, client: u64, id: u64, result: Result<Reply, DaemonError>) {
        // A client too slow to take its queue would lose this reply and
        // wait for it forever: hang up on it instead.
        if let Some(c) = self.clients.get(&client)
            && c.tx.try_send(ServerMsg::Reply { id, result }).is_err()
        {
            tracing::warn!("client {client}: its queue is full; hanging up");
            self.clients.remove(&client);
            self.update_watch();
        }
    }

    pub(super) fn save(&mut self) {
        if std::mem::take(&mut self.dirty)
            && let Some(s) = &self.session
            && let Err(e) = self.cfg.store.save_device(&s.profile, &s.file)
        {
            tracing::error!("saving the state: {e}");
        }
    }

    // ---- cards ------------------------------------------------------------

    pub(super) fn scan(&mut self) {
        let Some(found) = self.bus.scan() else { return };
        let mut changed = false;
        if let Some(inst) = self.session.as_ref().map(|s| s.inst.clone()).filter(|i| !found.iter().any(|f| f.instance() == *i)) {
            self.close();
            tracing::info!("{inst} disconnected");
            changed = true;
        }
        let mut problems = Vec::new();
        let check_neighbours = self.bus.real() && self.cfg.neighbours;
        let mut in_update_mode = None;
        for info in &found {
            let inst = info.instance();
            let ours = self.session.as_ref().is_some_and(|s| s.inst == inst);
            // One card is served: the first found. Another one is left
            // alone, and said so once.
            if self.session.is_some() && !ours {
                if profile::for_usb(info.vendor, info.product).is_some() && self.ignored.as_ref() != Some(&inst) {
                    tracing::warn!("{inst}: a second interface; audient-desk works with one and leaves this one alone");
                    self.ignored = Some(inst);
                }
                continue;
            }
            // An update owns the card until it is done; a card it left hung
            // is not touched until it is replugged.
            if self.fw.owns(info) {
                changed |= ours && self.close().is_some();
                if self.fw.is_hung(info) {
                    problems.push(Problem::Stopped);
                }
                continue;
            }
            if crate::firmware::dfu::is_dfu_mode(info) {
                changed |= ours && self.close().is_some();
                problems.push(Problem::UpdateMode);
                if let Some(p) = profile::for_usb(info.vendor, info.product) {
                    self.fetch_index(&p, false);
                }
                in_update_mode.get_or_insert_with(|| info.clone());
                continue;
            }
            if let Some(s) = self.session.as_mut() {
                // A writer that starts later, or a VM that takes the card,
                // must stop us too (spec §6.2); /proc is scanned every few seconds.
                if !check_neighbours || s.last_neighbours.elapsed() < NEIGHBOURS_CHECK {
                    continue;
                }
                s.last_neighbours = Instant::now();
            }
            let Some(p) = profile::for_usb(info.vendor, info.product) else { continue };
            if check_neighbours {
                let problem = if neighbours::in_vm(info) {
                    Some(Problem::InVirtualMachine)
                } else {
                    neighbours::other_writer(info).map(|(process, pid)| Problem::UsedBy { process, pid })
                };
                // `lsusb -v` and the like open the node for a moment: an
                // unknown holder counts when two checks in a row see it.
                let flap = match &problem {
                    Some(Problem::UsedBy { process, pid }) if !neighbours::known_writer(process) => {
                        let seen = self.holder.replace((inst.clone(), *pid)) == Some((inst.clone(), *pid));
                        !seen && ours
                    }
                    _ => {
                        self.holder = None;
                        false
                    }
                };
                if let Some(problem) = problem.filter(|_| !flap) {
                    if ours {
                        tracing::warn!("{inst}: {problem:?}; letting go of the card");
                        self.close();
                        changed = true;
                    }
                    problems.push(problem);
                    continue;
                }
            }
            if ours {
                continue;
            }
            match self.open(info.clone(), p) {
                Ok(s) => {
                    tracing::info!("{} connected: {:?}", inst, s.state);
                    self.fetch_index(&s.profile, false);
                    if let (Some(pw), Some(card)) = (&self.pipewire, &s.profile.file.device.pipewire_card) {
                        pw.card(card);
                    }
                    self.session = Some(s);
                    changed = true;
                }
                Err(OpenError::Access) => problems.push(Problem::NoAccess),
                Err(OpenError::Busy) => problems.push(Problem::UsedBy { process: "another program".into(), pid: 0 }),
                Err(e) => tracing::warn!("{inst}: {e}"),
            }
        }
        if self.ignored.as_ref().is_some_and(|i| !found.iter().any(|f| f.instance() == *i)) {
            self.ignored = None;
        }
        if found.is_empty() {
            problems.push(Problem::NotFound);
        }
        // What stands between the user and a card: with one in use, a
        // second card's trouble is not the user's.
        if self.session.is_some() {
            problems.clear();
        }
        problems.dedup();
        self.fw.in_update_mode = in_update_mode;
        changed |= self.fw.forget_replugged(&found);
        self.fetch_daily();
        if problems != self.problems {
            self.problems = problems;
            changed = true;
        }
        changed |= self.housekeep();
        if changed {
            self.update_watch();
            self.broadcast();
        }
    }

    /// Stop the worker, keep the state on disk and forget the session.
    /// Returns the worker's thread, to wait until it let go of the card.
    pub(super) fn close(&mut self) -> Option<std::thread::JoinHandle<()>> {
        let mut s = self.session.take()?;
        if let Some(c) = &s.cmd {
            let _ = c.send(Cmd::Stop);
        }
        if let Err(e) = self.cfg.store.save_device(&s.profile, &s.file) {
            tracing::error!("saving the state: {e}");
        }
        self.dirty = false;
        s.worker.take()
    }

    fn open(&mut self, info: CardInfo, p: Arc<Profile>) -> Result<Session, OpenError> {
        let mut s = Session::new(&info, p.clone(), &self.cfg.store);
        if s.policy == Policy::Nothing {
            return Ok(s);
        }
        let link = self.bus.open(&info, p, s.policy)?;
        if let Some(why) = link.halted() {
            s.state = CardState::Halted { why: why.to_string() };
            return Ok(s);
        }
        s.start(link, self.tx.clone());
        Ok(s)
    }

    /// Do what a session asked for.
    fn apply(&mut self, fx: Effects) {
        self.dirty |= fx.dirty;
        if let Some(m) = fx.meters {
            for c in self.clients.values().filter(|c| c.meters) {
                let _ = c.tx.try_send(ServerMsg::Event(Event::Meters(m.clone())));
            }
        }
        if let Some(control) = fx.panel {
            self.event(Event::Panel { control });
        }
        if fx.broadcast {
            self.broadcast();
        }
    }

    /// Run `f` on the session, if there is one, and do what it asks for.
    fn with_session<T: Default>(&mut self, f: impl FnOnce(&mut Session, &Ctx, &mut Effects) -> T) -> T {
        let ctx = Ctx { pipewire: self.pipewire.as_ref(), real: self.bus.real(), neighbours: self.cfg.neighbours, hub: &self.tx };
        let Some(s) = self.session.as_mut() else { return T::default() };
        let mut fx = Effects::default();
        let out = f(s, &ctx, &mut fx);
        self.apply(fx);
        out
    }

    /// Per scan; returns whether the status changed.
    fn housekeep(&mut self) -> bool {
        self.with_session(|s, ctx, _| s.housekeep(ctx))
    }

    pub(super) fn write_full(&mut self) {
        self.with_session(|s, ctx, _| s.write_full(ctx))
    }

    /// Write what changed between `before` and the desk now.
    pub(super) fn commit(&mut self, before: &Desk) {
        self.with_session(|s, ctx, fx| s.commit(before, ctx, fx))
    }

    pub(super) fn report(&mut self, r: Report) {
        self.with_session(|s, ctx, fx| *fx = s.on_report(r, ctx))
    }

    pub(super) fn update_watch(&mut self) {
        let on = self.clients.values().any(|c| c.meters);
        if let Some(c) = self.session.as_ref().and_then(|s| s.cmd.as_ref()) {
            let _ = c.send(Cmd::Watch(on));
        }
    }

    // ---- clients ----------------------------------------------------------

    /// Tell the subscribers. A client that missed a change would act on
    /// a stale state: one whose queue is full is hung up on, and reconnects
    /// to a fresh one (spec §5.2).
    pub(super) fn event(&mut self, e: Event) {
        let lagging: Vec<u64> = self
            .clients
            .iter()
            .filter(|(_, c)| c.subscribed && c.tx.try_send(ServerMsg::Event(e.clone())).is_err())
            .map(|(id, _)| *id)
            .collect();
        if lagging.is_empty() {
            return;
        }
        for id in lagging {
            tracing::warn!("client {id}: its queue is full; hanging up");
            self.clients.remove(&id);
        }
        self.update_watch();
    }

    pub(super) fn broadcast(&mut self) {
        if self.clients.values().any(|c| c.subscribed) {
            self.event(Event::Status(self.status()));
        }
    }

    pub(super) fn status(&self) -> Status {
        Status {
            version: env!("CARGO_PKG_VERSION").into(),
            device: self.session.as_ref().map(|s| {
                Box::new(device_status(s, self.graph.as_ref(), self.pipewire.is_some(), self.firmware_status(&s.profile, s.info.bcd)))
            }),
            problems: self.problems.clone(),
            firmware: self.fw.job.as_ref().map(|j| j.status.clone()),
        }
    }

    /// The card, if the model may write to it now.
    pub(super) fn writable(&self) -> Result<(), DaemonError> {
        let s = self.session.as_ref().ok_or(DaemonError::NoDevice)?;
        match &s.state {
            CardState::Ok => {}
            CardState::ReadOnly { reason } => return Err(DaemonError::ReadOnly(reason.clone())),
            CardState::Halted { why } => return Err(DaemonError::ReadOnly(format!("stopped responding ({why}); replug its USB cable"))),
        }
        if !s.file.first_run_done {
            return Err(DaemonError::FirstRunPending);
        }
        // The saved state is about to be written (after the connect read
        // and the kernel's controls): a change now would be lost, since
        // the full write carries no volumes, and Restore would write before
        // the read it waits for.
        if s.start.deferred().is_some() {
            return Err(DaemonError::NotReady { waiting_for_kernel: s.start.waits_long() });
        }
        Ok(())
    }
}
