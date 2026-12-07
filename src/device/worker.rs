//! The device worker. It runs on its own thread with the card's [`Link`]
//! and is the only reader of the event flags.

use std::collections::HashMap;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use super::reads::*;
use super::*;
use crate::profile::{Profile, Refusal};
use crate::protocol::Request;
use crate::transport::{Link, LinkError, Policy};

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
        Link::simulated(card.transport(), by_model("id14mk2").unwrap(), Policy::Full).unwrap()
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
        let link = Link::new(Box::new(OnSet(card.transport(), n, Box::new(f))), by_model("id14mk2").unwrap(), Policy::Full).unwrap();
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
            let reqs = crate::desk::image::build(&p, &d).full();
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
        for r in crate::desk::image::build(&p, &crate::desk::Desk::factory(&p)).full() {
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
        let l = Link::new(Box::new(card.transport()), by_model("id14mk2").unwrap(), Policy::Full).unwrap();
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
