//! The device worker: executes the profile on one card (spec §5.3, §6.3).
//! It runs on its own thread with the card's [`Link`] and is the only
//! reader of the event flags.

use std::collections::VecDeque;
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
/// An event this soon after our own write of the same parameter is ours.
const OWN_WINDOW: Duration = Duration::from_millis(500);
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
    /// Read the registers the kernel's controls also write (spec §7).
    ReadOutside,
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
    Polarity(bool),
    PhonesMute(bool),
    Rate(u32),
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
    Read(Vec<Reading>),
    Meters(Meters),
    PowerLoss(bool),
    Disconnected,
    /// The card stopped responding; nothing more is sent.
    Halted(String),
}

/// A read and how to decode its answer.
type Read = (Request, fn(&[u8]) -> Reading);

/// Registers whose reads mean something, from the profile.
fn monitor_reads(p: &Profile) -> Vec<Read> {
    let m = &p.file.monitor;
    let mut v: Vec<Read> = Vec::new();
    let mut add = |def: &Option<crate::profile::RegDef>, f: fn(&[u8]) -> Reading| {
        if let Some(r) = p.reg_opt(def)
            && matches!(r.read, Readable::Truth | Readable::Unknown)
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
    if let Some(r) = p.reg_opt(&m.phones_mute) {
        v.push((Request::get(r.unit, r.cs, r.cn, 1), |b| Reading::PhonesMute(b[0] != 0)));
    }
    v
}

/// Registers that the kernel's ALSA controls write too. Their shadows hold
/// the kernel's last write, which is what "Accept" takes.
fn outside_reads(p: &Profile) -> Vec<Read> {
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

/// The read to repeat after a flag, if the register reads the truth.
fn reread_for(p: &Profile, flag: Flag) -> Vec<Read> {
    monitor_reads(p).into_iter().filter(|(r, _)| r.unit == flag.unit && r.cs == flag.cs).collect()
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

/// Is the card showing the shadow pattern of a fresh power-on (protocol
/// §12)? Our own writes never produce it: no source plays output e from
/// code e + 1.
pub fn power_on_pattern(link: &mut Link) -> Result<bool, LinkError> {
    let p = link.profile().clone();
    let Some(out) = p.reg_opt(&p.file.routing.out_reg) else { return Ok(false) };
    let n = p.file.outputs.iter().map(|o| o.channels().len()).sum::<usize>() as u8;
    for cn in 0..n {
        if link.send(&Request::get(out.unit, out.cs, cn, 1))?[0] != cn + 1 {
            return Ok(false);
        }
    }
    if let Some(m) = p.reg_opt(&p.file.bus_master) {
        for cn in p.file.buses.iter().filter_map(|b| b.master.as_ref()).flat_map(|m| m.cn) {
            if link.send(&Request::get(m.unit, m.cs, cn, 2))? != [0x00, 0x80] {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

pub struct Worker {
    link: Link,
    cmds: Receiver<Cmd>,
    reports: Box<dyn FnMut(Report) + Send>,
    watching: bool,
    own: VecDeque<(u8, u8, Instant)>,
}

impl Worker {
    pub fn new(link: Link, cmds: Receiver<Cmd>, reports: impl FnMut(Report) + Send + 'static) -> Self {
        Worker { link, cmds, reports: Box::new(reports), watching: false, own: VecDeque::new() }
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
        (self.reports)(r);
    }

    /// Returns false when the worker must stop.
    fn fail(&mut self, e: LinkError) -> bool {
        match e {
            LinkError::Usb(crate::transport::UsbError::Disconnected) => {
                self.report(Report::Disconnected);
                false
            }
            LinkError::Refused(Refusal::Halted) | LinkError::Usb(_) => {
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
            let mut wake = next_events.min(next_reread);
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
                Ok(Cmd::ReadOutside) => {
                    let reads = outside_reads(self.link.profile());
                    if !self.read_all(reads) {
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
                let reads = monitor_reads(self.link.profile());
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

    fn write(&mut self, reqs: Vec<Request>) -> bool {
        let mut sent = 0;
        let mut refused = Vec::new();
        for r in reqs {
            if let Err(why) = self.link.check(&r) {
                refused.push((r, why));
                continue;
            }
            match self.link.send(&r) {
                Ok(_) => {
                    sent += 1;
                    if self.own.len() > 256 {
                        self.own.pop_front();
                    }
                    self.own.push_back((r.unit, r.cs, Instant::now()));
                }
                Err(e) => {
                    self.report(Report::Wrote { sent, refused });
                    return self.fail(e);
                }
            }
        }
        if !refused.is_empty() {
            tracing::debug!("skipped {} unverified writes", refused.len());
        }
        self.report(Report::Wrote { sent, refused });
        true
    }

    fn is_own(&mut self, f: Flag) -> bool {
        let now = Instant::now();
        self.own.retain(|(_, _, t)| now.duration_since(*t) < OWN_WINDOW);
        self.own.iter().any(|(u, c, _)| *u == f.unit && *c == f.cs)
    }

    fn poll_events(&mut self) -> bool {
        let p = self.link.profile().clone();
        let Some(ev) = &p.file.events else { return true };
        let Some(unit) = p.unit(&ev.unit) else { return true };
        let req = Request::get(unit, ev.cs, 0, ev.len);
        for _ in 0..EVENTS_PER_TICK {
            let d = match self.link.send(&req) {
                Ok(d) => d,
                Err(e) => return self.fail(e),
            };
            if d[3] == 0xff {
                break;
            }
            let flag = Flag { unit: d[3], cs: d[0], index: d[1] };
            // A flag carries no value: re-read what it names (§6.3).
            let reads = reread_for(&p, flag);
            if !self.read_all(reads) {
                return false;
            }
            if !self.is_own(flag) {
                self.report(Report::Panel(flag));
            }
        }
        true
    }

    fn read_all(&mut self, reads: Vec<Read>) -> bool {
        let mut out = Vec::new();
        for (r, f) in reads {
            if self.link.check(&r).is_err() {
                continue;
            }
            match self.link.send(&r) {
                Ok(d) => out.push(match f(&d) {
                    // The decoders are plain fns; the channel comes from the request.
                    Reading::BusMaster { db, .. } => Reading::BusMaster { cn: r.cn, db },
                    Reading::InputBoost { on, .. } => Reading::InputBoost { cn: r.cn, on },
                    Reading::InputPolarity { on, .. } => Reading::InputPolarity { cn: r.cn, on },
                    x => x,
                }),
                Err(e) => return self.fail(e),
            }
        }
        if !out.is_empty() {
            self.report(Report::Read(out));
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

    #[test]
    fn panel_knob_is_reported_our_own_write_is_not() {
        let card = SimCard::new();
        let (reports, sink) = collect();
        let (_tx, rx) = std::sync::mpsc::channel();
        let mut w = Worker::new(link(&card), rx, sink);
        assert!(w.write(vec![Request::set(0x36, 0x17, 1, db_bytes(-3.0))]));
        assert!(w.poll_events());
        assert!(!reports.lock().unwrap().iter().any(|r| matches!(r, Report::Panel(_))));
        // The re-read after our own flag still updates the truth.
        assert!(reports.lock().unwrap().iter().any(|r| matches!(r, Report::Read(v) if v.contains(&Reading::AltTrim(-3.0)))));
        card.select_knob(KnobRole::Monitor);
        card.turn_knob(30.0);
        reports.lock().unwrap().clear();
        assert!(w.poll_events());
        let r = reports.lock().unwrap().clone();
        assert!(r.contains(&Report::Panel(Flag { unit: 0x36, cs: 0x12, index: 0 })));
        assert!(r.contains(&Report::Read(vec![Reading::MonitorLevel(-98.0)])));
        // Phones knob: an event, no value to read (protocol §4).
        card.select_knob(KnobRole::Phones);
        card.turn_knob(10.0);
        reports.lock().unwrap().clear();
        assert!(w.poll_events());
        assert_eq!(reports.lock().unwrap().clone(), vec![Report::Panel(Flag { unit: 0x0a, cs: 2, index: 4 })]);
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
        assert!(w.write(vec![Request::set(0x36, 7, 0, vec![1]), Request::set(0x36, 5, 0, vec![1])]));
        let r = reports.lock().unwrap();
        let Report::Wrote { sent, refused } = &r[0] else { panic!() };
        assert_eq!(*sent, 1);
        assert_eq!(refused.len(), 1);
    }
}
