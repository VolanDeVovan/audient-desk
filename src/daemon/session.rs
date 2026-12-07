//! One card as the daemon holds it: its model, what has been written to it
//! and what is on its way.
//!
//! Three rules decide what a reading does to the model (spec §6.3). A
//! reading taken while a write is queued or held is stale: it is not
//! adopted, and the registers behind its flags are read again once the
//! writes are out. Quieter wins: a mute or a lower volume it shows is taken
//! and written at once, ahead of the queue. And nothing is written before
//! the read at connect is in and the kernel's ALSA card is there (`Start`),
//! because the full write would lift a mute the read is about to keep.

use std::collections::{BTreeSet, VecDeque};
use std::sync::Arc;
use std::sync::mpsc::{Sender, channel};
use std::time::{Duration, Instant};

use rustix::io::Errno;

use super::adopt::{adopt, latch, panel_change, take_presses};
use super::clock::{ClockSeen, clock_status, guard_optical, interface_rate, optical_seen, selector, take_clock, talkback_lost};
use super::hub::Msg;
use super::status::reason;
use super::{neighbours, pipewire};
use crate::desk::history::History;
use crate::desk::image::{self, Image};
use crate::desk::preset;
use crate::desk::preset::Preset;
use crate::desk::{Desk, Origin};
use crate::device::access::{self, Standing};
use crate::device::{Cmd, Control, Flag, Meters, Reading, Report, Worker, control_of, phones_mute_flag};
use crate::ipc::CardState;
use crate::profile::{Profile, Refusal};
use crate::protocol::Request;
use crate::store::{DeviceFile, SCHEMA, Store};
use crate::transport::usb::CardInfo;
use crate::transport::{Link, Policy};

/// How long a deferred write may wait before the wait is shown.
pub(super) const WAIT_SHOWN: Duration = Duration::from_secs(5);
/// Twelve reads; short enough that a lost power is put right before anyone
/// notices.
pub(super) const POWER_CHECK: Duration = Duration::from_secs(2);

pub(super) struct Session {
    /// This plug-in of the card on the bus: reports of a worker for an
    /// earlier one are not this session's.
    pub(super) inst: String,
    pub(super) profile: Arc<Profile>,
    pub(super) info: CardInfo,
    pub(super) standing: Standing,
    pub(super) policy: Policy,
    pub(super) state: CardState,
    /// The way to the worker; `None` once the card is gone or has stopped
    /// answering, while the worker's thread is kept to be waited for.
    pub(super) cmd: Option<Sender<Cmd>>,
    pub(super) worker: Option<std::thread::JoinHandle<()>>,

    pub(super) file: DeviceFile,
    pub(super) history: History,
    /// The loaded or saved preset, for the "changed" mark without reading
    /// preset files on every broadcast.
    pub(super) preset: Option<Preset>,
    /// Where an unreadable state file was moved (spec §5.5).
    pub(super) broken_state: Option<String>,

    pub(super) start: Start,

    pub(super) sync: Sync,
    pub(super) clock: ClockSeen,
    /// The talkback source a mode or rate change took away (spec §6.6).
    pub(super) talkback_dropped: Option<String>,
    pub(super) clips: Clips,
    pub(super) alsa: AlsaWatch,
    /// The PipeWire node config holds the model's names.
    pub(super) names_written: bool,
    pub(super) changed_outside: Option<String>,
    pub(super) last_power_check: Instant,
    pub(super) last_neighbours: Instant,
}

/// Where a session stands between the connect and the first write of the
/// model to the card. Until `Live`, no change is written.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Start {
    /// The first run is not done: the card keeps what it has (spec §6.2).
    BeforeFirstRun {
        /// The panel registers read at connect have not come in: a first
        /// run now would write over a Mute speakers it has not seen.
        reading: bool,
    },
    /// The first run is done and the read at connect is out: what it
    /// shows on was set while another program had the card, and is kept.
    Handover(Wait),
    /// That read is in; the full write waits for the kernel's ALSA card
    /// (spec §6.4).
    AwaitingAlsa(Wait),
    /// Nothing is waited for: the model was written, or this card is not
    /// written to at all.
    Live,
}

