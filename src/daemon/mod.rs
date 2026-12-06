//! The driver daemon (spec §5, §6): one thread owns the model of every
//! card, a worker thread per card talks USB, a thread per client reads its
//! socket.

pub mod bus;

use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};

use crate::access::{self, Standing};
use crate::desk::history::History;
use crate::desk::image::{self, Image};
use crate::desk::ops;
use crate::desk::preset::{self, Preset};
use crate::desk::{Desk, Listen, Origin};
use crate::device::{Cmd, Flag, Reading, Report, Worker};
use crate::ipc::{
    self, CardState, ClientMsg, DaemonError, DeviceStatus, Encoding, Event, Hello, PresetInfo, Problem, Reply, Req, ServerMsg, Status,
    Welcome,
};
use crate::neighbours;
use crate::profile::{self, Profile};
use crate::store::{DeviceFile, SCHEMA, Store};
use crate::transport::Policy;
use crate::transport::usb::{CardInfo, OpenError};
use bus::Bus;

const SCAN: Duration = Duration::from_secs(1);
/// Twelve reads; short enough that a lost power is put right before anyone
/// notices.
const POWER_CHECK: Duration = Duration::from_secs(2);
const SAVE: Duration = Duration::from_secs(1);

pub struct Config {
    pub socket: PathBuf,
    pub store: Store,
    /// PipeWire, ALSA and the process scan; off in tests.
    pub neighbours: bool,
}

enum Msg {
    Joined(u64, Sender<ServerMsg>),
    Left(u64),
    Client(u64, ClientMsg),
    Report(String, Report),
    Outside(String, String),
    Stop,
}

/// A running daemon; dropping it does not stop it.
pub struct Handle {
    tx: Sender<Msg>,
    thread: std::thread::JoinHandle<Result<()>>,
}

impl Handle {
    pub fn stop(self) -> Result<()> {
        let _ = self.tx.send(Msg::Stop);
        self.thread.join().map_err(|_| anyhow::anyhow!("daemon thread panicked"))?
    }
}

/// Bind the socket and run the daemon on a new thread.
pub fn spawn(cfg: Config, bus: Box<dyn Bus>) -> Result<Handle> {
    let listener = bind(&cfg.socket)?;
    let (tx, rx) = channel();
    let accept_tx = tx.clone();
    std::thread::Builder::new().name("accept".into()).spawn(move || accept(listener, accept_tx))?;
    let hub_tx = tx.clone();
    let thread = std::thread::Builder::new().name("hub".into()).spawn(move || Hub::new(cfg, bus, hub_tx).run(rx))?;
    Ok(Handle { tx, thread })
}

fn bind(path: &PathBuf) -> Result<UnixListener> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    if path.exists() {
        // A socket nobody answers on is left from a crash.
        if UnixStream::connect(path).is_ok() {
            anyhow::bail!("another daemon answers on {}", path.display());
        }
        std::fs::remove_file(path)?;
    }
    UnixListener::bind(path).with_context(|| format!("binding {}", path.display()))
}

fn accept(listener: UnixListener, tx: Sender<Msg>) {
    for (id, stream) in (1u64..).zip(listener.incoming().flatten()) {
        let tx = tx.clone();
        let _ = std::thread::Builder::new().name(format!("client-{id}")).spawn(move || serve(id, stream, tx));
    }
}

