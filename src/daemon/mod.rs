//! The driver daemon (spec §5, §6): one thread owns the model of every
//! card, a worker thread per card talks USB, a thread per client reads its
//! socket.

pub mod bus;
mod firmware;
mod pipewire;

use rustix::io::Errno;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, SyncSender, channel, sync_channel};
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
    self, CardState, ClientMsg, ClockStatus, DaemonError, DeviceStatus, Encoding, Event, Hello, PresetInfo, Problem, Reply, Req, ServerMsg,
    Status, Welcome,
};
use crate::neighbours;
use crate::profile::{self, Profile};
use crate::protocol::Request;
use crate::store::{DeviceFile, SCHEMA, Store};
use crate::transport::Policy;
use crate::transport::usb::{CardInfo, OpenError};
use bus::Bus;

/// How long a deferred write may wait before the wait is shown.
const WAIT_SHOWN: Duration = Duration::from_secs(5);
const SCAN: Duration = Duration::from_secs(1);
/// Twelve reads; short enough that a lost power is put right before anyone
/// notices.
const POWER_CHECK: Duration = Duration::from_secs(2);
const NEIGHBOURS_CHECK: Duration = Duration::from_secs(5);
const SAVE: Duration = Duration::from_secs(1);
/// How long card writes wait for PipeWire to mute the Mix recording node.
const MUTE_WAIT: Duration = Duration::from_secs(2);

pub struct Config {
    pub socket: PathBuf,
    pub store: Store,
    /// PipeWire, ALSA and the process scan; off in tests.
    pub neighbours: bool,
    /// Where the firmware index comes from: a URL or a file. `None` never
    /// looks.
    pub firmware_index: Option<String>,
}

enum Msg {
    Joined(u64, SyncSender<ServerMsg>),
    Left(u64),
    Client(u64, ClientMsg),
    Report(String, Report),
    Outside(String, String),
    Graph(crate::pwnodes::Graph),
    Index(String, Result<Vec<crate::firmware::index::Release>, String>),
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
    let mut id = 0u64;
    for stream in listener.incoming() {
        let stream = match stream {
            Ok(s) => s,
            Err(e) => {
                // Out of file descriptors and the like: do not spin.
                tracing::warn!("accepting a client: {e}");
                std::thread::sleep(Duration::from_millis(200));
                continue;
            }
        };
        id += 1;
        let tx = tx.clone();
        let _ = std::thread::Builder::new().name(format!("client-{id}")).spawn(move || serve(id, stream, tx));
    }
}

/// Messages a client may have waiting; a client that stops reading loses
/// what does not fit instead of growing the daemon (meters come at 20 Hz).
const CLIENT_QUEUE: usize = 256;

fn serve(id: u64, mut stream: UnixStream, tx: Sender<Msg>) {
    let Ok(Some(b)) = ipc::read_frame(&mut stream) else { return };
    let mut welcome = Welcome { protocol: ipc::PROTOCOL, version: env!("CARGO_PKG_VERSION").into(), refused: None };
    let Ok(hello) = serde_json::from_slice::<Hello>(&b) else {
        welcome.refused = Some("the first message is not a hello".into());
        if let Ok(w) = serde_json::to_vec(&welcome) {
            let _ = ipc::write_frame(&mut stream, &w);
        }
        return;
    };
    if hello.protocol != ipc::PROTOCOL {
        welcome.refused = Some(format!("protocol {} is not {}", hello.protocol, ipc::PROTOCOL));
    }
    let Ok(w) = serde_json::to_vec(&welcome) else { return };
    if ipc::write_frame(&mut stream, &w).is_err() || welcome.refused.is_some() {
        return;
    }
    let enc = hello.encoding;
    let (otx, orx) = sync_channel::<ServerMsg>(CLIENT_QUEUE);
    let Ok(mut out) = stream.try_clone() else { return };
    std::thread::spawn(move || {
        for m in orx {
            let Ok(b) = ipc::encode(enc, &m) else { continue };
            if ipc::write_frame(&mut out, &b).is_err() {
                break;
            }
        }
        // The hub dropped this client (or it went away): close both
        // directions, so a client waiting for a reply gets an error.
        let _ = out.shutdown(std::net::Shutdown::Both);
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
            Err(e) => {
                // Without an id there is nothing to answer: hang up, so the
                // client gets an error instead of waiting forever.
                tracing::warn!("client {id}: bad message: {e}");
                break;
            }
        }
    }
    let _ = tx.send(Msg::Left(id));
}

struct Client {
    tx: SyncSender<ServerMsg>,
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
    worker: Option<std::thread::JoinHandle<()>>,
    file: DeviceFile,
    history: History,
    /// What the card holds from our writes; `None` until the first write.
    written: Option<Image>,
    /// Waiting for the kernel's ALSA card before the first write (§6.4).
    write_when_ready: bool,
    changed_outside: Option<String>,
    /// Registers the model wants that the card has not received because
    /// their code is not verified on real hardware.
    unapplied: BTreeSet<(u8, u8, u8)>,
    alsa_watch: bool,
    /// Scans that found the control device not there or not ours yet: on
    /// hot-plug the sysfs card precedes the device node and its ACL.
    alsa_tries: u8,
    last_power_check: Instant,
    /// When the session opened: a deferred write still waiting long after
    /// is shown as waiting for the kernel's sound card.
    opened: Instant,
    /// The long wait for the kernel's sound card has been announced.
    wait_shown: bool,
    last_neighbours: Instant,
    clock: ClockSeen,
    /// The loaded or saved preset, for the "changed" mark without reading
    /// preset files on every broadcast.
    preset: Option<Preset>,
    /// Where an unreadable state file was moved (spec §5.5).
    broken_state: Option<String>,
    /// The talkback source a mode or rate change took away (spec §6.6).
    talkback_dropped: Option<String>,
    /// Clip LEDs lit since the last clear, per input row and bus column.
    in_clip: Vec<bool>,
    bus_clip: Vec<bool>,
    /// The PipeWire node config holds the model's names.
    names_written: bool,
    /// The recording node is unmuted once the routing written with it has
    /// reached the card, not before.
    unmute_when_written: bool,
    /// Card writes held until PipeWire has muted the Mix recording node:
    /// a change to "Mics only" may raise the mix the loopback still
    /// carries, which the node must not record (spec §7).
    held: Option<(Instant, u64, Vec<Vec<crate::protocol::Request>>)>,
    /// Number of the last mute request a hold waits for: a late answer to
    /// an earlier one, whose hold timed out, releases nothing.
    hold_gen: u64,
    /// Writes sent to the worker and not yet reported back. A reading that
    /// arrives meanwhile was taken before them and may show old values.
    writes_pending: u32,
    /// The last power check found the power-on pattern and rewrote.
    power_rewritten: bool,
    /// A reading was dropped as stale: read again when the writes are out.
    /// The panel flags it held, whose registers are read only on a flag.
    reread_due: Option<Vec<Flag>>,
    /// The registers of each write handed to the worker and not yet done.
    inflight: VecDeque<BTreeSet<(u8, u8)>>,
    /// The panel registers read at connect have not come in: a first run
    /// now would write over a Mute speakers it has not seen.
    panel_read_pending: bool,
    /// The panel read at connect after the first run is out: what it shows
    /// on was set while another program had the card, and is kept.
    handover_read: bool,
    standing: crate::access::Standing,
}

/// The clock as last read: selector pin, and rate and validity by source unit.
#[derive(Default)]
struct ClockSeen {
    pin: Option<u8>,
    /// The optical mode the card holds, as last read or written.
    optical_mode: Option<u8>,
    rate: BTreeMap<u8, u32>,
    valid: BTreeMap<u8, bool>,
}

struct Hub {
    /// Another process seen holding a card's node at the last check, by
    /// instance: a second sighting lets go of the card.
    holders: BTreeMap<String, u32>,
    cfg: Config,
    bus: Box<dyn Bus>,
    tx: Sender<Msg>,
    clients: BTreeMap<u64, Client>,
    sessions: BTreeMap<String, Session>,
    problems: Vec<Problem>,
    dirty: BTreeSet<String>,
    watching: bool,
    pipewire: Option<pipewire::PipeWire>,
    graph: Option<crate::pwnodes::Graph>,
    fw: firmware::State,
    /// Clients whose event queue overflowed; dropped after the message.
    lagging: std::cell::RefCell<BTreeSet<u64>>,
}