/// How long the full write has been put off.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) struct Wait {
    pub(super) since: Instant,
    /// The long wait has been announced.
    shown: bool,
}

impl Wait {
    pub(super) fn new() -> Wait {
        Wait { since: Instant::now(), shown: false }
    }
}

impl Start {
    /// The saved state waits to be written.
    pub(super) fn deferred(&self) -> Option<&Wait> {
        match self {
            Start::Handover(w) | Start::AwaitingAlsa(w) => Some(w),
            Start::BeforeFirstRun { .. } | Start::Live => None,
        }
    }

    /// It has waited long enough to be shown as waiting for the kernel's
    /// sound card.
    pub(super) fn waits_long(&self) -> bool {
        self.deferred().is_some_and(|w| w.since.elapsed() > WAIT_SHOWN)
    }

    /// A read at connect is out.
    pub(super) fn reading(&self) -> bool {
        matches!(self, Start::BeforeFirstRun { reading: true } | Start::Handover(_))
    }

    /// The read at connect will not come, or has come.
    fn read_done(&mut self) {
        match *self {
            Start::BeforeFirstRun { .. } => *self = Start::BeforeFirstRun { reading: false },
            Start::Handover(w) => *self = Start::AwaitingAlsa(w),
            Start::AwaitingAlsa(_) | Start::Live => {}
        }
    }
}

/// The model against the card: what the card holds of it, and what is on
/// its way there.
#[derive(Default)]
pub(super) struct Sync {
    /// What the card holds from our writes; `None` until the first write.
    pub(super) written: Option<Image>,
    /// Registers the model wants that the card has not received because
    /// their code is not verified on real hardware.
    pub(super) unapplied: BTreeSet<(u8, u8, u8)>,
    /// The registers of each write handed to the worker and not yet
    /// reported back. A reading that arrives meanwhile was taken before
    /// them and may show old values.
    pub(super) inflight: VecDeque<BTreeSet<(u8, u8)>>,
    /// Card writes held until PipeWire has muted the Mix recording node:
    /// a change to "Mics only" may raise the mix the loopback still
    /// carries, which the node must not record (spec §7).
    pub(super) held: Option<(Instant, u64, Vec<Vec<Request>>)>,
    /// Number of the last mute request a hold waits for: a late answer to
    /// an earlier one, whose hold timed out, releases nothing.
    pub(super) hold_gen: u64,
    /// A reading was dropped as stale: read again when the writes are out.
    /// The panel flags it held, whose registers are read only on a flag.
    pub(super) reread_due: Option<Vec<Flag>>,
    /// The recording node is unmuted once the routing written with it has
    /// reached the card, not before.
    pub(super) unmute_when_written: bool,
    /// The last power check found the power-on pattern and rewrote.
    pub(super) power_rewritten: bool,
}

/// Clip LEDs lit since the last clear, per input row and bus column.
#[derive(Default)]
pub(super) struct Clips {
    pub(super) inputs: Vec<bool>,
    pub(super) buses: Vec<bool>,
}

/// The watch on the kernel's ALSA controls, by which a change another
/// program makes is noticed.
pub(super) enum AlsaWatch {
    /// Scans that found the control device not there or not ours yet: on
    /// hot-plug the sysfs card precedes the device node and its ACL.
    Trying(u8),
    Watching,
    /// Said once, not tried again.
    Failed,
}

/// What a session needs of the daemon around it.
pub(super) struct Ctx<'a> {
    /// PipeWire, where the daemon manages its nodes.
    pub(super) pipewire: Option<&'a pipewire::PipeWire>,
    /// A real bus: unverified codes are not sent, the kernel's ALSA card
    /// matters.
    pub(super) real: bool,
    pub(super) neighbours: bool,
    pub(super) hub: &'a Sender<Msg>,
}

/// What the hub is to do after a session has taken something in.
#[derive(Default)]
pub(super) struct Effects {
    /// The state is to be saved.
    pub(super) dirty: bool,
    /// Subscribers are to get the status.
    pub(super) broadcast: bool,
    /// A control on the panel was used.
    pub(super) panel: Option<Control>,
    /// A meter frame for the clients that asked for meters.
    pub(super) meters: Option<Meters>,
}

