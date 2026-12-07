//! A batch of writes on its way to the card. The card applies a write,
//! and raises its flag, at its next 40 ms tick (protocol §11): the batch
//! leaves the waits between writes that the firmware needs, counts the
//! flags its own writes raise, and tells a press on the unit from them.

use std::collections::HashMap;
use std::time::Instant;

use super::family::{Key, NO_SOURCE, SETTLE, a_tick_apart, dragged, flags_raised, key_of, needs_none_first, reg_key};
use super::reads::monitor_reads;
use super::worker::Worker;
use super::{Reading, Report};
use crate::profile::{Profile, Refusal};
use crate::protocol::Request;
use crate::transport::LinkError;

/// What a batch has done so far.
#[derive(Default)]
struct Batch {
    sent: usize,
    refused: Vec<(Request, Refusal)>,
    /// When the lead-in mute of a full write went out.
    lead_in: Option<Instant>,
    /// The mute was kept on at the end of a full write: a press was seen.
    kept_muted: bool,
    /// Registers whose write waits a tick after this moment.
    not_before: HashMap<Key, Instant>,
    last_send: Option<Instant>,
}

impl Worker {
    /// Write a batch in order. Its flags are taken once a tick has passed
    /// after the last write. A press of a button the batch wrote folds
    /// into the same flag; it shows in what the button reads then.
    pub(super) fn write(&mut self, reqs: Vec<Request>) -> bool {
        // A panel press not yet polled would be written over and its flag
        // then taken for ours: report it first, and the hub keeps it.
        if !self.poll_events() {
            return false;
        }
        let p = self.link.profile().clone();
        // A full write mutes the speakers first and sets Mute speakers back
        // last (spec §6.2).
        let cut = reg_key(&p, &p.file.monitor.cut);
        let is_cut = |r: &Request| Some(key_of(r)) == cut;
        let restore_at =
            reqs.first().filter(|r| is_cut(r) && r.data() == [1]).and_then(|_| reqs.iter().rposition(is_cut)).filter(|&i| i > 0);
        let apart = a_tick_apart(&p);
        let mut b = Batch::default();
        for (i, mut r) in reqs.into_iter().enumerate() {
            if let Err(why) = self.link.check(&r) {
                b.refused.push((r, why));
                continue;
            }
            if Some(i) == restore_at
                && let Some(since) = b.lead_in
            {
                match self.pressed_mute(&r, since) {
                    Ok(false) => {}
                    // The user wants them muted: quieter wins, and the
                    // restore writes on.
                    Ok(true) => {
                        r = Request::set(r.unit(), r.cs(), r.cn(), vec![1]);
                        b.kept_muted = true;
                    }
                    Err(go_on) => return go_on,
                }
            }
            let sent = self.send_spaced(&p, &r, &b);
            if let Err(e) = sent {
                self.report(Report::Wrote { sent: b.sent, refused: b.refused });
                return self.fail(e);
            }
            let now = Instant::now();
            for (first, then) in apart {
                if first == Some(key_of(&r))
                    && let Some(then) = then
                {
                    b.not_before.insert(then, now);
                }
            }
            b.sent += 1;
            b.last_send = Some(now);
            if i == 0 && restore_at.is_some() {
                b.lead_in = b.last_send;
            }
        }
        if !b.refused.is_empty() {
            tracing::debug!("skipped {} unverified writes", b.refused.len());
        }
        self.report(Report::Wrote { sent: b.sent, refused: b.refused });
        if self.own.is_empty() {
            return true;
        }
        if let Some(t) = b.last_send {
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
        if b.kept_muted && !self.polled.iter().any(|f| cut.is_some_and(|c| (f.unit, f.cs) == (c.0, c.1))) {
            // The card holds the mute the restore kept on.
            self.report(Report::Read { readings: vec![Reading::Cut(true)], flags: vec![] });
        }
        self.check_own(&p, hit)
    }

    /// Before a full write sets Mute speakers back: was it pressed on the
    /// unit since the lead-in mute went out at `since`? Our mute is applied
    /// and its flag raised by a tick after; a flag of it after that, or a
    /// read of off, is a press. `Err` ends the batch with what `write`
    /// returns.
    fn pressed_mute(&mut self, restore: &Request, since: Instant) -> Result<bool, bool> {
        std::thread::sleep(SETTLE.saturating_sub(since.elapsed()));
        if !self.poll_events() {
            return Err(false);
        }
        let flagged = self.polled.iter().any(|f| (f.unit, f.cs) == (restore.unit(), restore.cs()));
        match self.link.send(&Request::get(restore.unit(), restore.cs(), restore.cn(), 1)) {
            Ok(d) => Ok(flagged || d.first() == Some(&0)),
            Err(e) => Err(self.fail(e)),
        }
    }

    /// Send one write of the batch after the waits the firmware needs.
    fn send_spaced(&mut self, p: &Profile, r: &Request, b: &Batch) -> Result<(), LinkError> {
        if needs_none_first(p, r) {
            self.send_own(p, &Request::set(r.unit(), r.cs(), r.cn(), vec![NO_SOURCE]))?;
            std::thread::sleep(SETTLE);
        }
        if let Some(t) = b.not_before.get(&key_of(r)) {
            std::thread::sleep(SETTLE.saturating_sub(t.elapsed()));
        }
        self.send_own(p, r)
    }

    /// Send one write and note the flags it may raise.
    fn send_own(&mut self, p: &Profile, r: &Request) -> Result<(), LinkError> {
        self.link.send(r)?;
        self.wrote = true;
        self.last.insert(key_of(r), r.data().to_vec());
        self.own.extend(flags_raised(p, r));
        Ok(())
    }

    /// Read the registers whose flags were taken as ours, where the read is
    /// the truth: one that reads otherwise than the batch left it was
    /// pressed on the unit in the meantime.
    fn check_own(&mut self, p: &Profile, hit: Vec<super::Flag>) -> bool {
        let truth = monitor_reads(p);
        for flag in hit {
            for (r, decode) in truth.iter().filter(|(r, _)| r.unit() == flag.unit && r.cs() == flag.cs) {
                let want = self.expected(p, r);
                let d = match self.link.send(r) {
                    Ok(d) => d,
                    Err(e) => return self.fail(e),
                };
                self.last.insert(key_of(r), d.clone());
                if want.is_none_or(|w| w == d) {
                    continue;
                }
                self.report(Report::Read { readings: vec![decode(r, &d)], flags: vec![flag] });
                self.report(Report::Panel(flag));
                self.polled.push(flag);
            }
        }
        true
    }

    /// What a register should read after our writes: what we wrote, with
    /// Quieter on while Talk is and mono on while polarity is.
    fn expected(&self, p: &Profile, r: &Request) -> Option<Vec<u8>> {
        let want = self.last.get(&key_of(r))?.clone();
        for (cause, effect) in dragged(p) {
            let on = cause.and_then(|k| self.last.get(&k)).is_some_and(|v| v.first().is_some_and(|b| *b != 0));
            if effect == Some(key_of(r)) && on {
                return Some(vec![1]);
            }
        }
        Some(want)
    }
}