fn serve(id: u64, mut stream: UnixStream, tx: Sender<Msg>) {
    let Ok(Some(b)) = ipc::read_frame(&mut stream) else { return };
    let Ok(hello) = serde_json::from_slice::<Hello>(&b) else { return };
    let mut welcome = Welcome { protocol: ipc::PROTOCOL, version: env!("CARGO_PKG_VERSION").into(), refused: None };
    if hello.protocol != ipc::PROTOCOL {
        welcome.refused = Some(format!("protocol {} is not {}", hello.protocol, ipc::PROTOCOL));
    }
    let Ok(w) = serde_json::to_vec(&welcome) else { return };
    if ipc::write_frame(&mut stream, &w).is_err() || welcome.refused.is_some() {
        return;
    }
    let enc = hello.encoding;
    let (otx, orx) = channel::<ServerMsg>();
    let Ok(mut out) = stream.try_clone() else { return };
    std::thread::spawn(move || {
        for m in orx {
            let Ok(b) = ipc::encode(enc, &m) else { continue };
            if ipc::write_frame(&mut out, &b).is_err() {
                break;
            }
        }
    });
    if tx.send(Msg::Joined(id, otx)).is_err() {
        return;
    }
    while let Ok(Some(b)) = ipc::read_frame(&mut stream) {
        match ipc::decode::<ClientMsg>(enc, &b) {
            Ok(m) => {
                if tx.send(Msg::Client(id, m)).is_err() {
                    return;
                }
            }
            Err(e) => tracing::warn!("client {id}: bad message: {e}"),
        }
    }
    let _ = tx.send(Msg::Left(id));
}

struct Client {
    tx: Sender<ServerMsg>,
    subscribed: bool,
    meters: bool,
}

struct Session {
    id: String,
    profile: Arc<Profile>,
    info: CardInfo,
    state: CardState,
    policy: Policy,
    cmd: Option<Sender<Cmd>>,
    file: DeviceFile,
    history: History,
    /// What the card holds from our writes; `None` until the first write.
    written: Option<Image>,
    /// Waiting for the kernel's ALSA card before the first write (§6.4).
    write_when_ready: bool,
    changed_outside: Option<String>,
    accepting: bool,
    skipped: usize,
    alsa_watch: bool,
    last_power_check: Instant,
}

struct Hub {
    cfg: Config,
    bus: Box<dyn Bus>,
    tx: Sender<Msg>,
    clients: BTreeMap<u64, Client>,
    sessions: BTreeMap<String, Session>,
    problems: Vec<Problem>,
    dirty: BTreeSet<String>,
    watching: bool,
}

impl Hub {
    fn new(cfg: Config, bus: Box<dyn Bus>, tx: Sender<Msg>) -> Self {
        Hub { cfg, bus, tx, clients: BTreeMap::new(), sessions: BTreeMap::new(), problems: vec![], dirty: BTreeSet::new(), watching: false }
    }