impl Session {
    /// The card as found on the bus, with its saved state; nothing has
    /// been sent to it.
    pub(super) fn new(info: &CardInfo, p: Arc<Profile>, store: &Store) -> Session {
        let (standing, policy) = access::decide(&p, info);
        let loaded = store.load_device(&p);
        let broken_state = loaded.broken.as_ref().map(|b| {
            tracing::warn!("the saved state was unreadable and is kept as {}", b.display());
            b.display().to_string()
        });
        let mut file = loaded.value.unwrap_or_else(|| DeviceFile {
            schema: SCHEMA,
            model: p.model().into(),
            first_run_done: false,
            preset: None,
            desk: Desk::factory(&p),
            first_run_desk: None,
        });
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
        let state = if policy == Policy::Full { CardState::Ok } else { CardState::ReadOnly { reason: reason(&standing) } };
        let first_run_done = file.first_run_done;
        Session {
            inst: info.instance(),
            preset: file.preset.as_ref().and_then(|n| find_preset(store, &p, n)),
            profile: p,
            info: info.clone(),
            standing,
            policy,
            state,
            cmd: None,
            worker: None,
            file,
            history: History::default(),
            broken_state,
            start: if first_run_done { Start::Live } else { Start::BeforeFirstRun { reading: false } },
            sync: Sync::default(),
            clock: ClockSeen::default(),
            talkback_dropped: None,
            clips: Clips::default(),
            alsa: AlsaWatch::Trying(0),
            names_written: false,
            changed_outside: None,
            last_power_check: Instant::now(),
            last_neighbours: Instant::now(),
        }
    }

    /// The panel registers have been read: a first run may go ahead.
    fn panel_read_in(&mut self) {
        if let Start::BeforeFirstRun { reading } = &mut self.start {
            *reading = false;
        }
    }

    /// The first run is done: the model may be written.
    pub(super) fn first_run_done(&mut self) {
        self.file.first_run_done = true;
        self.start = Start::Live;
    }

    /// Start the worker on the opened card and send the reads a connect
    /// begins with.
    pub(super) fn start(&mut self, link: Link, hub: Sender<Msg>) {
        let inst = self.inst.clone();
        let (cmd, worker) = Worker::spawn(link, move |r| {
            let _ = hub.send(Msg::Report(inst.clone(), r));
        });
        // Before the first run nothing of ours is on the card: what Mute
        // speakers, Quieter and the rest read is the panel's or the last
        // program's, which the first run keeps (spec §8.8).
        if self.policy == Policy::Full && !self.file.first_run_done {
            self.start = Start::BeforeFirstRun { reading: true };
        }
        // After it, the state is written again (spec §6.2), but a mute set on the
        // panel or by another program meanwhile is kept: quieter wins. Only
        // what reads on is taken, since the read of these registers is not
        // known to be truthful.
        if self.policy == Policy::Full && self.file.first_run_done {
            let _ = cmd.send(Cmd::ReadHandover);
            self.start = Start::Handover(Wait::new());
        }
        self.cmd = Some(cmd);
        self.worker = Some(worker);
    }

