//! The device worker: executes the profile on one card (spec §5.3, §6.3).
//! It runs on its own thread with the card's [`Link`] and is the only
//! reader of the event flags.

use std::collections::HashMap;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::profile::{Profile, Readable, Refusal};
use crate::protocol::{Request, bytes_i16, i16_to_db};
use crate::transport::{Link, LinkError, Policy};

pub const EVENTS_ACTIVE: Duration = Duration::from_millis(10);
pub const EVENTS_IDLE: Duration = Duration::from_millis(100);
pub const METERS: Duration = Duration::from_millis(50);
pub const MONITOR_REREAD: Duration = Duration::from_secs(5);
/// How long after a write the card has applied it and raised its flag:
/// one 40 ms apply tick (protocol §11) and a margin.
pub const SETTLE: Duration = Duration::from_millis(50);
/// Most flags read in one tick; repeats collapse, so a burst is short.
const EVENTS_PER_TICK: usize = 16;

#[derive(Debug)]
pub enum Cmd {
    /// Write in order; refused codes are skipped and reported.
    Write(Vec<Request>),
    /// Someone watches the window: poll faster and send meters.
    Watch(bool),
    /// Check the routing registers for the power-on pattern.
    CheckPower,
    /// Re-read the monitor section now.
    Reread,
    /// Read the registers that are otherwise read only after a panel flag
    /// (Mute speakers, Quieter, …): those of these flags, whose reading came
    /// in behind our writes, or all of them (`None`) before anything of ours
    /// is on the card.
    ReadPanel {
        flags: Option<Vec<Flag>>,
    },
    /// Read the registers the kernel's controls also write (spec §7).
    ReadOutside,
    /// Read every panel register at connect, before the state is written
    /// again: what another program or the panel set meanwhile (spec §6.2).
    ReadHandover,
    Stop,
}

/// One decoded event flag (protocol §11).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Flag {
    pub unit: u8,
    pub cs: u8,
    pub index: u8,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Meters {
    /// dBFS per matrix row.
    pub inputs: Vec<f32>,
    /// dBFS per bus column.
    pub buses: Vec<f32>,
    pub in_clip: Vec<bool>,
    pub bus_clip: Vec<bool>,
}