    fn run(mut self, rx: Receiver<Msg>) -> Result<()> {
        let mut last_scan = Instant::now() - SCAN;
        let mut last_save = Instant::now();
        loop {
            if last_scan.elapsed() >= SCAN {
                last_scan = Instant::now();
                self.scan();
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
                Ok(Msg::Client(id, m)) => {
                    if matches!(m.req, Req::Quit) {
                        self.reply(id, m.id, Ok(Reply::Done));
                        break;
                    }
                    if matches!(m.req, Req::Rescan) {
                        self.scan();
                    }
                    let result = self.handle(id, m.req);
                    self.reply(id, m.id, result);
                }
                Ok(Msg::Report(inst, r)) => self.report(&inst, r),
                Ok(Msg::Outside(inst, what)) => {
                    if let Some(s) = self.sessions.get_mut(&inst) {
                        s.changed_outside = Some(what);
                        self.broadcast();
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
        self.save();
        for s in self.sessions.values() {
            if let Some(c) = &s.cmd {
                let _ = c.send(Cmd::Stop);
            }
        }
        let _ = std::fs::remove_file(&self.cfg.socket);
        Ok(())
    }

    fn reply(&mut self, client: u64, id: u64, result: Result<Reply, DaemonError>) {
        if let Some(c) = self.clients.get(&client) {
            let _ = c.tx.send(ServerMsg::Reply { id, result });
        }
    }

    fn save(&mut self) {
        for inst in std::mem::take(&mut self.dirty) {
            if let Some(s) = self.sessions.get(&inst)
                && let Err(e) = self.cfg.store.save_device(&s.profile, &s.id, &s.file)
            {
                tracing::error!("saving the state: {e}");
            }
        }
    }

    // ---- cards ------------------------------------------------------------

    fn scan(&mut self) {
        let found = self.bus.scan();
        let gone: Vec<String> = self.sessions.keys().filter(|k| !found.iter().any(|f| &f.instance() == *k)).cloned().collect();
        let mut changed = !gone.is_empty();
        for inst in gone {
            if let Some(s) = self.sessions.remove(&inst) {
                if let Some(c) = &s.cmd {
                    let _ = c.send(Cmd::Stop);
                }
                if let Err(e) = self.cfg.store.save_device(&s.profile, &s.id, &s.file) {
                    tracing::error!("saving the state: {e}");
                }
                self.dirty.remove(&inst);
                tracing::info!("{} disconnected", s.info.instance());
            }
        }
        let mut problems = Vec::new();
        for info in &found {
            let inst = info.instance();
            if self.sessions.contains_key(&inst) {
                continue;
            }
            let Some(p) = profile::for_usb(info.vendor, info.product) else { continue };
            if self.bus.real() && self.cfg.neighbours {
                if neighbours::in_vm(info) {
                    problems.push(Problem::InVirtualMachine { device: inst });
                    continue;
                }
                if let Some((process, pid)) = neighbours::other_writer(info) {
                    problems.push(Problem::UsedBy { device: inst, process, pid });
                    continue;
                }
            }
            match self.open(info.clone(), Arc::new(p)) {
                Ok(s) => {
                    tracing::info!("{} connected: {:?}", inst, s.state);
                    self.sessions.insert(inst, s);
                    changed = true;
                }
                Err(OpenError::Access) => problems.push(Problem::NoAccess { device: inst }),
                Err(OpenError::Busy) => problems.push(Problem::UsedBy { device: inst, process: "another program".into(), pid: 0 }),
                Err(e) => tracing::warn!("{inst}: {e}"),
            }
        }
        if found.is_empty() {
            problems.push(Problem::NotFound);
        }
        if problems != self.problems {
            self.problems = problems;
            changed = true;
        }
        let insts: Vec<String> = self.sessions.keys().cloned().collect();
        for inst in insts {
            changed |= self.housekeep(&inst);
        }
        if changed {
            self.update_watch();
            self.broadcast();
        }
    }

    fn open(&mut self, info: CardInfo, p: Arc<Profile>) -> Result<Session, OpenError> {
        let (standing, policy) = access::decide(Some(&p), &info);
        let id = info.serial.clone().filter(|s| !s.is_empty()).unwrap_or_else(|| "default".into());
        let loaded = self.cfg.store.load_device(&p, &id);
        if let Some(b) = &loaded.broken {
            tracing::warn!("the saved state was unreadable and is kept as {}", b.display());
        }
        let file = loaded.value.unwrap_or_else(|| DeviceFile {
            schema: SCHEMA,
            model: p.model().into(),
            first_run_done: false,
            preset: None,
            desk: Desk::factory(&p),
        });
        let mut s = Session {
            id,
            profile: p.clone(),
            info: info.clone(),
            state: CardState::Ok,
            policy,
            cmd: None,
            file,
            history: History::default(),
            written: None,
            write_when_ready: false,
            changed_outside: None,
            accepting: false,
            skipped: 0,
            alsa_watch: false,
            last_power_check: Instant::now(),
        };
        if policy == Policy::Nothing {
            s.state = CardState::ReadOnly { reason: reason(&standing) };
            return Ok(s);
        }
        let link = self.bus.open(&info, p, policy)?;
        if let Some(why) = link.halted() {
            s.state = CardState::Halted { why: why.to_string() };
            return Ok(s);
        }
        if policy != Policy::Full {
            s.state = CardState::ReadOnly { reason: reason(&standing) };
        }
        let tx = self.tx.clone();
        let inst = info.instance();
        let (cmd, _) = Worker::spawn(link, move |r| {
            let _ = tx.send(Msg::Report(inst.clone(), r));
        });
        s.cmd = Some(cmd);
        s.write_when_ready = policy == Policy::Full && s.file.first_run_done;
        Ok(s)
    }

    /// Per scan: the deferred first write, the ALSA watch, the power check.
    fn housekeep(&mut self, inst: &str) -> bool {
        let real = self.bus.real();
        let neighbours = self.cfg.neighbours;
        let Some(s) = self.sessions.get_mut(inst) else { return false };
        let alsa = if real { neighbours::alsa_card(&s.info) } else { Some(0) };
        if neighbours
            && real
            && !s.alsa_watch
            && let Some(card) = alsa
        {
            let (tx, rx) = channel::<String>();
            if neighbours::watch_alsa(card, tx).is_ok() {
                s.alsa_watch = true;
                let hub = self.tx.clone();
                let inst = inst.to_string();
                std::thread::spawn(move || {
                    for name in rx {
                        if hub.send(Msg::Outside(inst.clone(), name)).is_err() {
                            break;
                        }
                    }
                });
            }
        }
        if s.write_when_ready && alsa.is_some() {
            s.write_when_ready = false;
            self.write_full(inst);
            return true;
        }
        if s.policy == Policy::Full && s.written.is_some() && s.last_power_check.elapsed() >= POWER_CHECK {
            s.last_power_check = Instant::now();
            if let Some(c) = &s.cmd {
                let _ = c.send(Cmd::CheckPower);
            }
        }
        false
    }

    fn write_full(&mut self, inst: &str) {
        let neighbours = self.cfg.neighbours && self.bus.real();
        let Some(s) = self.sessions.get_mut(inst) else { return };
        let Some(cmd) = &s.cmd else { return };
        let img = image::build(&s.profile, &s.file.desk);
        let monitor = s.profile.unit("monitor").unwrap_or(0);
        let _ = cmd.send(Cmd::Write(img.full(Some((monitor, s.file.desk.monitor.cut)))));
        s.written = Some(img);
        if neighbours {
            mute_mix_recording(s.file.desk.loopback.is_none());
        }
    }

    /// Write what changed between `before` and the desk now.
    fn commit(&mut self, inst: &str, before: &Desk) {
        let neighbours = self.cfg.neighbours && self.bus.real();
        let Some(s) = self.sessions.get_mut(inst) else { return };
        let p = s.profile.clone();
        let d = &s.file.desk;
        let img = image::build(&p, d);
        let mut reqs = match &s.written {
            Some(old) => img.diff(old),
            None => img.full(p.unit("monitor").map(|u| (u, d.monitor.cut))),
        };
        if d.monitor.level != before.monitor.level && d.monitor.level_origin == Origin::App {
            reqs.extend(image::monitor_level(&p, d.monitor.level));
        }
        if d.monitor.phones != before.monitor.phones && d.monitor.phones_origin == Origin::App {
            reqs.extend(image::phones_level(&p, d.monitor.phones));
        }
        if let Some(c) = &s.cmd
            && !reqs.is_empty()
        {
            let _ = c.send(Cmd::Write(reqs));
        }
        s.written = Some(img);
        if neighbours && d.loopback.is_none() != before.loopback.is_none() {
            mute_mix_recording(d.loopback.is_none());
        }
        self.dirty.insert(inst.to_string());
    }

    fn report(&mut self, inst: &str, r: Report) {
        let Some(s) = self.sessions.get_mut(inst) else { return };
        match r {
            Report::Wrote { refused, .. } => {
                if refused.len() != s.skipped {
                    s.skipped = refused.len();
                    self.broadcast();
                }
            }
            Report::Panel(flag) => {
                let what = panel_change(&mut s.file.desk, flag);
                let id = s.id.clone();
                self.dirty.insert(inst.to_string());
                self.event(Event::Panel { device: id, what });
                self.broadcast();
            }
            Report::Read(readings) => {
                let before = s.file.desk.clone();
                let accepting = std::mem::take(&mut s.accepting);
                adopt(&s.profile, &mut s.file.desk, &readings, accepting);
                if accepting {
                    s.changed_outside = None;
                    // The kernel's values are on the card; Main's master goes
                    // back to 0 dB through the normal diff.
                    self.commit(inst, &before);
                    self.broadcast();
                } else if s.file.desk != before {
                    // The card already holds what was read.
                    s.written = Some(image::build(&s.profile, &s.file.desk));
                    self.dirty.insert(inst.to_string());
                    self.broadcast();
                }
            }
            Report::Meters(m) => {
                let device = s.id.clone();
                for c in self.clients.values().filter(|c| c.meters) {
                    let _ = c.tx.send(ServerMsg::Event(Event::Meters { device: device.clone(), meters: m.clone() }));
                }
            }
            Report::PowerLoss(true) => {
                tracing::info!("{inst} lost power; writing the state again");
                self.write_full(inst);
            }
            Report::PowerLoss(false) => {}
            Report::Disconnected => {
                s.cmd = None;
            }
            Report::Halted(why) => {
                tracing::error!("{inst} stopped responding: {why}");
                s.state = CardState::Halted { why };
                s.cmd = None;
                self.broadcast();
            }
        }
    }

    fn update_watch(&mut self) {
        let on = self.clients.values().any(|c| c.meters);
        if on != self.watching {
            self.watching = on;
        }
        for s in self.sessions.values() {
            if let Some(c) = &s.cmd {
                let _ = c.send(Cmd::Watch(on));
            }
        }
    }

    // ---- clients ----------------------------------------------------------

    fn event(&self, e: Event) {
        for c in self.clients.values().filter(|c| c.subscribed) {
            let _ = c.tx.send(ServerMsg::Event(e.clone()));
        }
    }

    fn broadcast(&self) {
        if self.clients.values().any(|c| c.subscribed) {
            self.event(Event::Status(self.status()));
        }
    }

    fn status(&self) -> Status {
        Status {
            version: env!("CARGO_PKG_VERSION").into(),
            devices: self.sessions.values().map(|s| device_status(&self.cfg.store, s)).collect(),
            problems: self.problems.clone(),
        }
    }

    fn pick(&self, device: &Option<String>) -> Result<String, DaemonError> {
        match device {
            Some(d) => self
                .sessions
                .iter()
                .find(|(k, s)| &s.id == d || *k == d)
                .map(|(k, _)| k.clone())
                .ok_or_else(|| DaemonError::UnknownDevice(d.clone())),
            None => match self.sessions.len() {
                0 => Err(DaemonError::NoDevice),
                1 => Ok(self.sessions.keys().next().unwrap().clone()),
                _ => Err(DaemonError::Ambiguous),
            },
        }
    }

    /// A card the model may write to now.
    fn writable(&self, device: &Option<String>) -> Result<String, DaemonError> {
        let inst = self.pick(device)?;
        let s = &self.sessions[&inst];
        match &s.state {
            CardState::Ok => {}
            CardState::ReadOnly { reason } => return Err(DaemonError::ReadOnly(reason.clone())),
            CardState::Halted { why } => return Err(DaemonError::ReadOnly(format!("stopped responding ({why}); replug its USB cable"))),
        }
        if !s.file.first_run_done {
            return Err(DaemonError::FirstRunPending);
        }
        Ok(inst)
    }

    fn step(&mut self, device: &Option<String>, undo: bool) -> Result<Reply, DaemonError> {
        let inst = self.writable(device)?;
        let s = self.sessions.get_mut(&inst).unwrap();
        let before = s.file.desk.clone();
        let stepped = if undo { s.history.undo(&before) } else { s.history.redo(&before) };
        let (_, desk) = stepped.ok_or_else(|| DaemonError::Nothing(if undo { "undo" } else { "redo" }.into()))?;
        s.file.desk = desk;
        self.commit(&inst, &before);
        self.broadcast();
        Ok(Reply::Done)
    }

    fn handle(&mut self, client: u64, req: Req) -> Result<Reply, DaemonError> {
        match req {
            Req::Status | Req::Rescan => Ok(Reply::Status(self.status())),
            Req::Subscribe { meters } => {
                if let Some(c) = self.clients.get_mut(&client) {
                    c.subscribed = true;
                    c.meters = meters;
                }
                self.update_watch();
                Ok(Reply::Status(self.status()))
            }
            Req::Apply { device, op } => {
                let inst = self.writable(&device)?;
                let s = self.sessions.get_mut(&inst).unwrap();
                let before = s.file.desk.clone();
                ops::apply(&s.profile, &mut s.file.desk, &op)?;
                if s.file.desk == before {
                    return Ok(Reply::Done);
                }
                if !op.is_volume() {
                    s.history.record(op.describe(), before.clone());
                }
                self.commit(&inst, &before);
                self.broadcast();
                Ok(Reply::Done)
            }
            Req::Undo { device } => self.step(&device, true),
            Req::Redo { device } => self.step(&device, false),
            Req::Presets { device } => {
                let inst = self.pick(&device)?;
                let p = &self.sessions[&inst].profile;
                let mut v: Vec<PresetInfo> = preset::BUILTIN
                    .iter()
                    .filter(|n| preset::builtin(p, n).is_some())
                    .map(|n| PresetInfo { name: n.to_string(), builtin: true })
                    .collect();
                v.extend(self.cfg.store.presets(p.model()).into_iter().map(|x| PresetInfo { name: x.name, builtin: false }));
                Ok(Reply::Presets(v))
            }
            Req::PresetLoad { device, name } => {
                let inst = self.writable(&device)?;
                let s = self.sessions.get_mut(&inst).unwrap();
                let preset =
                    find_preset(&self.cfg.store, &s.profile, &name).ok_or_else(|| DaemonError::Other(format!("no preset {name}")))?;
                let before = s.file.desk.clone();
                s.file.desk = preset.apply_to(&s.profile, &before);
                s.file.preset = Some(name.clone());
                s.history.record(format!("Load preset {name}"), before.clone());
                self.commit(&inst, &before);
                self.broadcast();
                Ok(Reply::Done)
            }
            Req::PresetSave { device, name } => {
                let inst = self.pick(&device)?;
                if preset::BUILTIN.contains(&name.as_str()) {
                    return Err(DaemonError::Other(format!("{name} is built in; save under another name")));
                }
                let s = self.sessions.get_mut(&inst).unwrap();
                let preset = Preset::capture(&s.profile, &s.file.desk, name.trim());
                if preset.name.is_empty() {
                    return Err(DaemonError::Other("a preset needs a name".into()));
                }
                self.cfg.store.save_preset(&preset).map_err(|e| DaemonError::Other(e.to_string()))?;
                s.file.preset = Some(preset.name);
                self.dirty.insert(inst);
                self.broadcast();
                Ok(Reply::Done)
            }
            Req::PresetDelete { device, name } => {
                let inst = self.pick(&device)?;
                let model = self.sessions[&inst].profile.model().to_string();
                self.cfg.store.delete_preset(&model, &name).map_err(|e| DaemonError::Other(e.to_string()))?;
                let s = self.sessions.get_mut(&inst).unwrap();
                if s.file.preset.as_deref() == Some(name.as_str()) {
                    s.file.preset = None;
                    self.dirty.insert(inst);
                }
                self.broadcast();
                Ok(Reply::Done)
            }
            Req::FirstRun { device, mut desk } => {
                let inst = self.pick(&device)?;
                let s = self.sessions.get_mut(&inst).unwrap();
                if let CardState::ReadOnly { reason } = &s.state {
                    return Err(DaemonError::ReadOnly(reason.clone()));
                }
                desk.reconcile(&s.profile);
                // The volume stays where the knob is (spec §8.8).
                desk.monitor.level = s.file.desk.monitor.level;
                desk.monitor.phones = s.file.desk.monitor.phones;
                s.file.desk = desk;
                s.file.first_run_done = true;
                self.cfg.store.save_device(&s.profile, &s.id, &s.file).map_err(|e| DaemonError::Other(e.to_string()))?;
                self.write_full(&inst);
                self.broadcast();
                Ok(Reply::Done)
            }
            Req::Restore { device } => {
                let inst = self.writable(&device)?;
                self.sessions.get_mut(&inst).unwrap().changed_outside = None;
                self.write_full(&inst);
                self.broadcast();
                Ok(Reply::Done)
            }
            Req::Accept { device } => {
                let inst = self.writable(&device)?;
                let s = self.sessions.get_mut(&inst).unwrap();
                s.accepting = true;
                if let Some(c) = &s.cmd {
                    let _ = c.send(Cmd::ReadOutside);
                }
                Ok(Reply::Done)
            }
            Req::Quit => Ok(Reply::Done),
        }
    }
}

fn mute_mix_recording(on: bool) {
    match neighbours::set_node_mute(neighbours::MIX_RECORDING_NODE, on) {
        Ok(true) => {}
        Ok(false) => tracing::debug!("no {} node to mute", neighbours::MIX_RECORDING_NODE),
        Err(e) => tracing::warn!("muting {}: {e}", neighbours::MIX_RECORDING_NODE),
    }
}

fn reason(s: &Standing) -> String {
    match s {
        Standing::Ok => "ok".into(),
        Standing::UnknownModel => "unknown model".into(),
        Standing::ProfileNotVerified => "profile not verified".into(),
        Standing::ProfileMismatch { problems } => format!("profile does not match the device: {}", problems.join("; ")),
        Standing::FirmwareUntested { version } => format!("firmware {version} is not tested; update the firmware to use the mixer"),
    }
}

fn find_preset(store: &Store, p: &Profile, name: &str) -> Option<Preset> {
    preset::builtin(p, name).or_else(|| store.presets(p.model()).into_iter().find(|x| x.name == name))
}

fn device_status(store: &Store, s: &Session) -> DeviceStatus {
    let preset_changed =
        s.file.preset.as_ref().and_then(|n| find_preset(store, &s.profile, n)).is_some_and(|x| x.differs(&s.profile, &s.file.desk));
    DeviceStatus {
        id: s.id.clone(),
        model: s.profile.model().into(),
        name: s.profile.file.device.name.clone(),
        firmware: profile::firmware_from_bcd(s.info.bcd),
        state: s.state.clone(),
        desk: s.file.desk.clone(),
        first_run_done: s.file.first_run_done,
        preset: s.file.preset.clone(),
        preset_changed,
        undo: s.history.can_undo().map(str::to_string),
        redo: s.history.can_redo().map(str::to_string),
        changed_outside: s.changed_outside.clone(),
        unverified_skipped: s.skipped,
    }
}

/// What a panel flag means for the model, as text for the window.
fn panel_change(d: &mut Desk, f: Flag) -> String {
    match (f.unit, f.cs, f.index) {
        (0x36, 0x12, _) => {
            d.monitor.knob_last = Some("speakers".into());
            "speakers volume".into()
        }
        (0x0a, 2, 4) => {
            // The card does not report the new value (spec §6.3).
            d.monitor.knob_last = Some("phones".into());
            d.monitor.phones_origin = Origin::Knob;
            "headphones volume".into()
        }
        (0x36, 4, _) => "mute speakers".into(),
        (0x36, 5, _) => "second speakers".into(),
        (0x36, 0x0c, _) => "quieter".into(),
        (0x36, 0, _) | (0x36, 1, _) => "listen mode".into(),
        (0x36, 7, _) | (0x36, 8, _) => "talkback".into(),
        (u, c, i) => format!("unit 0x{u:02x} control 0x{c:02x} #{i}"),
    }
}

/// Take values read from the card into the model.
fn adopt(p: &Profile, d: &mut Desk, readings: &[Reading], outside: bool) {
    let mut mono = None;
    let mut mode = None;
    for r in readings {
        match *r {
            Reading::MonitorLevel(db) if (db - d.monitor.level).abs() > 0.01 => {
                d.monitor.level = db;
                d.monitor.level_origin = Origin::Knob;
            }
            Reading::DimDepth(db) => d.monitor.dim_depth = db,
            Reading::AltTrim(db) => d.monitor.alt_trim = db,
            Reading::Cut(b) => d.monitor.cut = b,
            Reading::Dim(b) => d.monitor.dim = b,
            Reading::Alt(b) => d.monitor.alt = b,
            Reading::Mono(b) => mono = Some(b),
            Reading::MonoMode(m) => mode = Some(m),
            Reading::Talkback(b) => d.monitor.talkback = b,
            Reading::Polarity(b) => d.monitor.polarity = b,
            Reading::PhonesMute(b) => d.monitor.phones_mute = b,
            Reading::Rate(_) => {}
            Reading::BusMaster { cn, db } if outside => {
                if let Some(k) = p.file.buses.iter().position(|b| b.master.as_ref().is_some_and(|m| m.audible && m.cn[0] == cn)) {
                    d.mixes[k].master = db.clamp(crate::desk::OFF_DB, 0.0);
                }
            }
            Reading::InputBoost { cn, on } if outside => {
                if let Some(k) = p.file.inputs.iter().position(|i| i.input_fu_cn == Some(cn)) {
                    d.inputs[k].boost = on;
                }
            }
            Reading::InputPolarity { cn, on } if outside => {
                if let Some(k) = p.file.inputs.iter().position(|i| i.input_fu_cn == Some(cn)) {
                    d.inputs[k].polarity = on;
                }
            }
            _ => {}
        }
    }
    let mono = mono.unwrap_or(d.monitor.listen != Listen::Stereo);
    let mode = mode.unwrap_or(match d.monitor.listen {
        Listen::Left => 1,
        Listen::Right => 2,
        _ => 0,
    });
    d.monitor.listen = match (mono, mode) {
        (false, _) => Listen::Stereo,
        (true, 1) => Listen::Left,
        (true, 2) => Listen::Right,
        (true, _) => Listen::Mono,
    };
}

/// Run the daemon in this process until it is told to quit.
pub fn main(json_logs: bool) -> Result<()> {
    let _ = json_logs;
    let lock = crate::runtime::Lock::try_acquire()?.ok_or_else(|| anyhow::anyhow!("another audient-desk daemon or lab run is active"))?;
    let cfg = Config { socket: crate::runtime::socket_path(), store: Store::default_location(), neighbours: true };
    let h = spawn(cfg, Box::new(bus::UsbBus))?;
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    for sig in [signal_hook::consts::SIGINT, signal_hook::consts::SIGTERM] {
        signal_hook::flag::register(sig, stop.clone())?;
    }
    while !stop.load(std::sync::atomic::Ordering::Relaxed) && !h.thread.is_finished() {
        std::thread::sleep(Duration::from_millis(200));
    }
    let r = h.stop();
    drop(lock);
    r
}

/// Connect to the daemon, starting it in the background when no unit
/// runs it (spec §5.1).
pub fn connect(enc: Encoding) -> Result<ipc::Client, ipc::ClientError> {
    let path = crate::runtime::socket_path();
    match ipc::Client::connect(&path, enc) {
        Err(ipc::ClientError::NotRunning) => {}
        other => return other,
    }
    let exe = std::env::current_exe()?;
    std::process::Command::new(exe)
        .arg("daemon")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()?;
    let start = Instant::now();
    loop {
        std::thread::sleep(Duration::from_millis(100));
        match ipc::Client::connect(&path, enc) {
            Err(ipc::ClientError::NotRunning) if start.elapsed() < Duration::from_secs(5) => continue,
            other => return other,
        }
    }
}

#[cfg(test)]
mod tests;