    /// Per scan: the deferred first write, the ALSA watch, the power check.
    pub(super) fn housekeep(&mut self, ctx: &Ctx) -> bool {
        let alsa = if ctx.real { neighbours::alsa_card(&self.info) } else { Some(0) };
        if ctx.neighbours
            && ctx.real
            && let AlsaWatch::Trying(tries) = self.alsa
            && let Some(card) = alsa
        {
            let (tx, rx) = channel::<String>();
            // A device node not there or not ours yet is tried for a few
            // scans; any other failure is said once, not retried each scan.
            match neighbours::watch_alsa(card, tx) {
                Err(e) if [Errno::NOENT, Errno::ACCESS].map(|x| x.raw_os_error()).contains(&e.errno()) && tries < 5 => {
                    self.alsa = AlsaWatch::Trying(tries + 1);
                }
                Err(e) => {
                    self.alsa = AlsaWatch::Failed;
                    tracing::warn!("watching the ALSA controls: {e}; changes by other programs go unnoticed");
                }
                Ok(_) => {
                    self.alsa = AlsaWatch::Watching;
                    let hub = ctx.hub.clone();
                    let inst = self.inst.clone();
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
        if let Start::Handover(w) | Start::AwaitingAlsa(w) = &mut self.start
            && !w.shown
            && w.since.elapsed() > WAIT_SHOWN
        {
            w.shown = true;
            shown = true;
        }
        // Not before the read at connect is in: the write would lift a
        // mute it is about to keep.
        if matches!(self.start, Start::AwaitingAlsa(_)) && alsa.is_some() {
            self.start = Start::Live;
            self.write_full(ctx);
            return true;
        }
        if self.policy == Policy::Full && self.sync.written.is_some() && self.last_power_check.elapsed() >= POWER_CHECK {
            self.last_power_check = Instant::now();
            if let Some(c) = &self.cmd {
                let _ = c.send(Cmd::CheckPower);
            }
        }
        shown
    }

    pub(super) fn write_full(&mut self, ctx: &Ctx) {
        let neighbours = ctx.neighbours && ctx.real;
        // The card keeps its factory state until the first run (spec §6.2).
        if matches!(self.start, Start::BeforeFirstRun { .. }) {
            return;
        }
        if self.cmd.is_none() {
            return;
        }
        if let Some(k) = talkback_lost(&self.profile, &self.file.desk, interface_rate(&self.profile, &self.clock)) {
            self.file.desk.monitor.talkback_source = None;
            self.talkback_dropped = Some(k);
        }
        let img = image::build_over(&self.profile, &self.file.desk, self.sync.written.as_ref());
        let mut reqs = img.full();
        guard_optical(&self.profile, &mut self.clock, &mut reqs);
        self.track_unapplied(&reqs, ctx.real);
        self.dispatch(reqs);
        self.sync.written = Some(img);
        if neighbours && let Some(pw) = ctx.pipewire {
            if self.file.desk.loopback.is_none() {
                pw.mute_mix_recording(true);
            } else {
                self.sync.unmute_when_written = true;
            }
            self.names_written = write_names(&self.profile, &self.file.desk);
        }
        self.clock_rule();
    }

    /// The clock rule (spec §6.6): Optical is selected only while the
    /// optical input is valid at the interface's rate, otherwise Internal.
    /// A write to Internal goes ahead of what is held back.
    fn clock_rule(&mut self) {
        if self.sync.written.is_none() || self.start.deferred().is_some() {
            return;
        }
        let p = self.profile.clone();
        let Some((sel, internal, optical)) = selector(&p) else { return };
        let Some(rate) = interface_rate(&p, &self.clock) else { return };
        let Some(pin) = self.clock.pin else { return };
        let (valid, orate) = optical_seen(&p, &self.clock);
        let want =
            if self.file.desk.clock == crate::desk::Clock::Optical && valid && orate.abs_diff(rate) < 100 { optical } else { internal };
        if pin == want {
            return;
        }
        tracing::info!("clock selector to {}", if want == optical { "Optical" } else { "Internal" });
        self.clock.pin = Some(want);
        let req = Request::set(sel.0, sel.1, sel.2, vec![want]);
        match (&self.cmd, want == internal) {
            (Some(c), true) => {
                if c.send(Cmd::Write(vec![req.clone()])).is_ok() {
                    self.sync.inflight.push_back(registers(&[req]));
                }
            }
            _ => self.dispatch(vec![req]),
        }
    }

    /// Write what changed between `before` and the desk now.
    pub(super) fn commit(&mut self, before: &Desk, ctx: &Ctx, fx: &mut Effects) {
        let neighbours = ctx.neighbours && ctx.real;
        let p = self.profile.clone();
        fx.dirty = true;
        // Nothing reaches the card before the first run, nor before the
        // deferred full write that waits for the connect read and the
        // kernel's controls (spec §6.4).
        if self.start != Start::Live {
            return;
        }
        // A digital input the optical mode or the rate takes away cannot
        // stay the talkback source (spec §6.6).
        if let Some(k) = talkback_lost(&p, &self.file.desk, interface_rate(&p, &self.clock)) {
            self.file.desk.monitor.talkback_source = None;
            self.talkback_dropped = Some(k);
        }
        let d = &self.file.desk;
        let img = image::build_over(&p, d, self.sync.written.as_ref());
        let mut reqs = match &self.sync.written {
            Some(old) => img.diff(old),
            None => img.full(),
        };
        guard_optical(&p, &mut self.clock, &mut reqs);
        // A level set by the app is sent even when it equals the model's
        // value: after a knob turn the model's value is not the card's.
        let (m, b) = (&d.monitor, &before.monitor);
        if (m.level, m.level_origin) != (b.level, b.level_origin) && m.level_origin == Origin::App {
            reqs.extend(image::monitor_level(&p, d.monitor.level));
        }
        if (m.phones, m.phones_origin) != (b.phones, b.phones_origin) && m.phones_origin == Origin::App {
            reqs.extend(image::phones_level(&p, d.monitor.phones));
        }
        self.track_unapplied(&reqs, ctx.real);
        let to_mics_only = self.file.desk.loopback.is_none() && before.loopback.is_some();
        if neighbours
            && to_mics_only
            && let Some(pw) = ctx.pipewire
        {
            // The node is muted before the card hears this change.
            self.sync.unmute_when_written = false;
            // A new request: a hold still waiting waits for this one now.
            self.sync.hold_gen += 1;
            let n = self.sync.hold_gen;
            match &mut self.sync.held {
                Some((_, g, _)) => *g = n,
                None => self.sync.held = Some((Instant::now(), n, Vec::new())),
            }
            let (hub, inst) = (ctx.hub.clone(), self.inst.clone());
            pw.mute_then(Box::new(move || {
                let _ = hub.send(Msg::Muted(inst, n));
            }));
        }
        if !reqs.is_empty() {
            self.dispatch(reqs);
        }
        self.sync.written = Some(img);
        let d = &self.file.desk;
        if neighbours && let Some(pw) = ctx.pipewire {
            if !to_mics_only && d.loopback.is_some() && before.loopback.is_none() {
                if self.sync.inflight.is_empty() && self.sync.held.is_none() {
                    pw.mute_mix_recording(false);
                } else {
                    self.sync.unmute_when_written = true;
                }
            }
            // Renames reach the node config at once (spec §7).
            if pipewire::nodes::nodes(&p, d) != pipewire::nodes::nodes(&p, before) || !self.names_written {
                self.names_written = write_names(&p, d);
            }
        }
        fx.dirty = true;
        self.clock_rule();
    }

    /// Take a report of the card's worker; returns what the hub is to do
    /// about it.
    pub(super) fn on_report(&mut self, r: Report, ctx: &Ctx) -> Effects {
        let mut fx = Effects::default();
        self.report(r, ctx, &mut fx);
        fx
    }

    fn report(&mut self, r: Report, ctx: &Ctx, fx: &mut Effects) {
        match r {
            Report::Wrote { refused, .. } => self.on_wrote(refused, ctx),
            Report::Panel(flag) => {
                let control = control_of(&self.profile, flag);
                panel_change(&mut self.file.desk, control);
                fx.panel = Some(control);
                fx.dirty = true;
                fx.broadcast = true;
            }
            Report::Read { readings, flags } => self.on_read(readings, flags, ctx, fx),
            Report::Handover { readings, power_on } => self.on_handover(readings, power_on, ctx, fx),
            Report::Outside(readings) => self.on_outside(readings, ctx, fx),
            Report::Meters(mut m) => {
                // A meter read clears the card's clip bits (protocol §10): the
                // daemon keeps them lit until the user clears them.
                latch(&mut self.clips.inputs, &mut m.in_clip);
                latch(&mut self.clips.buses, &mut m.bus_clip);
                fx.meters = Some(m);
            }
            Report::PowerLoss(found) => self.on_power_loss(found, ctx),
            Report::PowerLossRead { readings, flags } => self.on_power_loss_read(readings, flags, ctx, fx),
            Report::Disconnected => {
                // Until the scan drops it, nothing may pretend to reach it.
                self.cmd = None;
                self.state = CardState::ReadOnly { reason: "the interface was disconnected".into() };
                fx.broadcast = true;
            }
            Report::Halted(why) => {
                tracing::error!("the interface stopped responding: {why}");
                self.state = CardState::Halted { why };
                self.cmd = None;
                self.start.read_done();
                fx.broadcast = true;
            }
        }
    }

    /// A panel re-read that met the power-on pattern: the rest may be
    /// the firmware's defaults, so only a press it shows (Mute speakers
    /// or Quieter on) is taken, and written whatever else is queued.
    fn on_power_loss_read(&mut self, readings: Vec<Reading>, flags: Vec<Flag>, ctx: &Ctx, fx: &mut Effects) {
        self.panel_read_in();
        // The kernel's mixer can make the pattern too: then the card
        // did not lose power and this is an ordinary reading.
        if self.changed_outside.is_some() {
            return self.on_read(readings, flags, ctx, fx);
        }
        let before = self.file.desk.clone();
        let pressed = take_presses(&self.profile, &mut self.file.desk.monitor, &readings, &flags);
        if self.sync.written.is_some() && !self.sync.power_rewritten {
            return self.on_power_loss(true, ctx);
        }
        if pressed {
            self.commit(&before, ctx, fx);
            fx.broadcast = true;
        }
    }

    /// A write is out.
    fn on_wrote(&mut self, refused: Vec<(Request, Refusal)>, ctx: &Ctx) {
        let mut regs = self.sync.inflight.pop_front().unwrap_or_default();
        // Held writes count as pending: the node stays muted until
        // the card has them too.
        if self.sync.inflight.is_empty()
            && self.sync.held.is_none()
            && std::mem::take(&mut self.sync.unmute_when_written)
            && self.file.desk.loopback.is_some()
            && let Some(pw) = ctx.pipewire
        {
            pw.mute_mix_recording(false);
        }
        // This write ran after any reading reported before it: a
        // flag waiting for a re-read whose register it set is
        // answered, by a value the model holds.
        // A refused write left the register as it was: its flag
        // still waits.
        for (r, _) in &refused {
            regs.remove(&(r.unit(), r.cs()));
        }
        if let Some(due) = self.sync.reread_due.as_mut() {
            due.retain(|f| !regs.contains(&(f.unit, f.cs)));
        }
        if self.sync.inflight.is_empty()
            && self.sync.held.is_none()
            && let Some(flags) = self.sync.reread_due.take()
            && let Some(c) = &self.cmd
        {
            let _ = c.send(Cmd::Reread);
            if !flags.is_empty() {
                let _ = c.send(Cmd::ReadPanel { flags });
            }
        }
        for (r, why) in refused {
            tracing::debug!("not sent {r:?}: {why:?}");
        }
    }

    /// A reading, periodic or asked for by panel flags.
    fn on_read(&mut self, readings: Vec<Reading>, flags: Vec<Flag>, ctx: &Ctx, fx: &mut Effects) {
        if readings.iter().any(|r| matches!(r, Reading::Cut(_))) {
            self.panel_read_in();
        }
        let clock_before = clock_status(&self.profile, &self.clock, self.file.desk.clock);
        take_clock(&mut self.clock, &readings);
        let clock_moved = clock_status(&self.profile, &self.clock, self.file.desk.clock) != clock_before;
        let before = self.file.desk.clone();
        // Taken before a write still queued: read again once the
        // writes are out, or a knob turn meanwhile would be lost.
        // Before the deferred full write, what reads may be the
        // power-on defaults (no pattern check before our first
        // write): it is read again after the write.
        if self.sync.inflight.is_empty() && self.sync.held.is_none() && self.start.deferred().is_none() {
            adopt(&self.profile, &mut self.file.desk, &readings, false);
        } else {
            // The panel flags behind this reading will not come
            // again: their registers are read once the writes are
            // out (spec §6.3).
            let due = self.sync.reread_due.get_or_insert_with(Vec::new);
            due.extend(flags.iter().copied());
            // The speaker level reads truthfully and no full write
            // carries it: unless a level write of ours is on its
            // way, it is what plays, and a step must start from it.
            let level = self.profile.reg_opt(&self.profile.file.monitor.level).map(|r| (r.unit, r.cs));
            if !self.sync.inflight.iter().any(|b| level.is_some_and(|k| b.contains(&k))) {
                let lv: Vec<Reading> = readings.iter().filter(|r| matches!(r, Reading::MonitorLevel(_))).cloned().collect();
                adopt(&self.profile, &mut self.file.desk, &lv, false);
            } else if flags.iter().any(|f| level == Some((f.unit, f.cs))) {
                // The knob turned before our level write went out,
                // which then wrote over it. Quieter wins: a turn
                // down is written back after it.
                let m = &mut self.file.desk.monitor;
                for r in &readings {
                    if let Reading::MonitorLevel(db) = *r
                        && db < m.level
                    {
                        m.level = db;
                        m.level_origin = Origin::App;
                    }
                }
                if self.file.desk != before {
                    self.commit(&before, ctx, fx);
                    fx.broadcast = true;
                    return;
                }
            }
            // Quieter wins: Mute speakers or Quieter seen on goes
            // into the model and onto the card now, whatever the
            // queued writes do to it. At worst a mute the window
            // has just lifted comes back, which is quiet and seen.
            if take_presses(&self.profile, &mut self.file.desk.monitor, &readings, &flags) {
                self.commit(&before, ctx, fx);
                fx.broadcast = true;
                return;
            }
        }
        if clock_moved {
            // A rate change can take the talkback source away too.
            if talkback_lost(&self.profile, &self.file.desk, interface_rate(&self.profile, &self.clock)).is_some() {
                self.commit(&before, ctx, fx);
            }
            self.clock_rule();
        }
        if self.file.desk == before {
            if clock_moved {
                fx.broadcast = true;
            }
        } else {
            // The card already holds what was read. Before the first
            // write there is no image, and reading must not make one:
            // it would arm the power check and its rewrite (spec §6.2).
            if self.sync.written.is_some() {
                self.sync.written = Some(image::build_over(&self.profile, &self.file.desk, self.sync.written.as_ref()));
            }
            fx.dirty = true;
            fx.broadcast = true;
        }
    }

    /// The read at connect after the first run.
    fn on_handover(&mut self, readings: Vec<Reading>, power_on: bool, ctx: &Ctx, fx: &mut Effects) {
        if let Start::Handover(w) = self.start {
            self.start = Start::AwaitingAlsa(w);
        }
        take_clock(&mut self.clock, &readings);
        let before = self.file.desk.clone();
        // What plays: a step must start from it (see Read).
        let level = self.profile.reg_opt(&self.profile.file.monitor.level).map(|r| (r.unit, r.cs));
        if !self.sync.inflight.iter().any(|b| level.is_some_and(|k| b.contains(&k))) {
            let lv: Vec<Reading> = readings.iter().filter(|r| matches!(r, Reading::MonitorLevel(_))).cloned().collect();
            adopt(&self.profile, &mut self.file.desk, &lv, false);
        }
        // The buttons read what the card applies (protocol §4): what
        // was switched while the daemon was away is taken, on and
        // off alike. After a power loss they read the firmware's
        // defaults, and what lasts only until switched off is off.
        if power_on {
            self.file.desk.monitor.forget_momentary();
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
            adopt(&self.profile, &mut self.file.desk, &buttons, false);
        }
        // Quieter wins: what reads on is kept on, the headphone
        // mute too, as a read its flag would ask for.
        let all: Vec<Flag> = phones_mute_flag(&self.profile).into_iter().collect();
        let mut changed = take_presses(&self.profile, &mut self.file.desk.monitor, &readings, &all);
        // A deeper Quieter or a lower trim of the second speakers
        // left by another program is kept: the deeper of the two.
        // Not from a card that lost power: those are the firmware's
        // defaults, not anybody's choice.
        let m = &mut self.file.desk.monitor;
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
        if changed || self.file.desk != before {
            if self.sync.written.is_some() {
                self.commit(&before, ctx, fx);
            } else {
                fx.dirty = true;
            }
            fx.broadcast = true;
        }
        // The write it held back goes now, not at the next scan.
        if self.housekeep(ctx) {
            fx.broadcast = true;
        }
    }

    /// The kernel's values, which the user accepted.
    fn on_outside(&mut self, readings: Vec<Reading>, ctx: &Ctx, fx: &mut Effects) {
        let before = self.file.desk.clone();
        adopt(&self.profile, &mut self.file.desk, &readings, true);
        self.changed_outside = None;
        // The card holds the kernel's values, not our last write:
        // forget those registers so the diff writes all of them,
        // Main's master back to 0 dB included (spec §7).
        let outside: Vec<_> = crate::device::outside_reads(&self.profile).into_iter().map(|(r, _)| (r.unit(), r.cs(), r.cn())).collect();
        if let Some(w) = &mut self.sync.written {
            w.regs.retain(|k, _| !outside.contains(&(k.unit, k.cs, k.cn)));
        }
        self.commit(&before, ctx, fx);
        fx.broadcast = true;
    }

    /// The power check: whether it found the power-on pattern.
    fn on_power_loss(&mut self, found: bool, ctx: &Ctx) {
        match found {
            // The pattern again right after our rewrite: the rewrite could
            // not clear it (registers it may not write), and writing again
            // every check would toggle Mute speakers forever.
            true if self.sync.power_rewritten => {}
            // The kernel's mixer set the masters (all at minimum looks like
            // a power-on): that is the Changed outside bar's business.
            true if self.changed_outside.is_some() => {}
            true if self.sync.written.is_some() => {
                self.sync.power_rewritten = true;
                tracing::info!("the interface lost power; writing the state again");
                // A power-on leaves the speakers and the headphones at
                // −128 dB (protocol §12); the next read corrects the speakers
                // if the knob has moved since.
                let m = &mut self.file.desk.monitor;
                m.phones = crate::desk::OFF_DB;
                m.phones_origin = Origin::Hardware;
                m.level = crate::desk::OFF_DB;
                m.level_origin = Origin::Hardware;
                m.forget_momentary();
                self.write_full(ctx);
            }
            false => self.sync.power_rewritten = false,
            true => {}
        }
    }

    fn track_unapplied(&mut self, reqs: &[Request], real: bool) {
        for r in reqs {
            if real && !self.profile.write_verified(r) {
                self.sync.unapplied.insert((r.unit(), r.cs(), r.cn()));
            } else {
                self.sync.unapplied.remove(&(r.unit(), r.cs(), r.cn()));
            }
        }
    }

    /// Send a batch to the card's worker, or queue it behind held writes.
    fn dispatch(&mut self, reqs: Vec<Request>) {
        if let Some((_, _, h)) = &mut self.sync.held {
            h.push(reqs);
            return;
        }
        let Some(c) = &self.cmd else { return };
        let regs = registers(&reqs);
        if c.send(Cmd::Write(reqs)).is_ok() {
            self.sync.inflight.push_back(regs);
        } else {
            tracing::error!("the USB worker is gone");
            self.cmd = None;
            self.state = CardState::ReadOnly { reason: "the USB worker stopped; replug the interface".into() };
        }
    }

    /// Send the writes held for the node mute, in order.
    pub(super) fn release_held(&mut self) {
        if let Some((_, _, batches)) = self.sync.held.take() {
            for reqs in batches {
                self.dispatch(reqs);
            }
        }
    }
}

/// The registers a batch of writes sets.
fn registers(reqs: &[Request]) -> BTreeSet<(u8, u8)> {
    reqs.iter().map(|r| (r.unit(), r.cs())).collect()
}

pub(super) fn write_names(p: &Profile, d: &Desk) -> bool {
    let (Some(path), Some(text)) = (pipewire::nodes::config_path(), pipewire::nodes::render(p, &pipewire::nodes::nodes(p, d))) else {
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

pub(super) fn find_preset(store: &Store, p: &Profile, name: &str) -> Option<Preset> {
    preset::builtin(p, name).or_else(|| store.presets(p.model()).into_iter().find(|x| x.name == name))
}