impl Hub {
    fn new(cfg: Config, bus: Box<dyn Bus>, tx: Sender<Msg>) -> Self {
        let pipewire = (cfg.neighbours && bus.real()).then(|| {
            let tx = tx.clone();
            pipewire::PipeWire::spawn(move |g| {
                let _ = tx.send(Msg::Graph(g));
            })
        });
        Hub {
            cfg,
            bus,
            tx,
            clients: BTreeMap::new(),
            sessions: BTreeMap::new(),
            problems: vec![],
            dirty: BTreeSet::new(),
            watching: false,
            pipewire,
            graph: None,
            holders: BTreeMap::new(),
            fw: firmware::State::default(),
            lagging: Default::default(),
        }
    }

    fn run(mut self, rx: Receiver<Msg>) -> Result<()> {
        let mut last_scan = Instant::now() - SCAN;
        let mut last_save = Instant::now();
        loop {
            if last_scan.elapsed() >= SCAN {
                last_scan = Instant::now();
                self.scan();
            }
            // PipeWire that does not answer must not hold the card: what the
            // recording may hear then is the lesser harm.
            for (inst, s) in &mut self.sessions {
                if s.held.as_ref().is_some_and(|(at, _, _)| at.elapsed() >= MUTE_WAIT) {
                    tracing::warn!("{inst}: PipeWire did not confirm the Mix recording mute; writing");
                    release_held(s, inst);
                }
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
                        // Quitting mid-write would cut the image short.
                        if self.fw.running() {
                            self.reply(id, m.id, Err(DaemonError::FirmwareBusy));
                            continue;
                        }
                        self.reply(id, m.id, Ok(Reply::Done));
                        break;
                    }
                    if matches!(m.req, Req::Rescan) {
                        self.scan();
                    }
                    // systemctl takes a second or two: the reply waits for
                    // it on a thread of its own, so the window can say why a
                    // restart failed while the cards are served meanwhile.
                    if matches!(m.req, Req::RestartPipeWire) {
                        self.restart_pipewire(id, m.id);
                        continue;
                    }
                    // The reply waits for the index to come in.
                    if let Req::FirmwareCheck { device } = &m.req {
                        if let Err(e) = self.firmware_check(device, id, m.id) {
                            self.reply(id, m.id, Err(e));
                        }
                        continue;
                    }
                    let result = self.handle(id, m.req);
                    self.reply(id, m.id, result);
                }
                Ok(Msg::Report(inst, r)) => self.report(&inst, r),
                Ok(Msg::Index(slug, r)) => self.index_in(slug, r),
                Ok(Msg::Firmware(p)) => self.firmware_progress(p),
                Ok(Msg::Image(r)) => self.firmware_image(r),
                Ok(Msg::Replied(client, id, result)) => self.reply(client, id, result),
                Ok(Msg::Muted(inst, n)) => {
                    if let Some(s) = self.sessions.get_mut(&inst)
                        && s.held.as_ref().is_some_and(|(_, g, _)| *g == n)
                    {
                        release_held(s, &inst);
                    }
                }
                Ok(Msg::Graph(g)) => {
                    self.graph = Some(g);
                    self.broadcast();
                }
                Ok(Msg::Outside(inst, what)) => {
                    if let Some(s) = self.sessions.get_mut(&inst) {
                        s.changed_outside = Some(what);
                        self.broadcast();
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
            self.drop_lagging();
        }
        self.save();
        // The worker takes its queue in order, so a write under way is
        // finished before the stop: a batch cut short would leave Mute
        // speakers on, which the next start keeps as the quieter state.
        for s in self.sessions.values_mut() {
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

    /// Restart PipeWire and answer once systemctl has. The PipeWire thread
    /// reconnects and mutes the node it brings back, if "Mics only" wants it.
    fn restart_pipewire(&mut self, client: u64, id: u64) {
        if self.pipewire.is_none() {
            self.reply(client, id, Err(DaemonError::Other("PipeWire is not managed here".into())));
            return;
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
    }

    fn reply(&mut self, client: u64, id: u64, result: Result<Reply, DaemonError>) {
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
        let Some(found) = self.bus.scan() else { return };
        let gone: Vec<String> = self.sessions.keys().filter(|k| !found.iter().any(|f| &f.instance() == *k)).cloned().collect();
        let mut changed = !gone.is_empty();
        for inst in gone {
            self.close(&inst);
            tracing::info!("{inst} disconnected");
        }
        let mut problems = Vec::new();
        let check_neighbours = self.bus.real() && self.cfg.neighbours;
        let mut in_update_mode = Vec::new();
        for info in &found {
            let inst = info.instance();
            // An update owns the card until it is done; a card it left hung
            // is not touched until it is replugged.
            if self.fw.owns(info) {
                changed |= self.close(&inst).is_some();
                if self.fw.is_hung(info) {
                    problems.push(Problem::Stopped { device: inst });
                }
                continue;
            }
            if crate::firmware::dfu::is_dfu_mode(info) {
                changed |= self.close(&inst).is_some();
                problems.push(Problem::UpdateMode { device: inst });
                in_update_mode.push(info.clone());
                if let Some(p) = profile::for_usb(info.vendor, info.product) {
                    self.fetch_index(&p, false);
                }
                continue;
            }
            if let Some(s) = self.sessions.get_mut(&inst) {
                // A writer that starts later, or a VM that takes the card,
                // must stop us too (§6.2); /proc is scanned every few seconds.
                if !check_neighbours || s.last_neighbours.elapsed() < NEIGHBOURS_CHECK {
                    continue;
                }
                s.last_neighbours = Instant::now();
            }
            let Some(p) = profile::for_usb(info.vendor, info.product) else { continue };
            if check_neighbours {
                let problem = if neighbours::in_vm(info) {
                    Some(Problem::InVirtualMachine { device: inst.clone() })
                } else {
                    neighbours::other_writer(info).map(|(process, pid)| Problem::UsedBy { device: inst.clone(), process, pid })
                };
                // `lsusb -v` and the like open the node for a moment: an
                // unknown holder counts when two checks in a row see it.
                let flap = match &problem {
                    Some(Problem::UsedBy { process, pid, .. }) if !neighbours::known_writer(process) => {
                        let seen = self.holders.insert(inst.clone(), *pid) == Some(*pid);
                        !seen && self.sessions.contains_key(&inst)
                    }
                    _ => {
                        self.holders.remove(&inst);
                        false
                    }
                };
                if let Some(problem) = problem.filter(|_| !flap) {
                    if self.sessions.contains_key(&inst) {
                        tracing::warn!("{inst}: {problem:?}; letting go of the card");
                        self.close(&inst);
                        changed = true;
                    }
                    problems.push(problem);
                    continue;
                }
            }
            if self.sessions.contains_key(&inst) {
                continue;
            }
            match self.open(info.clone(), Arc::new(p)) {
                Ok(s) => {
                    tracing::info!("{} connected: {:?}", inst, s.state);
                    self.fetch_index(&s.profile, false);
                    if let (Some(pw), Some(card)) = (&self.pipewire, &s.profile.file.device.pipewire_card) {
                        pw.card(card);
                    }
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
        self.fw.in_update_mode = in_update_mode;
        changed |= self.fw.forget_replugged(&found);
        self.fetch_daily();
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

    /// Stop the worker, keep the state on disk and forget the session.
    /// Returns the worker's thread, to wait until it let go of the card.
    fn close(&mut self, inst: &str) -> Option<std::thread::JoinHandle<()>> {
        let mut s = self.sessions.remove(inst)?;
        if let Some(c) = &s.cmd {
            let _ = c.send(Cmd::Stop);
        }
        if let Err(e) = self.cfg.store.save_device(&s.profile, &s.id, &s.file) {
            tracing::error!("saving the state: {e}");
        }
        self.dirty.remove(inst);
        s.worker.take()
    }

    fn open(&mut self, info: CardInfo, p: Arc<Profile>) -> Result<Session, OpenError> {
        let (standing, policy) = access::decide(Some(&p), &info);
        // A card without a serial number is "default" when it sits in the
        // port that file was written for (or the file names none); any
        // other is known by its port, which a replug into the same socket
        // keeps. Two cards never share a state file.
        let port = info.port.clone();
        let id = info.serial.clone().filter(|s| !s.is_empty()).unwrap_or_else(|| {
            let taken = self.sessions.values().any(|s| s.id == "default");
            let owner = self.cfg.store.device_port(&p, "default");
            if !taken && owner.as_ref().is_none_or(|o| *o == port) { "default".into() } else { format!("port-{port}") }
        });
        let loaded = self.cfg.store.load_device(&p, &id);
        let broken_state = loaded.broken.as_ref().map(|b| {
            tracing::warn!("the saved state was unreadable and is kept as {}", b.display());
            b.display().to_string()
        });
        let file = loaded.value.unwrap_or_else(|| DeviceFile {
            schema: SCHEMA,
            model: p.model().into(),
            first_run_done: false,
            preset: None,
            desk: Desk::factory(&p),
            first_run_desk: None,
            port: None,
        });
        let mut file = file;
        if id == "default" {
            file.port = Some(port);
        }
        // The card does not report the headphone level, and it may have
        // been power-cycled since the file was written: the saved value is
        // no longer known to be on the card.
        if file.desk.monitor.phones_origin == Origin::App {
            file.desk.monitor.phones_origin = Origin::Unknown;
        }
        // The speaker knob may have moved meanwhile: until the card is read
        // the saved level is not known to play, and a step must not start
        // from it.
        file.desk.monitor.level_origin = Origin::Unknown;
        let mut s = Session {
            id,
            profile: p.clone(),
            info: info.clone(),
            state: CardState::Ok,
            policy,
            cmd: None,
            worker: None,
            file,
            history: History::default(),
            written: None,
            write_when_ready: false,
            changed_outside: None,
            unapplied: BTreeSet::new(),
            alsa_watch: false,
            alsa_tries: 0,
            last_power_check: Instant::now(),
            opened: Instant::now(),
            wait_shown: false,
            last_neighbours: Instant::now(),
            clock: ClockSeen::default(),
            preset: None,
            broken_state,
            talkback_dropped: None,
            in_clip: Vec::new(),
            bus_clip: Vec::new(),
            names_written: false,
            unmute_when_written: false,
            held: None,
            hold_gen: 0,
            writes_pending: 0,
            power_rewritten: false,
            reread_due: None,
            inflight: VecDeque::new(),
            panel_read_pending: false,
            handover_read: false,
            standing: standing.clone(),
        };
        s.preset = s.file.preset.as_ref().and_then(|n| find_preset(&self.cfg.store, &p, n));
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
        let (cmd, worker) = Worker::spawn(link, move |r| {
            let _ = tx.send(Msg::Report(inst.clone(), r));
        });
        // Before the first run nothing of ours is on the card: what Mute
        // speakers, Quieter and the rest read is the panel's or the last
        // program's, which the first run keeps (spec §8.8).
        if policy == Policy::Full && !s.file.first_run_done {
            let _ = cmd.send(Cmd::ReadPanel { flags: None });
            s.panel_read_pending = true;
        }
        // After it, the state is written again (§6.2), but a mute set on the
        // panel or by another program meanwhile is kept: quieter wins. Only
        // what reads on is taken, since the read of these registers is not
        // known to be truthful.
        if policy == Policy::Full && s.file.first_run_done {
            let _ = cmd.send(Cmd::ReadHandover);
            s.handover_read = true;
        }
        s.cmd = Some(cmd);
        s.worker = Some(worker);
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
            // A device node not there or not ours yet is tried for a few
            // scans; any other failure is said once, not retried each scan.
            match neighbours::watch_alsa(card, tx) {
                Err(e) if [Errno::NOENT, Errno::ACCESS].map(|x| x.raw_os_error()).contains(&e.errno()) && s.alsa_tries < 5 => {
                    s.alsa_tries += 1;
                }
                Err(e) => {
                    s.alsa_watch = true;
                    tracing::warn!("{inst}: watching the ALSA controls: {e}; changes by other programs go unnoticed");
                }
                Ok(_) => {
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
        }
        // Subscribers learn of a long wait when it becomes one.
        let mut shown = false;
        if s.write_when_ready && !s.wait_shown && s.opened.elapsed() > WAIT_SHOWN {
            s.wait_shown = true;
            shown = true;
        }
        // Not before the read at connect is in: the write would lift a
        // mute it is about to keep.
        if s.write_when_ready && alsa.is_some() && !s.handover_read {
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
        shown
    }

    fn write_full(&mut self, inst: &str) {
        let real = self.bus.real();
        let neighbours = self.cfg.neighbours && real;
        let Some(s) = self.sessions.get_mut(inst) else { return };
        // The card keeps its factory state until the first run (§6.2).
        if !s.file.first_run_done {
            return;
        }
        if s.cmd.is_none() {
            return;
        }
        if let Some(k) = talkback_lost(&s.profile, &s.file.desk, interface_rate(&s.profile, &s.clock)) {
            s.file.desk.monitor.talkback_source = None;
            s.talkback_dropped = Some(k);
        }
        let img = image::build_over(&s.profile, &s.file.desk, s.written.as_ref());
        let mut reqs = img.full(s.profile.unit("monitor").map(|u| (u, s.file.desk.monitor.cut)));
        guard_optical(&s.profile, &mut s.clock, &mut reqs);
        track_unapplied(&mut s.unapplied, &s.profile, &reqs, real);
        dispatch(s, inst, reqs);
        s.written = Some(img);
        if neighbours && let Some(pw) = &self.pipewire {
            if s.file.desk.loopback.is_none() {
                pw.mute_mix_recording(true);
            } else {
                s.unmute_when_written = true;
            }
            s.names_written = write_names(&s.profile, &s.file.desk);
        }
        self.clock_rule(inst);
    }

    /// The clock rule (spec §6.6): Optical is selected only while the
    /// optical input is valid at the interface's rate, otherwise Internal.
    /// A write to Internal goes ahead of what is held back.
    fn clock_rule(&mut self, inst: &str) {
        let Some(s) = self.sessions.get_mut(inst) else { return };
        if s.written.is_none() || s.write_when_ready {
            return;
        }
        let p = s.profile.clone();
        let Some((sel, internal, optical)) = selector(&p) else { return };
        let Some(rate) = interface_rate(&p, &s.clock) else { return };
        let Some(pin) = s.clock.pin else { return };
        let (valid, orate) = optical_seen(&p, &s.clock);
        let want = if s.file.desk.clock == crate::desk::Clock::Optical && valid && orate.abs_diff(rate) < 100 { optical } else { internal };
        if pin == want {
            return;
        }
        tracing::info!("{inst}: clock selector to {}", if want == optical { "Optical" } else { "Internal" });
        s.clock.pin = Some(want);
        let req = Request::set(sel.0, sel.1, sel.2, vec![want]);
        match (&s.cmd, want == internal) {
            (Some(c), true) => {
                if c.send(Cmd::Write(vec![req.clone()])).is_ok() {
                    s.writes_pending += 1;
                    s.inflight.push_back(registers(&[req]));
                }
            }
            _ => dispatch(s, inst, vec![req]),
        }
    }

    /// Write what changed between `before` and the desk now.
    fn commit(&mut self, inst: &str, before: &Desk) {
        let real = self.bus.real();
        let neighbours = self.cfg.neighbours && real;
        let Some(s) = self.sessions.get_mut(inst) else { return };
        let p = s.profile.clone();
        self.dirty.insert(inst.to_string());
        // Nothing reaches the card before the first run, nor before the
        // deferred full write that waits for the connect read and the
        // kernel's controls (§6.4).
        if s.write_when_ready || (s.written.is_none() && !s.file.first_run_done) {
            return;
        }
        // A digital input the optical mode or the rate takes away cannot
        // stay the talkback source (spec §6.6).
        if let Some(k) = talkback_lost(&p, &s.file.desk, interface_rate(&p, &s.clock)) {
            s.file.desk.monitor.talkback_source = None;
            s.talkback_dropped = Some(k);
        }
        let d = &s.file.desk;
        let img = image::build_over(&p, d, s.written.as_ref());
        let mut reqs = match &s.written {
            Some(old) => img.diff(old),
            None => img.full(p.unit("monitor").map(|u| (u, d.monitor.cut))),
        };
        guard_optical(&p, &mut s.clock, &mut reqs);
        // A level set by the app is sent even when it equals the model's
        // value: after a knob turn the model's value is not the card's.
        let (m, b) = (&d.monitor, &before.monitor);
        if (m.level, m.level_origin) != (b.level, b.level_origin) && m.level_origin == Origin::App {
            reqs.extend(image::monitor_level(&p, d.monitor.level));
        }
        if (m.phones, m.phones_origin) != (b.phones, b.phones_origin) && m.phones_origin == Origin::App {
            reqs.extend(image::phones_level(&p, d.monitor.phones));
        }
        track_unapplied(&mut s.unapplied, &p, &reqs, real);
        let to_mics_only = s.file.desk.loopback.is_none() && before.loopback.is_some();
        if neighbours
            && to_mics_only
            && let Some(pw) = &self.pipewire
        {
            // The node is muted before the card hears this change.
            s.unmute_when_written = false;
            // A new request: a hold still waiting waits for this one now.
            s.hold_gen += 1;
            let n = s.hold_gen;
            match &mut s.held {
                Some((_, g, _)) => *g = n,
                None => s.held = Some((Instant::now(), n, Vec::new())),
            }
            let (hub, inst2) = (self.tx.clone(), inst.to_string());
            pw.mute_then(Box::new(move || {
                let _ = hub.send(Msg::Muted(inst2, n));
            }));
        }
        if !reqs.is_empty() {
            dispatch(s, inst, reqs);
        }
        s.written = Some(img);
        let d = &s.file.desk;
        if neighbours && let Some(pw) = &self.pipewire {
            if !to_mics_only && d.loopback.is_some() && before.loopback.is_none() {
                if s.writes_pending == 0 && s.held.is_none() {
                    pw.mute_mix_recording(false);
                } else {
                    s.unmute_when_written = true;
                }
            }
            // Renames reach the node config at once (spec §7).
            if crate::pwnodes::nodes(&p, d) != crate::pwnodes::nodes(&p, before) || !s.names_written {
                s.names_written = write_names(&p, d);
            }
        }
        self.dirty.insert(inst.to_string());
        self.clock_rule(inst);
    }

    fn report(&mut self, inst: &str, r: Report) {
        // A panel re-read that met the power-on pattern: the rest may be
        // the firmware's defaults, so only a press it shows (Mute speakers
        // or Quieter on) is taken, and written whatever else is queued.
        if let Report::PowerLossRead { readings, flags } = r {
            let Some(s) = self.sessions.get_mut(inst) else { return };
            s.panel_read_pending = false;
            // The kernel's mixer can make the pattern too: then the card
            // did not lose power and this is an ordinary reading.
            if s.changed_outside.is_some() {
                return self.report(inst, Report::Read { readings, flags });
            }
            let before = s.file.desk.clone();
            let pressed = take_presses(&mut s.file.desk.monitor, &readings, &flags);
            if s.written.is_some() && !s.power_rewritten {
                return self.report(inst, Report::PowerLoss(true));
            }
            if pressed {
                self.commit(inst, &before);
                self.broadcast();
            }
            return;
        }
        let Some(s) = self.sessions.get_mut(inst) else { return };
        match r {
            Report::Wrote { refused, .. } => {
                s.writes_pending = s.writes_pending.saturating_sub(1);
                // Held writes count as pending: the node stays muted until
                // the card has them too.
                if s.writes_pending == 0
                    && s.held.is_none()
                    && std::mem::take(&mut s.unmute_when_written)
                    && s.file.desk.loopback.is_some()
                    && let Some(pw) = &self.pipewire
                {
                    pw.mute_mix_recording(false);
                }
                // This write ran after any reading reported before it: a
                // flag waiting for a re-read whose register it set is
                // answered, by a value the model holds.
                // A refused write left the register as it was: its flag
                // still waits.
                let mut regs = s.inflight.pop_front().unwrap_or_default();
                for (r, _) in &refused {
                    regs.remove(&(r.unit, r.cs));
                }
                if let Some(due) = s.reread_due.as_mut() {
                    due.retain(|f| !regs.contains(&(f.unit, f.cs)));
                }
                if s.writes_pending == 0
                    && s.held.is_none()
                    && let Some(flags) = s.reread_due.take()
                    && let Some(c) = &s.cmd
                {
                    let _ = c.send(Cmd::Reread);
                    if !flags.is_empty() {
                        let _ = c.send(Cmd::ReadPanel { flags: Some(flags) });
                    }
                }
                for (r, why) in refused {
                    tracing::debug!("{inst}: not sent {r:?}: {why:?}");
                }
            }
            Report::Panel(flag) => {
                let what = panel_change(&mut s.file.desk, flag);
                let id = s.id.clone();
                self.dirty.insert(inst.to_string());
                self.event(Event::Panel { device: id, what });
                self.broadcast();
            }
            Report::Read { readings, flags } => {
                if readings.iter().any(|r| matches!(r, Reading::Cut(_))) {
                    s.panel_read_pending = false;
                }
                let clock_before = clock_status(&s.profile, &s.clock, s.file.desk.clock);
                take_clock(&mut s.clock, &readings);
                let clock_moved = clock_status(&s.profile, &s.clock, s.file.desk.clock) != clock_before;
                let before = s.file.desk.clone();
                // Taken before a write still queued: read again once the
                // writes are out, or a knob turn meanwhile would be lost.
                // Before the deferred full write, what reads may be the
                // power-on defaults (no pattern check before our first
                // write): it is read again after the write.
                if s.writes_pending == 0 && s.held.is_none() && !s.write_when_ready {
                    adopt(&s.profile, &mut s.file.desk, &readings, false);
                } else {
                    // The panel flags behind this reading will not come
                    // again: their registers are read once the writes are
                    // out (spec §6.3).
                    let due = s.reread_due.get_or_insert_with(Vec::new);
                    due.extend(flags.iter().copied());
                    // The speaker level reads truthfully and no full write
                    // carries it: unless a level write of ours is on its
                    // way, it is what plays, and a step must start from it.
                    let level = s.profile.reg_opt(&s.profile.file.monitor.level).map(|r| (r.unit, r.cs));
                    if !s.inflight.iter().any(|b| level.is_some_and(|k| b.contains(&k))) {
                        let lv: Vec<Reading> = readings.iter().filter(|r| matches!(r, Reading::MonitorLevel(_))).cloned().collect();
                        adopt(&s.profile, &mut s.file.desk, &lv, false);
                    } else if flags.iter().any(|f| level == Some((f.unit, f.cs))) {
                        // The knob turned before our level write went out,
                        // which then wrote over it. Quieter wins: a turn
                        // down is written back after it.
                        let m = &mut s.file.desk.monitor;
                        for r in &readings {
                            if let Reading::MonitorLevel(db) = *r
                                && db < m.level
                            {
                                m.level = db;
                                m.level_origin = Origin::App;
                            }
                        }
                        if s.file.desk != before {
                            self.commit(inst, &before);
                            self.broadcast();
                            return;
                        }
                    }
                    // Quieter wins: Mute speakers or Quieter seen on goes
                    // into the model and onto the card now, whatever the
                    // queued writes do to it. At worst a mute the window
                    // has just lifted comes back, which is quiet and seen.
                    if take_presses(&mut s.file.desk.monitor, &readings, &flags) {
                        self.commit(inst, &before);
                        self.broadcast();
                        return;
                    }
                }
                if clock_moved {
                    // A rate change can take the talkback source away too.
                    if talkback_lost(&s.profile, &s.file.desk, interface_rate(&s.profile, &s.clock)).is_some() {
                        self.commit(inst, &before);
                    }
                    self.clock_rule(inst);
                }
                let Some(s) = self.sessions.get_mut(inst) else { return };
                if s.file.desk == before {
                    if clock_moved {
                        self.broadcast();
                    }
                } else {
                    // The card already holds what was read. Before the first
                    // write there is no image, and reading must not make one:
                    // it would arm the power check and its rewrite (§6.2).
                    if s.written.is_some() {
                        s.written = Some(image::build_over(&s.profile, &s.file.desk, s.written.as_ref()));
                    }
                    self.dirty.insert(inst.to_string());
                    self.broadcast();
                }
            }
            Report::Handover { readings, power_on } => {
                s.handover_read = false;
                take_clock(&mut s.clock, &readings);
                let before = s.file.desk.clone();
                // What plays: a step must start from it (see Read).
                let level = s.profile.reg_opt(&s.profile.file.monitor.level).map(|r| (r.unit, r.cs));
                if !s.inflight.iter().any(|b| level.is_some_and(|k| b.contains(&k))) {
                    let lv: Vec<Reading> = readings.iter().filter(|r| matches!(r, Reading::MonitorLevel(_))).cloned().collect();
                    adopt(&s.profile, &mut s.file.desk, &lv, false);
                }
                // The buttons read what the card applies (protocol §4): what
                // was switched while the daemon was away is taken, on and
                // off alike. After a power loss they read the firmware's
                // defaults, and what lasts only until switched off is off.
                if power_on {
                    s.file.desk.monitor.forget_momentary();
                } else {
                    let buttons: Vec<Reading> = readings
                        .iter()
                        .filter(|r| {
                            matches!(
                                r,
                                Reading::Cut(_)
                                    | Reading::Dim(_)
                                    | Reading::Alt(_)
                                    | Reading::Mono(_)
                                    | Reading::MonoMode(_)
                                    | Reading::Polarity(_)
                                    | Reading::Talkback(_)
                                    | Reading::CueSolo(_)
                                    | Reading::PhonesMute(_)
                            )
                        })
                        .cloned()
                        .collect();
                    adopt(&s.profile, &mut s.file.desk, &buttons, false);
                }
                // Quieter wins: what reads on is kept on, the headphone
                // mute too, as a read its flag would ask for.
                let all = [Flag { unit: 0x0a, cs: 1, index: 4 }];
                let mut changed = take_presses(&mut s.file.desk.monitor, &readings, &all);
                // A deeper Quieter or a lower trim of the second speakers
                // left by another program is kept: the deeper of the two.
                // Not from a card that lost power: those are the firmware's
                // defaults, not anybody's choice.
                let m = &mut s.file.desk.monitor;
                for r in readings.iter().filter(|_| !power_on) {
                    match *r {
                        Reading::DimDepth(db) if db < m.dim_depth => {
                            m.dim_depth = db;
                            changed = true;
                        }
                        Reading::AltTrim(db) if db < m.alt_trim => {
                            m.alt_trim = db;
                            changed = true;
                        }
                        _ => {}
                    }
                }
                if changed || s.file.desk != before {
                    if s.written.is_some() {
                        self.commit(inst, &before);
                    } else {
                        self.dirty.insert(inst.to_string());
                    }
                    self.broadcast();
                }
                // The write it held back goes now, not at the next scan.
                if self.housekeep(inst) {
                    self.broadcast();
                }
            }
            Report::Outside(readings) => {
                let before = s.file.desk.clone();
                adopt(&s.profile, &mut s.file.desk, &readings, true);
                s.changed_outside = None;
                // The card holds the kernel's values, not our last write:
                // forget those registers so the diff writes all of them,
                // Main's master back to 0 dB included (§7).
                let outside: Vec<_> = crate::device::outside_reads(&s.profile).into_iter().map(|(r, _)| (r.unit, r.cs, r.cn)).collect();
                if let Some(w) = &mut s.written {
                    w.regs.retain(|k, _| !outside.contains(&(k.unit, k.cs, k.cn)));
                }
                self.commit(inst, &before);
                self.broadcast();
            }
            Report::Meters(mut m) => {
                // A meter read clears the card's clip bits (protocol §10): the
                // daemon keeps them lit until the user clears them.
                latch(&mut s.in_clip, &mut m.in_clip);
                latch(&mut s.bus_clip, &mut m.bus_clip);
                let device = s.id.clone();
                for c in self.clients.values().filter(|c| c.meters) {
                    let _ = c.tx.try_send(ServerMsg::Event(Event::Meters { device: device.clone(), meters: m.clone() }));
                }
            }
            // The pattern again right after our rewrite: the rewrite could
            // not clear it (registers it may not write), and writing again
            // every check would toggle Mute speakers forever.
            Report::PowerLoss(true) if s.power_rewritten => {}
            // The kernel's mixer set the masters (all at minimum looks like
            // a power-on): that is the Changed outside bar's business.
            Report::PowerLoss(true) if s.changed_outside.is_some() => {}
            Report::PowerLoss(true) if s.written.is_some() => {
                s.power_rewritten = true;
                tracing::info!("{inst} lost power; writing the state again");
                // A power-on leaves the speakers and the headphones at
                // −128 dB (protocol §12); the next read corrects the speakers
                // if the knob has moved since.
                let m = &mut s.file.desk.monitor;
                m.phones = crate::desk::OFF_DB;
                m.phones_origin = Origin::Hardware;
                m.level = crate::desk::OFF_DB;
                m.level_origin = Origin::Hardware;
                m.forget_momentary();
                self.write_full(inst);
            }
            Report::PowerLoss(false) => s.power_rewritten = false,
            // Turned into one of the others above.
            Report::PowerLossRead { .. } => {}
            Report::PowerLoss(true) => {}
            Report::Disconnected => {
                // Until the scan drops it, nothing may pretend to reach it.
                s.cmd = None;
                s.state = CardState::ReadOnly { reason: "the interface was disconnected".into() };
                self.broadcast();
            }
            Report::Halted(why) => {
                tracing::error!("{inst} stopped responding: {why}");
                s.state = CardState::Halted { why };
                s.cmd = None;
                s.panel_read_pending = false;
                s.handover_read = false;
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
        for (id, c) in self.clients.iter().filter(|(_, c)| c.subscribed) {
            // A client that missed a change would act on a stale state:
            // it is hung up on, and reconnects to a fresh one (spec §5.2).
            if c.tx.try_send(ServerMsg::Event(e.clone())).is_err() {
                self.lagging.borrow_mut().insert(*id);
            }
        }
    }

    /// Hang up on the clients whose queue overflowed.
    fn drop_lagging(&mut self) {
        let lagging = std::mem::take(&mut *self.lagging.borrow_mut());
        if lagging.is_empty() {
            return;
        }
        for id in lagging {
            tracing::warn!("client {id}: its queue is full; hanging up");
            self.clients.remove(&id);
        }
        self.update_watch();
    }

    fn broadcast(&self) {
        if self.clients.values().any(|c| c.subscribed) {
            self.event(Event::Status(self.status()));
        }
    }

    fn status(&self) -> Status {
        Status {
            version: env!("CARGO_PKG_VERSION").into(),
            devices: self
                .sessions
                .values()
                .map(|s| device_status(s, self.graph.as_ref(), self.pipewire.is_some(), self.firmware_status(&s.profile, s.info.bcd)))
                .collect(),
            problems: self.problems.clone(),
            firmware: self.fw.job.as_ref().map(|j| j.status.clone()),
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
        // The saved state is about to be written (after the connect read
        // and the kernel's controls): a change now would be lost, since
        // the full write carries no volumes, and Restore would write before
        // the read it waits for.
        if s.write_when_ready {
            return Err(DaemonError::Other(if s.opened.elapsed() > WAIT_SHOWN {
                "waiting for the kernel's sound card before the saved state is written".into()
            } else {
                "the interface is still being read: try again in a moment".into()
            }));
        }
        Ok(inst)
    }

    fn step(&mut self, device: &Option<String>, undo: bool) -> Result<Reply, DaemonError> {
        let inst = self.writable(device)?;
        let s = self.sessions.get_mut(&inst).unwrap();
        let before = s.file.desk.clone();
        let stepped = if undo { s.history.undo(&before) } else { s.history.redo(&before) };
        let (_, mut desk) = stepped.ok_or_else(|| DaemonError::Nothing(if undo { "undo" } else { "redo" }.into()))?;
        desk.guard_bypass(&s.profile, &before);
        s.file.desk = desk;
        self.commit(&inst, &before);
        self.broadcast();
        Ok(Reply::Done)
    }

    fn handle(&mut self, client: u64, req: Req) -> Result<Reply, DaemonError> {
        match req {
            Req::Status | Req::Rescan => Ok(Reply::Status(self.status())),
            Req::ClearClips { device } => {
                let inst = self.pick(&device)?;
                let s = self.sessions.get_mut(&inst).unwrap();
                s.in_clip.clear();
                s.bus_clip.clear();
                Ok(Reply::Done)
            }
            Req::Subscribe { meters } => {
                if let Some(c) = self.clients.get_mut(&client) {
                    c.subscribed = true;
                    c.meters = meters;
                }
                self.update_watch();
                Ok(Reply::Status(self.status()))
            }
            Req::Apply { device, op } => {
                // Quieter is taken while the saved state waits to be
                // written: the full write carries the mute bits.
                let quieter = matches!(op, ops::Op::Cut { on: true } | ops::Op::Dim { on: true } | ops::Op::PhonesMute { on: true });
                if quieter
                    && let Ok(inst) = self.pick(&device)
                    && let Some(s) = self.sessions.get_mut(&inst)
                    && s.write_when_ready
                    && s.state == CardState::Ok
                {
                    ops::apply(&s.profile, &mut s.file.desk, &op)?;
                    self.dirty.insert(inst);
                    self.broadcast();
                    return Ok(Reply::Done);
                }
                let inst = self.writable(&device)?;
                let real = self.bus.real();
                let s = self.sessions.get_mut(&inst).unwrap();
                let before = s.file.desk.clone();
                ops::apply(&s.profile, &mut s.file.desk, &op)?;
                if s.file.desk == before {
                    return Ok(Reply::Done);
                }
                // On the real card a single change that needs an unverified
                // code is refused whole: the model must not claim what the
                // card never got.
                if real && let Some(old) = &s.written {
                    let reqs = image::build_over(&s.profile, &s.file.desk, Some(old)).diff(old);
                    if reqs.iter().any(|r| !crate::transport::write_verified(&s.profile, r)) {
                        s.file.desk = before;
                        return Err(DaemonError::Unverified(op.describe()));
                    }
                }
                // A source chosen again answers the note that one was dropped.
                if matches!(op, ops::Op::TalkbackSource { .. }) {
                    s.talkback_dropped = None;
                }
                if !op.is_momentary() {
                    s.history.record_gesture(op.describe(), op.gesture(), before.clone(), s.file.desk.clone());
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
                    .map(|n| PresetInfo { name: n.to_string(), builtin: true, holds: vec![] })
                    .collect();
                v.extend(self.cfg.store.presets(p.model()).into_iter().map(|x| PresetInfo {
                    holds: x.holds().into_iter().map(str::to_string).collect(),
                    name: x.name,
                    builtin: false,
                }));
                Ok(Reply::Presets(v))
            }
            Req::PresetLoad { device, name, confirmed, unmute } => {
                let inst = self.writable(&device)?;
                let s = self.sessions.get_mut(&inst).unwrap();
                let preset =
                    find_preset(&self.cfg.store, &s.profile, &name).ok_or_else(|| DaemonError::Other(format!("no preset {name}")))?;
                if !confirmed && let Some(preset::Confirm::Bypass(output)) = preset.needs_confirm(&s.profile, &s.file.desk) {
                    return Err(DaemonError::Op(ops::OpError::NeedsConfirm { output, lowers_master_to: None }));
                }
                if unmute.is_none() && preset.unmutes(&s.file.desk) {
                    return Err(DaemonError::PresetUnmutes(name));
                }
                let before = s.file.desk.clone();
                s.file.desk = preset.apply_to(&s.profile, &before, unmute.unwrap_or(false));
                s.file.preset = Some(name.clone());
                s.preset = Some(preset);
                // A load that changes nothing (Revert with no changes) must
                // not take the redo branch away.
                if s.file.desk != before {
                    s.history.record(format!("Load preset {name}"), before.clone(), s.file.desk.clone());
                }
                self.commit(&inst, &before);
                self.broadcast();
                Ok(Reply::Done)
            }
            Req::PresetSave { device, name } => {
                let inst = self.pick(&device)?;
                let name = name.trim().to_string();
                if preset::BUILTIN.contains(&name.as_str()) {
                    return Err(DaemonError::Other(format!("{name} is built in; save under another name")));
                }
                let s = self.sessions.get_mut(&inst).unwrap();
                let preset = Preset::capture(&s.profile, &s.file.desk, &name);
                if preset.name.is_empty() {
                    return Err(DaemonError::Other("a preset needs a name".into()));
                }
                self.cfg.store.save_preset(&preset).map_err(|e| DaemonError::Other(e.to_string()))?;
                s.file.preset = Some(preset.name.clone());
                s.preset = Some(preset);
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
                    s.preset = None;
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
                crate::desk::ops::clean_names(&mut desk).map_err(|e| DaemonError::Other(e.to_string()))?;
                crate::desk::ops::check_first_run(&s.profile, &mut desk).map_err(|e| DaemonError::Other(e.to_string()))?;
                // A repeated first run in the wait before the deferred full
                // write would set the bypass guard from a level not yet read.
                if s.panel_read_pending || s.write_when_ready {
                    return Err(DaemonError::Other("the interface is still being read: try again in a moment".into()));
                }
                // The monitor section stays as the card has it: the volume
                // where the knob is, Mute speakers or Quieter if pressed on
                // the panel (spec §8.8).
                desk.monitor = s.file.desk.monitor.clone();
                s.file.first_run_desk = Some(desk.clone());
                // Run again over a written card: a change like any other,
                // in the safe write order, with the monitor section kept
                // and an undo record (spec §6.2, §8.8).
                // Also before the card's first write (waiting for its ALSA
                // card): commit defers then, as for any change.
                if s.file.first_run_done {
                    let before = s.file.desk.clone();
                    desk.monitor = before.monitor.clone();
                    desk.guard_bypass_all(&s.profile, &before);
                    s.file.desk = desk;
                    s.history.record("First run".into(), before.clone(), s.file.desk.clone());
                    self.commit(&inst, &before);
                    self.broadcast();
                    return Ok(Reply::Done);
                }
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
                if let Some(c) = &s.cmd {
                    let _ = c.send(Cmd::ReadOutside);
                }
                Ok(Reply::Done)
            }
            // Answered in the loop, with the outcome (restart_pipewire).
            Req::RestartPipeWire => Err(DaemonError::Other("RestartPipeWire is answered in the loop".into())),
            Req::Reset { device } => {
                let inst = self.writable(&device)?;
                let s = self.sessions.get_mut(&inst).unwrap();
                let before = s.file.desk.clone();
                let mut d = s.file.first_run_desk.clone().unwrap_or_else(|| Desk::factory(&s.profile));
                d.reconcile(&s.profile);
                // Reset clears mixes, outputs and names; the monitor section
                // (volume, Mute speakers, Quieter, headphone mute) stays as
                // the user left it, so nothing gets louder (spec §8.5).
                d.monitor = before.monitor.clone();
                d.guard_bypass_all(&s.profile, &before);
                s.file.desk = d;
                s.file.preset = None;
                s.preset = None;
                s.history.record("Reset".into(), before.clone(), s.file.desk.clone());
                self.commit(&inst, &before);
                self.broadcast();
                Ok(Reply::Done)
            }
            Req::PresetExport { device, name } => {
                let inst = self.pick(&device)?;
                let s = &self.sessions[&inst];
                let preset =
                    find_preset(&self.cfg.store, &s.profile, &name).ok_or_else(|| DaemonError::Other(format!("no preset {name}")))?;
                toml::to_string_pretty(&preset).map(Reply::Text).map_err(|e| DaemonError::Other(e.to_string()))
            }
            Req::PresetImport { device, toml } => {
                let inst = self.pick(&device)?;
                let s = &self.sessions[&inst];
                // Read as the presets folder reads it: a file that loads
                // from there imports too.
                let mut preset = Preset::parse(&toml).map_err(DaemonError::Other)?;
                if preset.model != s.profile.model() {
                    return Err(DaemonError::Other(format!("this preset is for {}", preset.model)));
                }
                preset.name = preset.name.trim().to_string();
                if preset.name.is_empty() || preset::BUILTIN.contains(&preset.name.as_str()) {
                    return Err(DaemonError::Other(format!("a preset cannot be called {:?}", preset.name)));
                }
                self.cfg.store.save_preset(&preset).map_err(|e| DaemonError::Other(e.to_string()))?;
                self.broadcast();
                Ok(Reply::Done)
            }
            Req::FirmwareCheck { .. } => Ok(Reply::Done),
            Req::FirmwareUpdate { device, version, file, untested } => self.firmware_update(&device, version, file, untested),
            Req::FirmwareRevert { device } => self.firmware_start(&device, ipc::FirmwareTask::Revert, None, None),
            Req::FirmwareRestart { device } => self.firmware_start(&device, ipc::FirmwareTask::Restart, None, None),
            Req::FirmwareDismiss => {
                if self.fw.job.as_ref().is_some_and(|j| !j.status.running) {
                    self.fw.job = None;
                    self.broadcast();
                }
                Ok(Reply::Done)
            }
            Req::Quit => Ok(Reply::Done),
        }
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

fn device_status(s: &Session, graph: Option<&crate::pwnodes::Graph>, pipewire: bool, firmware_update: ipc::FirmwareStatus) -> DeviceStatus {
    let preset_changed = s.preset.as_ref().is_some_and(|x| x.differs(&s.profile, &s.file.desk));
    DeviceStatus {
        id: s.id.clone(),
        model: s.profile.model().into(),
        name: s.profile.file.device.name.clone(),
        firmware: profile::firmware_from_bcd(s.info.bcd),
        state: if s.write_when_ready && s.state == CardState::Ok && s.opened.elapsed() > WAIT_SHOWN {
            CardState::ReadOnly { reason: "waiting for the kernel's sound card".into() }
        } else {
            s.state.clone()
        },
        desk: s.file.desk.clone(),
        first_run_done: s.file.first_run_done,
        preset: s.file.preset.clone(),
        preset_changed,
        undo: s.history.can_undo().map(str::to_string),
        redo: s.history.can_redo().map(str::to_string),
        changed_outside: s.changed_outside.clone(),
        unverified_skipped: s.unapplied.len(),
        clock: clock_status(&s.profile, &s.clock, s.file.desk.clock),
        talkback_dropped: s.talkback_dropped.clone(),
        broken_state: s.broken_state.clone(),
        pipewire: pipewire.then(|| pipewire_status(s, graph)),
        serial: s.info.serial.clone().filter(|x| !x.is_empty()),
        standing: s.standing.clone(),
        firmware_update,
    }
}

fn track_unapplied(set: &mut BTreeSet<(u8, u8, u8)>, p: &Profile, reqs: &[crate::protocol::Request], real: bool) {
    for r in reqs {
        if real && !crate::transport::write_verified(p, r) {
            set.insert((r.unit, r.cs, r.cn));
        } else {
            set.remove(&(r.unit, r.cs, r.cn));
        }
    }
}

fn pipewire_status(s: &Session, graph: Option<&crate::pwnodes::Graph>) -> ipc::PipeWireStatus {
    let nodes = crate::pwnodes::nodes(&s.profile, &s.file.desk)
        .into_iter()
        .map(|n| {
            let seen = graph.and_then(|g| g.nodes.get(&n.name));
            ipc::PipeWireNode {
                running: seen.map(|x| x.description.clone()),
                apps: seen.map(|x| x.apps.clone()).unwrap_or_default(),
                name: n.name,
                wanted: n.description,
            }
        })
        .collect();
    ipc::PipeWireStatus { profile: graph.and_then(|g| g.profile.clone()), config_current: s.names_written, nodes }
}

/// Write the node config if the names in it are not the model's. Returns
/// whether the file on disk is now current.
fn write_names(p: &Profile, d: &Desk) -> bool {
    let (Some(path), Some(text)) = (crate::pwnodes::config_path(), crate::pwnodes::render(p, &crate::pwnodes::nodes(p, d))) else {
        return false;
    };
    if std::fs::read_to_string(&path).is_ok_and(|t| t == text) {
        return true;
    }
    let tmp = path.with_extension("conf.tmp");
    let r = path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|_| std::fs::write(&tmp, &text))
        .and_then(|_| std::fs::rename(&tmp, &path));
    match r {
        Ok(()) => {
            tracing::info!("wrote {}", path.display());
            true
        }
        Err(e) => {
            tracing::warn!("writing {}: {e}", path.display());
            false
        }
    }
}

/// The clock selector register and its two values.
fn selector(p: &Profile) -> Option<((u8, u8, u8), u8, u8)> {
    let c = p.file.clock.as_ref()?;
    let r = p.reg(&c.selector)?;
    Some(((r.unit, r.cs, r.cn), c.internal, c.optical))
}

/// The optical mode resets the receiver: it is written only with the
/// selector on Internal (protocol §6), so Internal goes just ahead of it.
/// The clock rule selects Optical again once the input is valid.
fn guard_optical(p: &Profile, clock: &mut ClockSeen, reqs: &mut Vec<Request>) {
    let Some((sel, internal, _)) = selector(p) else { return };
    let Some(o) = p.file.optical.as_ref().and_then(|o| p.reg(&o.reg)) else { return };
    let Some(at) = reqs.iter().position(|r| (r.unit, r.cs, r.cn) == (o.unit, o.cs, o.cn)) else { return };
    // The same mode written again changes nothing on the card.
    let mode = reqs[at].data.first().copied();
    if mode.is_some() && mode == clock.optical_mode {
        return;
    }
    clock.optical_mode = mode;
    // The receiver resets: what was read of the input is stale. The rule
    // selects Optical again only on a fresh read of a valid input.
    if let Some(id) = p.file.clock_sources.get(1).and_then(|s| s.id.get()) {
        clock.valid.insert(id, false);
    }
    if clock.pin != Some(internal) {
        reqs.insert(at, Request::set(sel.0, sel.1, sel.2, vec![internal]));
        clock.pin = Some(internal);
    }
}

/// The interface's rate, as the internal clock source reads it.
fn interface_rate(p: &Profile, c: &ClockSeen) -> Option<u32> {
    c.rate.get(&p.file.clock_sources.first()?.id.get()?).copied()
}

/// The optical clock source: valid, and its rate.
fn optical_seen(p: &Profile, c: &ClockSeen) -> (bool, u32) {
    let Some(id) = p.file.clock_sources.get(1).and_then(|s| s.id.get()) else { return (false, 0) };
    (c.valid.get(&id).copied().unwrap_or(false), c.rate.get(&id).copied().unwrap_or(0))
}

/// The digital inputs the optical mode and the rate leave (protocol §6):
/// two in S/PDIF, eight in ADAT, four in ADAT above 48 kHz.
pub fn digital_inputs(optical: crate::desk::Optical, rate: Option<u32>) -> usize {
    match (optical, rate) {
        (crate::desk::Optical::Spdif, _) => 2,
        (_, Some(r)) if r > 48000 => 4,
        _ => 8,
    }
}

/// The talkback source, if it is a digital input that is gone.
fn talkback_lost(p: &Profile, d: &Desk, rate: Option<u32>) -> Option<String> {
    let k = d.monitor.talkback_source.as_ref()?;
    let slot = p.file.inputs.iter().filter(|i| i.kind == profile::InputKind::Digital).position(|i| &i.key == k)?;
    (slot >= digital_inputs(d.optical, rate)).then(|| k.clone())
}

/// The clock as shown (spec §6.6): the selector names what may drive the
/// clock; Optical drives it only while its input is valid.
fn clock_status(p: &Profile, c: &ClockSeen, preferred: crate::desk::Clock) -> Option<ClockStatus> {
    use crate::desk::Clock;
    use crate::ipc::ClockMessage;
    let def = p.file.clock.as_ref()?;
    let id = |k: usize| p.file.clock_sources.get(k).and_then(|s| s.id.get());
    let (internal, optical) = (id(0)?, id(1)?);
    let rate = *c.rate.get(&internal)?;
    let optical_valid = c.valid.get(&optical).copied().unwrap_or(false);
    let optical_rate = c.rate.get(&optical).copied().unwrap_or(0);
    let in_use = if c.pin == Some(def.optical) && optical_valid { Clock::Optical } else { Clock::Internal };
    let message = match preferred {
        Clock::Internal => None,
        Clock::Optical if !optical_valid => Some(ClockMessage::Invalid),
        Clock::Optical if optical_rate.abs_diff(rate) >= 100 => Some(ClockMessage::Mismatch { optical: optical_rate, interface: rate }),
        Clock::Optical => None,
    };
    Some(ClockStatus { in_use, rate, optical_valid, optical_rate, message })
}

fn take_clock(c: &mut ClockSeen, readings: &[Reading]) {
    for r in readings {
        match *r {
            Reading::ClockSource(pin) => c.pin = Some(pin),
            Reading::OpticalMode(m) => c.optical_mode = Some(m),
            Reading::SourceRate { unit, hz } => {
                c.rate.insert(unit, hz);
            }
            Reading::SourceValid { unit, ok } => {
                c.valid.insert(unit, ok);
            }
            _ => {}
        }
    }
}

/// Keep every clip seen lit: `seen` grows to the frame's length.
fn latch(seen: &mut Vec<bool>, frame: &mut [bool]) {
    seen.resize(seen.len().max(frame.len()), false);
    for (s, f) in seen.iter_mut().zip(frame.iter_mut()) {
        *s |= *f;
        *f = *s;
    }
}

/// What a panel flag means for the model, as text for the window.
fn panel_change(d: &mut Desk, f: Flag) -> String {
    match (f.unit, f.cs, f.index) {
        (0x36, 0x12, _) => {
            d.monitor.knob_last = Some("speakers".into());
            d.monitor.level_origin = Origin::Knob;
            "speakers volume".into()
        }
        (0x0a, 2, 4) => {
            // The card does not report the new value (spec §6.3).
            d.monitor.knob_last = Some("phones".into());
            d.monitor.phones_origin = Origin::Knob;
            "headphones volume".into()
        }
        (0x0a, 1, 4) => "headphones mute".into(),
        (0x36, 4, _) => "mute speakers".into(),
        (0x36, 5, _) => "quieter".into(),
        (0x36, 0x0c, _) => "second speakers".into(),
        (0x36, 0, _) | (0x36, 1, _) => "listen mode".into(),
        (0x36, 7, _) | (0x36, 8, _) => "talkback".into(),
        (u, c, i) => format!("unit 0x{u:02x} control 0x{c:02x} #{i}"),
    }
}

/// Take values read from the card into the model.
fn adopt(p: &Profile, d: &mut Desk, readings: &[Reading], outside: bool) {
    let mut polarity = None;
    let mut mono = None;
    let mut mode = None;
    // A mix's master is one value for both channels: the quieter one wins.
    let mut masters: Vec<Option<f32>> = vec![None; d.mixes.len()];
    for r in readings {
        match *r {
            Reading::MonitorLevel(db) => {
                // Read back truthfully (protocol §4): what the card plays.
                d.monitor.level = db;
                d.monitor.level_origin = Origin::Hardware;
            }
            Reading::DimDepth(db) => d.monitor.dim_depth = db,
            Reading::AltTrim(db) => d.monitor.alt_trim = db,
            Reading::Cut(b) => d.monitor.cut = b,
            // While Talk is on, Quieter reads on whatever the user set.
            Reading::Dim(b) if !talk_on(&d.monitor, readings) => d.monitor.dim = b,
            Reading::Alt(b) => d.monitor.alt = b,
            Reading::Mono(b) => mono = Some(b),
            Reading::MonoMode(m) => mode = Some(m),
            Reading::Talkback(b) => d.monitor.talkback = b,
            Reading::CueSolo(v) => {
                d.monitor.solo = p
                    .file
                    .buses
                    .iter()
                    .filter(|b| b.kind == profile::BusKind::Cue)
                    .nth(usize::from(v).wrapping_sub(1))
                    .map(|b| b.key.clone())
            }
            Reading::Polarity(b) => polarity = Some(b),
            Reading::PhonesMute(b) => d.monitor.phones_mute = b,
            Reading::BusMaster { cn, db } if outside => {
                if let Some(k) = p.file.buses.iter().position(|b| b.master.as_ref().is_some_and(|m| m.audible && m.cn.contains(&cn))) {
                    let db = db.clamp(crate::desk::OFF_DB, 0.0);
                    let m = masters[k].map_or(db, |x: f32| x.min(db));
                    masters[k] = Some(m);
                    d.mixes[k].master = m;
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
    if polarity.is_some() || mono.is_some() || mode.is_some() {
        let (p0, m0, mode0) = d.monitor.listen.registers();
        d.monitor.listen = Listen::from_registers(polarity.unwrap_or(p0), mono.unwrap_or(m0), mode.unwrap_or(mode0));
    }
}

/// Run the daemon in this process until it is told to quit.
pub fn main() -> Result<()> {
    let (lock, cfg, bus): (_, _, Box<dyn Bus>) = if crate::runtime::simulated() {
        let card = crate::sim::SimCard::new();
        for (ch, db) in [(0, -18.0), (1, -40.0), (10, -12.0), (11, -14.0), (12, -20.0), (13, -22.0)] {
            card.set_input_level(ch, db);
        }
        let store = Store::new(std::env::temp_dir().join(format!("audient-desk-sim-{}", rustix::process::getuid().as_raw())));
        (
            None,
            Config { socket: crate::runtime::socket_path(), store, neighbours: false, firmware_index: firmware::index_source() },
            Box::new(bus::SimBus::with(card)),
        )
    } else {
        let lock =
            crate::runtime::Lock::try_acquire()?.ok_or_else(|| anyhow::anyhow!("another audient-desk daemon or lab run is active"))?;
        (
            Some(lock),
            Config {
                socket: crate::runtime::socket_path(),
                store: Store::default_location(),
                neighbours: true,
                firmware_index: firmware::index_source(),
            },
            Box::new(bus::UsbBus),
        )
    };
    let socket = cfg.socket.clone();
    let h = spawn(cfg, bus)?;
    if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some() {
        std::thread::Builder::new().name("audient-tray".into()).spawn(move || crate::tray::run(socket))?;
    }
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
    // A test starts no driver: the test binary is not one.
    if cfg!(test) {
        return Err(ipc::ClientError::NotRunning);
    }
    // With the unit installed, systemd runs the driver: one stopped on
    // purpose stays stopped (spec §5.1).
    if !crate::runtime::simulated() && crate::ui::driver::unit().installed {
        return Err(ipc::ClientError::NotRunning);
    }
    let exe = std::env::current_exe()?;
    // Its own process group, so Ctrl-C in `watch` does not take it down,
    // and a log next to the socket, since no journal collects it.
    let log = std::fs::OpenOptions::new().create(true).append(true).open(crate::runtime::runtime_dir().join("audient-desk.log"))?;
    std::process::Command::new(exe)
        .arg("daemon")
        .stdin(std::process::Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        .process_group(0)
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

/// Take Mute speakers and Quieter from readings where they show on and the
/// model has them off, and the headphone mute from a reading its panel flag
/// asked for (a periodic one would undo every unmute in the window);
/// returns whether anything changed.
fn take_presses(m: &mut crate::desk::MonitorState, readings: &[Reading], flags: &[Flag]) -> bool {
    let phones_flag = flags.iter().any(|f| f.unit == 0x0a && f.cs == 1);
    let mut changed = false;
    for r in readings {
        match r {
            Reading::PhonesMute(true) if phones_flag && !m.phones_mute => {
                m.phones_mute = true;
                changed = true;
            }
            Reading::Cut(true) if !m.cut => {
                m.cut = true;
                changed = true;
            }
            // Talk turns Quieter on by itself (protocol §9).
            Reading::Dim(true) if !m.dim && !talk_on(m, readings) => {
                m.dim = true;
                changed = true;
            }
            _ => {}
        }
    }
    changed
}

/// Talk is on, by these readings or else by the model.
fn talk_on(m: &crate::desk::MonitorState, readings: &[Reading]) -> bool {
    readings.iter().rev().find_map(|r| if let Reading::Talkback(b) = r { Some(*b) } else { None }).unwrap_or(m.talkback)
}

/// The registers a batch of writes sets.
/// Send a batch to the card's worker, or queue it behind held writes.
fn dispatch(s: &mut Session, inst: &str, reqs: Vec<crate::protocol::Request>) {
    if let Some((_, _, h)) = &mut s.held {
        h.push(reqs);
        return;
    }
    let Some(c) = &s.cmd else { return };
    let regs = registers(&reqs);
    if c.send(Cmd::Write(reqs)).is_ok() {
        s.writes_pending += 1;
        s.inflight.push_back(regs);
    } else {
        tracing::error!("{inst}: the USB worker is gone");
        s.cmd = None;
        s.state = CardState::ReadOnly { reason: "the USB worker stopped; replug the interface".into() };
    }
}

/// Send the writes held for the node mute, in order.
fn release_held(s: &mut Session, inst: &str) {
    if let Some((_, _, batches)) = s.held.take() {
        for reqs in batches {
            dispatch(s, inst, reqs);
        }
    }
}

fn registers(reqs: &[crate::protocol::Request]) -> BTreeSet<(u8, u8)> {
    reqs.iter().map(|r| (r.unit, r.cs)).collect()
}

#[cfg(test)]
mod tests;