/// A register value read from the card, by what it means.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reading {
    MonitorLevel(f32),
    DimDepth(f32),
    AltTrim(f32),
    Cut(bool),
    Dim(bool),
    Alt(bool),
    Mono(bool),
    MonoMode(u8),
    Talkback(bool),
    /// 0 none, 1 the first cue mix, 2 the second.
    CueSolo(u8),
    Polarity(bool),
    PhonesMute(bool),
    /// Clock selector pin, 1-based into the profile's clock sources.
    ClockSource(u8),
    /// The optical input's mode, as the profile codes it.
    OpticalMode(u8),
    /// Sample rate and validity of one clock source, by unit.
    SourceRate {
        unit: u8,
        hz: u32,
    },
    SourceValid {
        unit: u8,
        ok: bool,
    },
    /// Bus master shadow by FU 12 channel.
    BusMaster {
        cn: u8,
        db: f32,
    },
    /// Input boost and polarity by FU 11 channel.
    InputBoost {
        cn: u8,
        on: bool,
    },
    InputPolarity {
        cn: u8,
        on: bool,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Report {
    Wrote {
        sent: usize,
        refused: Vec<(Request, Refusal)>,
    },
    /// A flag that is not explained by our own write: the panel.
    Panel(Flag),
    /// Registers read, with the panel flags that asked for them: a reading
    /// the hub drops as stale tells it which flags to answer again.
    Read {
        readings: Vec<Reading>,
        flags: Vec<Flag>,
    },
    /// A panel re-read that found the power-on pattern: what it read, for
    /// the hub to take a press from before it rewrites.
    PowerLossRead {
        readings: Vec<Reading>,
        flags: Vec<Flag>,
    },
    /// The registers the kernel writes too, read for Accept.
    Outside(Vec<Reading>),
    /// The panel registers read at connect, and whether the card showed
    /// the power-on pattern (its values are then the firmware's defaults).
    Handover {
        readings: Vec<Reading>,
        power_on: bool,
    },
    Meters(Meters),
    PowerLoss(bool),
    Disconnected,
    /// The card stopped responding; nothing more is sent.
    Halted(String),
}

/// A read and how to decode its answer.
type Read = (Request, fn(&[u8]) -> Reading);

/// Registers whose reads mean something, from the profile.
/// Monitor registers to read. `unknown` adds the ones whose read-back is
/// not known to be the truth (protocol §4): only a panel flag justifies
/// trusting them, never a periodic read or our own write.
/// The index a write raises its flag with (protocol §11): an output's
/// number, 0-based, for the output feature unit; 0 for the monitor section.
fn flag_index(p: &Profile, unit: u8, cn: u8) -> u8 {
    if p.unit("output_fu") == Some(unit) { cn.saturating_sub(1) } else { 0 }
}

fn monitor_reads(p: &Profile, unknown: bool) -> Vec<Read> {
    let m = &p.file.monitor;
    let mut v: Vec<Read> = Vec::new();
    let mut add = |def: &Option<crate::profile::RegDef>, f: fn(&[u8]) -> Reading| {
        if let Some(r) = p.reg_opt(def)
            && (r.read == Readable::Truth || (unknown && r.read == Readable::Unknown))
        {
            v.push((Request::get(r.unit, r.cs, r.cn, r.enc.wire_len()), f));
        }
    };
    add(&m.level, |b| Reading::MonitorLevel(i16_to_db(bytes_i16(b).unwrap_or(i16::MIN))));
    add(&m.dim_depth, |b| Reading::DimDepth(i16_to_db(bytes_i16(b).unwrap_or(i16::MIN))));
    add(&m.alt_trim, |b| Reading::AltTrim(i16_to_db(bytes_i16(b).unwrap_or(0))));
    add(&m.cut, |b| Reading::Cut(b[0] != 0));
    add(&m.dim, |b| Reading::Dim(b[0] != 0));
    add(&m.alt, |b| Reading::Alt(b[0] != 0));
    add(&m.mono, |b| Reading::Mono(b[0] != 0));
    add(&m.mono_mode, |b| Reading::MonoMode(b[0]));
    add(&m.talkback, |b| Reading::Talkback(b[0] != 0));
    add(&m.polarity, |b| Reading::Polarity(b[0] != 0));
    add(&m.cue_solo, |b| Reading::CueSolo(b[0]));
    if let Some(r) = p.reg_opt(&m.phones_mute) {
        v.push((Request::get(r.unit, r.cs, r.cn, 1), |b| Reading::PhonesMute(b[0] != 0)));
    }
    // The clock and the optical mode, for the clock rule (spec §6.6).
    if let Some(sel) = p.file.entities.get("clock_select").and_then(|e| e.id.get()) {
        v.push((Request::get(sel, 1, 0, 1), |b| Reading::ClockSource(b[0])));
    }
    if let Some(r) = p.file.optical.as_ref().and_then(|o| p.reg(&o.reg)) {
        v.push((Request::get(r.unit, r.cs, r.cn, 4), |b| Reading::OpticalMode(b[0])));
    }
    for src in p.file.clock_sources.iter().filter_map(|c| c.id.get()) {
        v.push((Request::get(src, 1, 0, 4), |b| Reading::SourceRate {
            unit: 0,
            hz: u32::from_le_bytes(b[..4].try_into().unwrap_or([0; 4])),
        }));
        v.push((Request::get(src, 2, 0, 1), |b| Reading::SourceValid { unit: 0, ok: b[0] != 0 }));
    }
    v
}

/// Registers that the kernel's ALSA controls write too. Their shadows hold
/// the kernel's last write, which is what "Accept" takes.
pub fn outside_reads(p: &Profile) -> Vec<Read> {
    let mut v: Vec<Read> = Vec::new();
    if let Some(m) = p.reg_opt(&p.file.bus_master) {
        for cn in p.file.buses.iter().filter_map(|b| b.master.as_ref()).flat_map(|m| m.cn) {
            let r = Request::get(m.unit, m.cs, cn, 2);
            v.push((r, |b| Reading::BusMaster { cn: 0, db: i16_to_db(bytes_i16(b).unwrap_or(i16::MIN)) }));
        }
    }
    let ic = &p.file.input_controls;
    for (def, boost) in [(&ic.gain, true), (&ic.polarity, false)] {
        if let Some(reg) = p.reg_opt(def) {
            for i in p.file.inputs.iter().filter_map(|i| i.input_fu_cn) {
                let r = Request::get(reg.unit, reg.cs, i, reg.enc.wire_len());
                v.push((
                    r,
                    if boost {
                        |b| Reading::InputBoost { cn: 0, on: bytes_i16(b).unwrap_or(0) > 0 }
                    } else {
                        |b| Reading::InputPolarity { cn: 0, on: b[0] != 0 }
                    },
                ));
            }
        }
    }
    v
}

/// The reads to repeat after a flag, if the register reads the truth.
/// Talk saves Quieter and polarity saves mono, and one tick raises their
/// flags one by one in parameter order (protocol §9, §11): a flag of
/// either reads both, so the pair is never taken half applied.
fn reread_for(p: &Profile, flag: Flag) -> Vec<Read> {
    let m = &p.file.monitor;
    let key = |def: &Option<crate::profile::RegDef>| p.reg_opt(def).map(|r| (r.unit, r.cs));
    let groups = [vec![key(&m.dim), key(&m.talkback)], vec![key(&m.mono), key(&m.polarity), key(&m.mono_mode)]];
    let this = Some((flag.unit, flag.cs));
    let group: Vec<Option<(u8, u8)>> = groups.into_iter().find(|g| g.contains(&this)).unwrap_or_else(|| vec![this]);
    monitor_reads(p, true).into_iter().filter(|(r, _)| group.contains(&Some((r.unit, r.cs)))).collect()
}

pub fn decode_meters(blocks: [&[u8]; 4]) -> Meters {
    let level = |b: &[u8]| -> Vec<f32> {
        b.chunks_exact(2)
            .map(|w| {
                let raw = u16::from_le_bytes([w[0], w[1]]);
                if raw == 0 { -128.0 } else { (20.0 * (f32::from(raw) / 65535.0).log10()).clamp(-128.0, 1.0) }
            })
            .collect()
    };
    Meters {
        inputs: level(blocks[0]),
        buses: level(blocks[1]),
        in_clip: blocks[2].iter().map(|b| *b != 0).collect(),
        bus_clip: blocks[3].iter().map(|b| *b != 0).collect(),
    }
}

/// Has the card been through a power-on since our last write (protocol
/// §12)? Either half of the power-on shadow pattern is enough, because a
/// write of ours between the loss and this check may have broken the
/// other half. Our writes produce neither: no source plays output e from
/// code e + 1, and Main's master is held at 0 dB, never at 0x8000.
pub fn power_on_pattern(link: &mut Link) -> Result<bool, LinkError> {
    pattern(link)
}

/// The routing half alone: for a card nothing of ours has touched since it
/// opened. The official app leaves the masters at 0x8000 after a power-up
/// (it never writes Main's) and the kernel's mixer may move them, but the
/// app always writes the routing, never in this order (protocol §12).
fn power_on_routing(link: &mut Link) -> Result<bool, LinkError> {
    let p = link.profile().clone();
    let Some(out) = p.reg_opt(&p.file.routing.out_reg) else { return Ok(false) };
    let n = p.file.outputs.iter().map(|o| o.channels().len()).sum::<usize>() as u8;
    for cn in 0..n {
        if link.send(&Request::get(out.unit, out.cs, cn, 1))?[0] != cn + 1 {
            return Ok(false);
        }
    }
    Ok(n > 0)
}

fn pattern(link: &mut Link) -> Result<bool, LinkError> {
    if power_on_routing(link)? {
        return Ok(true);
    }
    let p = link.profile().clone();
    if let Some(m) = p.reg_opt(&p.file.bus_master) {
        let cns: Vec<u8> = p.file.buses.iter().filter_map(|b| b.master.as_ref()).flat_map(|m| m.cn).collect();
        let mut all = !cns.is_empty();
        for cn in cns {
            if link.send(&Request::get(m.unit, m.cs, cn, 2))? != [0x00, 0x80] {
                all = false;
                break;
            }
        }
        return Ok(all);
    }
    Ok(false)
}

pub struct Worker {
    link: Link,
    cmds: Receiver<Cmd>,
    reports: Box<dyn FnMut(Report) + Send>,
    watching: bool,
    /// The flags the batch being written may raise: unit, CS, index.
    own: Vec<Flag>,
    /// The flags a poll took as ours; a press folded into one shows only in
    /// what the register reads afterwards.
    own_hit: Vec<Flag>,
    /// The flags the last poll took for the panel's.
    polled: Vec<Flag>,
    /// Something of ours is on the card: a power loss would undo it.
    wrote: bool,
    /// What each register last held as far as the worker knows (written or
    /// read): a write of the same value raises no flag (protocol §11), so
    /// it must not wait for one to absorb.
    last: HashMap<(u8, u8, u8), Vec<u8>>,
}

impl Worker {
    pub fn new(link: Link, cmds: Receiver<Cmd>, reports: impl FnMut(Report) + Send + 'static) -> Self {
        Worker {
            link,
            cmds,
            reports: Box::new(reports),
            watching: false,
            own: Vec::new(),
            own_hit: Vec::new(),
            polled: Vec::new(),
            wrote: false,
            last: Default::default(),
        }
    }

    pub fn spawn(link: Link, reports: impl FnMut(Report) + Send + 'static) -> (Sender<Cmd>, std::thread::JoinHandle<()>) {
        let (tx, rx) = std::sync::mpsc::channel();
        let h = std::thread::Builder::new()
            .name("audient-usb".into())
            .spawn(move || Worker::new(link, rx, reports).run())
            .expect("spawn worker");
        (tx, h)
    }

    fn report(&mut self, r: Report) {
        // A power loss put the firmware's defaults in every register.
        if matches!(r, Report::PowerLoss(true) | Report::PowerLossRead { .. }) {
            self.last.clear();
        }
        (self.reports)(r);
    }

    /// Returns false when the worker must stop.
    fn fail(&mut self, e: LinkError) -> bool {
        match e {
            LinkError::Usb(crate::transport::UsbError::Disconnected) => {
                self.report(Report::Disconnected);
                false
            }
            // A short answer stopped the link like a timeout does.
            LinkError::Refused(Refusal::Halted) | LinkError::Usb(_) | LinkError::Short { .. } => {
                let why = self.link.halted().unwrap_or("stopped").to_string();
                self.report(Report::Halted(why));
                false
            }
            _ => true,
        }
    }

    pub fn run(mut self) {
        let policy = self.link.policy();
        let mut next_events = Instant::now();
        let mut next_meters = Instant::now();
        let mut next_reread = Instant::now();
        loop {
            let now = Instant::now();
            // Nothing due: a read-only worker idles until a command comes.
            let mut wake = now + Duration::from_secs(3600);
            if policy == Policy::Full {
                wake = wake.min(next_events).min(next_reread);
            }
            if self.watching {
                wake = wake.min(next_meters);
            }
            match self.cmds.recv_timeout(wake.saturating_duration_since(now)) {
                Ok(Cmd::Stop) | Err(RecvTimeoutError::Disconnected) => return,
                Ok(Cmd::Watch(on)) => {
                    self.watching = on;
                    next_meters = Instant::now();
                    next_events = Instant::now();
                }
                Ok(Cmd::Write(reqs)) => {
                    if !self.write(reqs) {
                        return;
                    }
                }
                Ok(Cmd::CheckPower) => match power_on_pattern(&mut self.link) {
                    Ok(b) => self.report(Report::PowerLoss(b)),
                    Err(e) => {
                        if !self.fail(e) {
                            return;
                        }
                    }
                },
                Ok(Cmd::Reread) => next_reread = Instant::now(),
                Ok(Cmd::ReadPanel { flags }) => {
                    // Our writes are out, so these read the panel's press or
                    // our later write, whichever came last: the card's state.
                    // They are read on a power-on pattern too, and reported
                    // with it: the hub takes a press from them before it
                    // rewrites, and nothing louder (spec §6.4).
                    let lost = if self.wrote {
                        match power_on_pattern(&mut self.link) {
                            Ok(b) => b,
                            Err(e) => {
                                if !self.fail(e) {
                                    return;
                                }
                                continue;
                            }
                        }
                    } else {
                        false
                    };
                    let p = self.link.profile().clone();
                    let (reads, flags): (Vec<Read>, Vec<Flag>) = match flags {
                        Some(flags) => (flags.iter().flat_map(|f| reread_for(&p, *f)).collect(), flags),
                        None => (
                            monitor_reads(&p, true).into_iter().filter(|r| !monitor_reads(&p, false).iter().any(|t| t.0 == r.0)).collect(),
                            Vec::new(),
                        ),
                    };
                    let ok = if lost {
                        self.read_all_as(reads, move |readings| Report::PowerLossRead { readings, flags })
                    } else {
                        self.read_for(reads, flags)
                    };
                    if !ok {
                        return;
                    }
                }
                Ok(Cmd::ReadOutside) => {
                    let reads = outside_reads(self.link.profile());
                    if !self.read_all_as(reads, Report::Outside) {
                        return;
                    }
                }
                Ok(Cmd::ReadHandover) => {
                    let power_on = match power_on_routing(&mut self.link) {
                        Ok(b) => b,
                        Err(e) => {
                            if !self.fail(e) {
                                return;
                            }
                            // Still answered: the hub holds the full write.
                            self.report(Report::Handover { readings: Vec::new(), power_on: false });
                            continue;
                        }
                    };
                    let reads = monitor_reads(self.link.profile(), true);
                    // Always answered: the hub holds the full write for it.
                    if reads.iter().all(|(r, _)| self.link.check(r).is_err()) {
                        self.report(Report::Handover { readings: Vec::new(), power_on });
                    } else if !self.read_all_as(reads, |readings| Report::Handover { readings, power_on }) {
                        return;
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
            let now = Instant::now();
            if policy == Policy::Full && now >= next_events {
                next_events = now + if self.watching { EVENTS_ACTIVE } else { EVENTS_IDLE };
                if !self.poll_events() {
                    return;
                }
            }
            if policy == Policy::Full && now >= next_reread {
                next_reread = now + MONITOR_REREAD;
                // After a power loss the monitor section reads the firmware's
                // defaults; adopting them would overwrite the saved state.
                if self.wrote {
                    match power_on_pattern(&mut self.link) {
                        Ok(true) => {
                            self.report(Report::PowerLoss(true));
                            continue;
                        }
                        Ok(false) => {}
                        Err(e) => {
                            if !self.fail(e) {
                                return;
                            }
                            continue;
                        }
                    }
                }
                let reads = monitor_reads(self.link.profile(), false);
                if !self.read_all(reads) {
                    return;
                }
            }
            if self.watching && now >= next_meters {
                next_meters = now + METERS;
                if !self.meters() {
                    return;
                }
            }
        }
    }

    /// Write a batch in order. The card applies a write, and raises its
    /// flag, at its next 40 ms tick: the batch's flags are taken once that
    /// has passed after the last write. A press of a button the batch wrote
    /// folds into the same flag; it shows in what the button reads then.
    fn write(&mut self, reqs: Vec<Request>) -> bool {
        // A panel press not yet polled would be written over and its flag
        // then taken for ours: report it first, and the hub keeps it.
        if !self.poll_events() {
            return false;
        }
        let p = self.link.profile().clone();
        let mut sent = 0;
        let mut refused = Vec::new();
        // A full write mutes the speakers first and sets Mute speakers back
        // last (spec §6.2). A press in between means the user wants them
        // muted: quieter wins, and the restore writes on.
        let cut = p.reg_opt(&p.file.monitor.cut).map(|r| (r.unit, r.cs, r.cn));
        let is_cut = |r: &Request| Some((r.unit, r.cs, r.cn)) == cut;
        let restore_at = reqs.first().filter(|r| is_cut(r) && r.data == [1]).and_then(|_| reqs.iter().rposition(is_cut)).filter(|&i| i > 0);
        let mut lead_in: Option<Instant> = None;
        let mut forced = false;
        // Polarity off puts back the mono it saved and Talk off the Quieter,
        // when their tick applies them; one tick applies its parameters in
        // number order, mono and Quieter first (protocol §9, §15). A write
        // of mono or Quieter after one of polarity or Talk waits a tick.
        let m = &p.file.monitor;
        let key = |def: &Option<crate::profile::RegDef>| p.reg_opt(def).map(|d| (d.unit, d.cs, d.cn));
        // The optical mode waits a tick after the selector went to
        // Internal: the receiver must not reset under a selected Optical
        // (protocol §6), whatever order one tick applies them in.
        let sel = p.file.clock.as_ref().and_then(|c| p.reg(&c.selector)).map(|r| (r.unit, r.cs, r.cn));
        let optical = p.file.optical.as_ref().and_then(|o| p.reg(&o.reg)).map(|r| (r.unit, r.cs, r.cn));
        let after = [(key(&m.polarity), key(&m.mono)), (key(&m.talkback), key(&m.dim)), (sel, optical)];
        let mut wait_for: HashMap<(u8, u8, u8), Instant> = HashMap::new();
        let mut last_send: Option<Instant> = None;
        for (i, mut r) in reqs.into_iter().enumerate() {
            if let Err(why) = self.link.check(&r) {
                refused.push((r, why));
                continue;
            }
            if Some(i) == restore_at
                && let Some(t) = lead_in
            {
                // Our mute is applied and its flag raised by now. A flag of
                // it after that, or a read of off, is a press.
                std::thread::sleep(SETTLE.saturating_sub(t.elapsed()));
                if !self.poll_events() {
                    return false;
                }
                let flagged = self.polled.iter().any(|f| cut.is_some_and(|c| (f.unit, f.cs) == (c.0, c.1)));
                let off = match self.link.send(&Request::get(r.unit, r.cs, r.cn, 1)) {
                    Ok(d) => d.first() == Some(&0),
                    Err(e) => return self.fail(e),
                };
                if flagged || off {
                    r.data = vec![1];
                    forced = true;
                }
            }
            // After power-on storage holds source 0 and tile 1 none, and a
            // write of the stored value is skipped (protocol §9): Computer 1
            // as the source goes through none a tick earlier.
            if self.is_talkback_source(&p, &r) && r.data == [0] {
                let none = Request { data: vec![0xff], ..r.clone() };
                if let Err(e) = self.send_own(&p, &none) {
                    self.report(Report::Wrote { sent, refused });
                    return self.fail(e);
                }
                std::thread::sleep(SETTLE);
            }
            let k = (r.unit, r.cs, r.cn);
            if let Some(t) = wait_for.get(&k) {
                std::thread::sleep(SETTLE.saturating_sub(t.elapsed()));
            }
            if let Err(e) = self.send_own(&p, &r) {
                self.report(Report::Wrote { sent, refused });
                return self.fail(e);
            }
            for (cause, effect) in after {
                if cause == Some(k)
                    && let Some(e) = effect
                {
                    wait_for.insert(e, Instant::now());
                }
            }
            sent += 1;
            last_send = Some(Instant::now());
            if i == 0 && restore_at.is_some() {
                lead_in = last_send;
            }
        }
        if !refused.is_empty() {
            tracing::debug!("skipped {} unverified writes", refused.len());
        }
        self.report(Report::Wrote { sent, refused });
        if self.own.is_empty() {
            return true;
        }
        if let Some(t) = last_send {
            std::thread::sleep(SETTLE.saturating_sub(t.elapsed()));
        }
        self.own_hit.clear();
        if !self.poll_events() {
            return false;
        }
        // Every flag of the batch is in: an entry left is a write of the
        // value the card held, which raised none.
        self.own.clear();
        let hit = std::mem::take(&mut self.own_hit);
        if forced && !self.polled.iter().any(|f| cut.is_some_and(|c| (f.unit, f.cs) == (c.0, c.1))) {
            // The card holds the mute the restore kept on.
            self.report(Report::Read { readings: vec![Reading::Cut(true)], flags: vec![] });
        }
        self.check_own(&p, hit)
    }

    fn is_talkback_source(&self, p: &Profile, r: &Request) -> bool {
        p.reg_opt(&p.file.monitor.talkback_src).is_some_and(|d| (d.unit, d.cs, d.cn) == (r.unit, r.cs, r.cn))
    }

    /// Send one write and note the flags it may raise.
    fn send_own(&mut self, p: &Profile, r: &Request) -> Result<(), LinkError> {
        self.link.send(r)?;
        self.wrote = true;
        self.last.insert((r.unit, r.cs, r.cn), r.data.clone());
        let monitor = p.unit("monitor");
        let m = &p.file.monitor;
        let is = |def: &Option<crate::profile::RegDef>| p.reg_opt(def).is_some_and(|d| (d.unit, d.cs, d.cn) == (r.unit, r.cs, r.cn));
        // Mono mode and cue solo go to tile 1 directly: no flag (§11).
        let direct = is(&m.mono_mode) || is(&m.cue_solo);
        let flagging = [p.unit("output_fu"), monitor, p.file.clock.as_ref().and_then(|c| p.unit(&c.selector.unit))].contains(&Some(r.unit))
            || p.file.optical.as_ref().and_then(|o| p.unit(&o.reg.unit)).is_some_and(|u| u == r.unit);
        if !flagging || direct {
            return Ok(());
        }
        let index = flag_index(p, r.unit, r.cn);
        self.own.push(Flag { unit: r.unit, cs: r.cs, index });
        if p.unit("output_fu") == Some(r.unit) {
            // The pair link repeats the write on the other side (§9).
            self.own.push(Flag { unit: r.unit, cs: r.cs, index: index ^ 1 });
        }
        // Talk sets Quieter, polarity sets mono, and tile 0 copies them back
        // to storage with their flags (protocol §9).
        for (cause, effect) in [(&m.talkback, &m.dim), (&m.polarity, &m.mono)] {
            if is(cause)
                && let Some(e) = p.reg_opt(effect)
            {
                self.own.push(Flag { unit: e.unit, cs: e.cs, index: 0 });
            }
        }
        Ok(())
    }

    /// Read the registers whose flags were taken as ours, where the read is
    /// the truth: one that reads otherwise than the batch left it was
    /// pressed on the unit in the meantime.
    fn check_own(&mut self, p: &Profile, hit: Vec<Flag>) -> bool {
        let truth = monitor_reads(p, false);
        for flag in hit {
            for (r, decode) in truth.iter().filter(|(r, _)| r.unit == flag.unit && r.cs == flag.cs) {
                let want = self.expected(p, r);
                let d = match self.link.send(r) {
                    Ok(d) => d,
                    Err(e) => return self.fail(e),
                };
                self.last.insert((r.unit, r.cs, r.cn), d.clone());
                if want.is_none_or(|w| w == d) {
                    continue;
                }
                self.report(Report::Read { readings: vec![decode(&d)], flags: vec![flag] });
                self.report(Report::Panel(flag));
                self.polled.push(flag);
            }
        }
        true
    }

    /// What a register should read after our writes: what we wrote, with
    /// Quieter on while Talk is and mono on while polarity is.
    fn expected(&self, p: &Profile, r: &Request) -> Option<Vec<u8>> {
        let m = &p.file.monitor;
        let last = |def: &Option<crate::profile::RegDef>| p.reg_opt(def).and_then(|d| self.last.get(&(d.unit, d.cs, d.cn)));
        let is = |def: &Option<crate::profile::RegDef>| p.reg_opt(def).is_some_and(|d| (d.unit, d.cs, d.cn) == (r.unit, r.cs, r.cn));
        let want = self.last.get(&(r.unit, r.cs, r.cn))?.clone();
        for (effect, cause) in [(&m.dim, &m.talkback), (&m.mono, &m.polarity)] {
            if is(effect) && last(cause).is_some_and(|v| v.first().is_some_and(|b| *b != 0)) {
                return Some(vec![1]);
            }
        }
        Some(want)
    }

    fn is_own(&mut self, f: Flag) -> bool {
        // The card folds repeated changes of a parameter into one flag, so
        // one flag answers all our writes to it. The headphone level is two
        // parameters (left, right): two flags.
        let n = self.own.len();
        self.own.retain(|o| *o != f);
        let own = self.own.len() != n;
        if own {
            self.own_hit.push(f);
        }
        own
    }

    fn poll_events(&mut self) -> bool {
        let p = self.link.profile().clone();
        let Some(ev) = &p.file.events else { return true };
        let Some(unit) = p.unit(&ev.unit) else { return true };
        let req = Request::get(unit, ev.cs, 0, ev.len);
        self.polled.clear();
        let mut key_state = false;
        for _ in 0..EVENTS_PER_TICK {
            let d = match self.link.send(&req) {
                Ok(d) => d,
                Err(e) => return self.fail(e),
            };
            if d[3] == 0xff {
                // The function key's own state reads ff 00 00 ff, and flags
                // can still be behind it (protocol §11); a second reply of
                // this kind is the end.
                if d[0] == 0xff && !key_state {
                    key_state = true;
                    continue;
                }
                break;
            }
            let flag = Flag { unit: d[3], cs: d[0], index: d[1] };
            // Our own write raised it: we know the value, and a read-back of
            // a register that does not report the truth would undo it.
            if self.is_own(flag) {
                continue;
            }
            // The panel changed it: what we last wrote there is no longer
            // what it holds, until it is read.
            self.last.retain(|(u, c, _), _| !(*u == flag.unit && *c == flag.cs));
            // A flag carries no value: re-read what it names (§6.3).
            let reads = reread_for(&p, flag);
            if !self.read_for(reads, vec![flag]) {
                return false;
            }
            self.report(Report::Panel(flag));
            self.polled.push(flag);
        }
        true
    }

    fn read_all(&mut self, reads: Vec<Read>) -> bool {
        self.read_for(reads, Vec::new())
    }

    fn read_for(&mut self, reads: Vec<Read>, flags: Vec<Flag>) -> bool {
        self.read_all_as(reads, move |readings| Report::Read { readings, flags })
    }

    fn read_all_as(&mut self, reads: Vec<Read>, as_report: impl FnOnce(Vec<Reading>) -> Report) -> bool {
        let mut out = Vec::new();
        for (r, f) in reads {
            if self.link.check(&r).is_err() {
                continue;
            }
            match self.link.send(&r) {
                Ok(d) => out.push(
                    match f({
                        self.last.insert((r.unit, r.cs, r.cn), d.clone());
                        &d
                    }) {
                        // The decoders are plain fns; the channel comes from the request.
                        Reading::BusMaster { db, .. } => Reading::BusMaster { cn: r.cn, db },
                        Reading::InputBoost { on, .. } => Reading::InputBoost { cn: r.cn, on },
                        Reading::InputPolarity { on, .. } => Reading::InputPolarity { cn: r.cn, on },
                        Reading::SourceRate { hz, .. } => Reading::SourceRate { unit: r.unit, hz },
                        Reading::SourceValid { ok, .. } => Reading::SourceValid { unit: r.unit, ok },
                        x => x,
                    },
                ),
                Err(e) => return self.fail(e),
            }
        }
        if !out.is_empty() {
            self.report(as_report(out));
        }
        true
    }

    fn meters(&mut self) -> bool {
        let p = self.link.profile().clone();
        let m = &p.file.meters;
        let Some(unit) = p.unit(&m.unit) else { return true };
        let mut blocks: [Vec<u8>; 4] = Default::default();
        for (i, b) in [m.inputs, m.buses, m.in_clip, m.bus_clip].iter().enumerate() {
            match self.link.send(&Request::get_mem(unit, b.block, b.len)) {
                Ok(d) => blocks[i] = d,
                Err(e) => return self.fail(e),
            }
        }
        let frame = decode_meters([&blocks[0], &blocks[1], &blocks[2], &blocks[3]]);
        self.report(Report::Meters(frame));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::by_model;
    use crate::protocol::db_bytes;
    use crate::sim::{KnobRole, SimCard};
    use std::sync::{Arc, Mutex};

    fn link(card: &SimCard) -> Link {
        Link::simulated(card.transport(), Arc::new(by_model("id14mk2").unwrap()), Policy::Full).unwrap()
    }

    fn collect() -> (Arc<Mutex<Vec<Report>>>, impl FnMut(Report) + Send + 'static) {
        let v = Arc::new(Mutex::new(Vec::new()));
        let w = v.clone();
        (v, move |r| w.lock().unwrap().push(r))
    }

    fn new_worker(card: &SimCard) -> (Worker, Arc<Mutex<Vec<Report>>>) {
        let (reports, sink) = collect();
        let (_tx, rx) = std::sync::mpsc::channel();
        (Worker::new(link(card), rx, sink), reports)
    }

    fn panel(r: &[Report]) -> Vec<Flag> {
        r.iter().filter_map(|r| if let Report::Panel(f) = r { Some(*f) } else { None }).collect()
    }

    fn read(r: &[Report], want: &Reading) -> bool {
        r.iter().any(|r| matches!(r, Report::Read { readings, .. } if readings.contains(want)))
    }

    #[test]
    fn panel_knob_is_reported_our_own_write_is_not() {
        let card = SimCard::new();
        let (mut w, reports) = new_worker(&card);
        assert!(w.write(vec![Request::set(0x36, 0x17, 1, db_bytes(-3.0))]));
        assert!(panel(&reports.lock().unwrap()).is_empty());
        // Nor re-read: we know what we wrote, and it reads so.
        assert!(!reports.lock().unwrap().iter().any(|r| matches!(r, Report::Read { .. })));
        card.select_knob(KnobRole::Monitor);
        card.turn_knob(30.0);
        card.tick();
        reports.lock().unwrap().clear();
        assert!(w.poll_events());
        let r = reports.lock().unwrap().clone();
        let flag = Flag { unit: 0x36, cs: 0x12, index: 0 };
        assert_eq!(panel(&r), [flag]);
        assert!(r.contains(&Report::Read { readings: vec![Reading::MonitorLevel(-98.0)], flags: vec![flag] }));
        // Our headphone write is two parameters, left and right: two flags,
        // both ours.
        reports.lock().unwrap().clear();
        assert!(w.write(vec![Request::set(0x0a, 2, 5, db_bytes(-20.0)), Request::set(0x0a, 2, 6, db_bytes(-20.0))]));
        assert!(panel(&reports.lock().unwrap()).is_empty(), "{:?}", reports.lock().unwrap());
        // Phones knob: an event, no value to read (protocol §4).
        card.select_knob(KnobRole::Phones);
        card.turn_knob(10.0);
        card.tick();
        reports.lock().unwrap().clear();
        assert!(w.poll_events());
        assert_eq!(panel(&reports.lock().unwrap()), [Flag { unit: 0x0a, cs: 2, index: 4 }, Flag { unit: 0x0a, cs: 2, index: 5 }]);
    }

    #[test]
    fn a_press_folded_into_our_flag_shows_in_the_read() {
        let card = SimCard::new();
        let c = card.clone();
        // Quieter pressed on the unit as our write of the level goes out:
        // the flag of our Quieter write and the press are one.
        let (mut w, reports) = worker_on_set(&card, 1, move || {
            c.state().put(crate::sim::FKEY_MODE, 5);
            c.state().put((4, 0, 3), 0);
            c.settle();
            c.press_fkey();
        });
        assert!(w.write(vec![Request::set(0x36, 5, 0, vec![0]), LEVEL()]));
        let r = reports.lock().unwrap().clone();
        assert!(read(&r, &Reading::Dim(true)), "{r:?}");
        assert!(panel(&r).contains(&Flag { unit: 0x36, cs: 5, index: 0 }));
    }

    #[test]
    fn a_write_of_the_value_already_there_does_not_swallow_a_later_press() {
        let card = SimCard::new();
        let (mut w, reports) = new_worker(&card);
        assert!(w.write(vec![Request::set(0x36, 0x05, 0, vec![1])]));
        // The same value again: no flag, and nothing of it waits to take
        // the next one.
        assert!(w.write(vec![Request::set(0x36, 0x05, 0, vec![1])]));
        reports.lock().unwrap().clear();
        card.state().put((4, 0, 3), 0);
        card.tick();
        assert!(w.poll_events());
        assert!(read(&reports.lock().unwrap(), &Reading::Dim(false)));
    }

    #[test]
    fn a_press_not_yet_polled_is_reported_before_a_write_over_it() {
        let card = SimCard::new();
        let (mut w, reports) = new_worker(&card);
        card.select_knob(KnobRole::Monitor);
        card.press_knob();
        card.tick();
        assert!(w.write(vec![Request::set(0x36, 0x04, 0, vec![0])]));
        let r = reports.lock().unwrap().clone();
        let read = r.iter().position(|r| matches!(r, Report::Read { readings, .. } if readings.contains(&Reading::Cut(true))));
        let wrote = r.iter().position(|r| matches!(r, Report::Wrote { .. }));
        assert!(read.is_some() && read < wrote, "{r:?}");
    }

    /// Runs something on the card as the n-th SET goes out.
    struct OnSet(crate::sim::SimTransport, usize, Box<dyn FnMut() + Send>);
    impl crate::transport::RawTransport for OnSet {
        fn control_in(&mut self, s: crate::protocol::Setup) -> Result<Vec<u8>, crate::transport::UsbError> {
            self.0.control_in(s)
        }
        fn control_out(&mut self, s: crate::protocol::Setup, d: &[u8]) -> Result<(), crate::transport::UsbError> {
            if self.1 == 0 {
                (self.2)();
            }
            self.1 = self.1.wrapping_sub(1);
            self.0.control_out(s, d)
        }
    }

    fn worker_on_set(card: &SimCard, n: usize, f: impl FnMut() + Send + 'static) -> (Worker, Arc<Mutex<Vec<Report>>>) {
        let link =
            Link::new(Box::new(OnSet(card.transport(), n, Box::new(f))), Arc::new(by_model("id14mk2").unwrap()), Policy::Full).unwrap();
        let (reports, sink) = collect();
        let (_tx, rx) = std::sync::mpsc::channel();
        (Worker::new(link, rx, sink), reports)
    }

    const LEVEL: fn() -> Request = || Request::set(0x0a, 2, 5, db_bytes(-20.0));
    const PHONES_MUTE_OFF: fn() -> Request = || Request::set(0x0a, 1, 5, vec![0]);

    #[test]
    fn talk_and_polarity_raise_flags_that_are_ours() {
        let card = SimCard::new();
        let (mut w, reports) = new_worker(&card);
        // Talk turns Quieter on; polarity turns mono on (protocol §9).
        assert!(w.write(vec![Request::set(0x36, 0x07, 0, vec![1]), Request::set(0x36, 0x03, 0, vec![1])]));
        let r = reports.lock().unwrap().clone();
        assert!(panel(&r).is_empty(), "{r:?}");
        assert!(card.state().monitor_flag(5) && card.state().monitor_flag(0));
    }

    #[test]
    fn computer_1_as_the_talkback_source_goes_through_none() {
        let card = SimCard::new();
        let (mut w, _) = new_worker(&card);
        assert!(w.write(vec![Request::set(0x36, 0x08, 0, vec![0])]));
        assert_eq!(card.state().m.talkback_source, 0, "applied despite the power-on mismatch");
        let sets: Vec<_> = card.received().into_iter().filter(|s| s.request_type == crate::protocol::RT_SET && s.cs() == 8).collect();
        assert_eq!(sets.len(), 2);
    }

    #[test]
    fn the_key_state_flag_does_not_end_the_drain() {
        let card = SimCard::new();
        card.state().put(crate::sim::FKEY_MODE, 5);
        card.settle();
        let (mut w, reports) = new_worker(&card);
        card.press_fkey();
        card.tick();
        assert!(w.poll_events());
        assert!(read(&reports.lock().unwrap(), &Reading::Dim(true)));
    }

    #[test]
    fn mute_speakers_pressed_during_a_full_write_stays_on() {
        // A full write's shape: our mute, levels, the restore to off.
        let full = || vec![Request::set(0x36, 4, 0, vec![1]), LEVEL(), LEVEL(), PHONES_MUTE_OFF(), Request::set(0x36, 4, 0, vec![0])];
        // Pressed once our mute is applied, at any point of the batch.
        for at in 1..4 {
            let card = SimCard::new();
            let c = card.clone();
            let (mut w, reports) = worker_on_set(&card, at, move || {
                c.tick();
                c.select_knob(KnobRole::Monitor);
                c.press_knob();
            });
            assert!(w.write(full()));
            assert!(card.state().monitor_flag(4), "press before SET {at}: the speakers stay muted");
            assert!(read(&reports.lock().unwrap(), &Reading::Cut(true)));
        }
        // Pressed just before the batch: reported first, and the hub keeps it.
        let card = SimCard::new();
        card.select_knob(KnobRole::Monitor);
        card.press_knob();
        card.tick();
        let (mut w, reports) = new_worker(&card);
        assert!(w.write(full()));
        assert!(read(&reports.lock().unwrap(), &Reading::Cut(true)));
        // Without a press the restore writes what the model has, and the
        // flags are all ours.
        let card = SimCard::new();
        let (mut w, reports) = new_worker(&card);
        assert!(w.write(full()));
        assert!(!card.state().monitor_flag(4));
        assert!(panel(&reports.lock().unwrap()).is_empty());
        // Nothing of ours is left to swallow the next press.
        card.select_knob(KnobRole::Monitor);
        card.press_knob();
        card.tick();
        assert!(w.poll_events());
        assert!(read(&reports.lock().unwrap(), &Reading::Cut(true)));
    }

    #[test]
    fn a_press_during_the_full_write_of_a_dimmed_or_phones_muted_desk_stays_on() {
        // Dim and phones mute on are written in the first step too: the
        // lead-in mute must still come first.
        let p = by_model("id14mk2").unwrap();
        for (dim, phones_mute) in [(true, false), (false, true), (true, true)] {
            let mut d = crate::desk::Desk::factory(&p);
            d.monitor.dim = dim;
            d.monitor.phones_mute = phones_mute;
            let reqs = crate::desk::image::build(&p, &d).full(Some((0x36, false)));
            assert_eq!((reqs[0].unit, reqs[0].cs, reqs[0].data.clone()), (0x36, 4, vec![1]));
            for at in [2, 20, 120] {
                let card = SimCard::new();
                let c = card.clone();
                let (mut w, _) = worker_on_set(&card, at, move || {
                    c.tick();
                    c.select_knob(KnobRole::Monitor);
                    c.press_knob();
                });
                assert!(w.write(reqs.clone()));
                assert!(card.state().monitor_flag(4), "dim {dim}, phones mute {phones_mute}, press before SET {at}");
            }
        }
    }

    #[test]
    fn at_connect_the_power_on_pattern_is_the_routing() {
        let card = SimCard::new();
        let mut l = link(&card);
        assert!(power_on_routing(&mut l).unwrap());
        // The official app after a power-up: routing written, the masters
        // still at their power-on value.
        card.state().out_shadow[1] = 0x14;
        assert!(power_on_pattern(&mut l).unwrap());
        assert!(!power_on_routing(&mut l).unwrap());
    }

    #[test]
    fn power_pattern_is_recognised_and_cleared_by_our_write() {
        let card = SimCard::new();
        let mut l = link(&card);
        assert!(power_on_pattern(&mut l).unwrap());
        let p = by_model("id14mk2").unwrap();
        for r in crate::desk::image::build(&p, &crate::desk::Desk::factory(&p)).full(Some((0x36, false))) {
            l.send(&r).unwrap();
        }
        assert!(!power_on_pattern(&mut l).unwrap());
        // Replug keeps it, power loss brings the pattern back.
        card.unplug();
        card.plug();
        let mut l = link(&card);
        assert!(!power_on_pattern(&mut l).unwrap());
        card.power_cycle();
        let mut l = link(&card);
        assert!(power_on_pattern(&mut l).unwrap());
    }

    #[test]
    fn meters_decode_dbfs() {
        let card = SimCard::new();
        card.set_input_level(0, -20.0);
        let (reports, sink) = collect();
        let (_tx, rx) = std::sync::mpsc::channel();
        let mut w = Worker::new(link(&card), rx, sink);
        assert!(w.meters());
        let r = reports.lock().unwrap();
        let Report::Meters(m) = &r[0] else { panic!() };
        assert_eq!(m.inputs.len(), 16);
        assert_eq!(m.buses.len(), 6);
        assert!((m.inputs[0] + 20.0).abs() < 0.01);
        assert_eq!(m.inputs[1], -128.0);
    }

    #[test]
    fn hang_stops_the_worker() {
        let card = SimCard::new();
        let (reports, sink) = collect();
        let (_tx, rx) = std::sync::mpsc::channel();
        let mut w = Worker::new(link(&card), rx, sink);
        card.state().hung = Some("test".into());
        assert!(!w.poll_events());
        assert!(matches!(reports.lock().unwrap().last(), Some(Report::Halted(_))));
        // Nothing more goes out.
        let before = card.received().len();
        assert!(!w.meters());
        assert_eq!(card.received().len(), before);
    }

    #[test]
    fn unverified_writes_are_skipped_not_fatal() {
        let card = SimCard::new();
        let l = Link::new(Box::new(card.transport()), Arc::new(by_model("id14mk2").unwrap()), Policy::Full).unwrap();
        let (reports, sink) = collect();
        let (_tx, rx) = std::sync::mpsc::channel();
        let mut w = Worker::new(l, rx, sink);
        assert!(w.write(vec![Request::set(0x34, 6, 10, vec![0x10]), Request::set(0x36, 5, 0, vec![1])]));
        let r = reports.lock().unwrap();
        let Report::Wrote { sent, refused } = &r[0] else { panic!() };
        assert_eq!(*sent, 1);
        assert_eq!(refused.len(), 1);
    }
}
