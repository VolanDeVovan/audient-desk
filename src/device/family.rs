//! Behaviour of the iD firmware family that no profile field describes
//! (protocol §9, §11, §12): how the event read is laid out, which writes
//! raise which flags, which registers one apply tick sets together, and
//! what a card reads after a power-on. The worker sequences its requests
//! by what is said here.

use std::time::Duration;

use super::Flag;
use crate::profile::{Profile, RegDef};
use crate::protocol::Request;
use crate::transport::{Link, LinkError};

/// How long after a write the card has applied it and raised its flag:
/// one 40 ms apply tick (protocol §11) and a margin.
pub const SETTLE: Duration = Duration::from_millis(50);
/// Most flags read in one tick; repeats collapse, so a burst is short.
pub(super) const EVENTS_PER_TICK: usize = 16;
/// Talk's source "none".
pub(super) const NO_SOURCE: u8 = 0xff;
/// A clock source's sample rate and whether it is valid (UAC2 clock source).
pub(super) const CLOCK_RATE_CS: u8 = 1;
pub(super) const CLOCK_VALID_CS: u8 = 2;

/// A register by unit, CS and CN.
pub(super) type Key = (u8, u8, u8);

pub(super) fn key_of(r: &Request) -> Key {
    (r.unit(), r.cs(), r.cn())
}

pub(super) fn reg_key(p: &Profile, def: &Option<RegDef>) -> Option<Key> {
    p.reg_opt(def).map(|r| (r.unit, r.cs, r.cn))
}

/// One answer of the event read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Event {
    /// No flag is waiting.
    Empty,
    /// The function key's own state, `ff 00 00 ff`: flags can still be
    /// behind it (protocol §11).
    KeyState,
    Flag(Flag),
}

impl Event {
    /// The four bytes are CS, index, a byte not used, and the unit; unit
    /// `0xff` is no flag. The profile's check holds the read to four bytes.
    pub(super) fn decode(d: &[u8]) -> Event {
        match (d[0], d[1], d[3]) {
            (0xff, _, 0xff) => Event::KeyState,
            (_, _, 0xff) => Event::Empty,
            (cs, index, unit) => Event::Flag(Flag { unit, cs, index }),
        }
    }
}

/// The index a write raises its flag with (protocol §11): an output's
/// number, 0-based, for the output feature unit; 0 for the monitor section.
pub(super) fn flag_index(p: &Profile, unit: u8, cn: u8) -> u8 {
    if p.unit("output_fu") == Some(unit) { cn.saturating_sub(1) } else { 0 }
}

/// The registers one switch drags along: Talk sets Quieter and polarity
/// sets mono, and switching the first off puts the second back (protocol
/// §9). Each pair is (cause, effect).
pub(super) fn dragged(p: &Profile) -> [(Option<Key>, Option<Key>); 2] {
    let m = &p.file.monitor;
    [(reg_key(p, &m.talkback), reg_key(p, &m.dim)), (reg_key(p, &m.polarity), reg_key(p, &m.mono))]
}

/// Writes that wait a tick after another, as (first, then). One tick
/// applies its parameters in number order, mono and Quieter first
/// (protocol §9, §15): a write of either after its cause waits, or the
/// cause would put the saved value back over it. The optical mode waits
/// after the clock selector went to Internal: the receiver must not reset
/// under a selected Optical (protocol §6), whatever order a tick applies
/// them in.
pub(super) fn a_tick_apart(p: &Profile) -> [(Option<Key>, Option<Key>); 3] {
    let [talk, polarity] = dragged(p);
    let selector = p.file.clock.as_ref().and_then(|c| p.reg(&c.selector)).map(|r| (r.unit, r.cs, r.cn));
    let optical = p.file.optical.as_ref().and_then(|o| p.reg(&o.reg)).map(|r| (r.unit, r.cs, r.cn));
    [polarity, talk, (selector, optical)]
}

/// The flags a write of ours raises when its value changes the register.
pub(super) fn flags_raised(p: &Profile, r: &Request) -> Vec<Flag> {
    let m = &p.file.monitor;
    let k = Some(key_of(r));
    // Mono mode and cue solo go to tile 1 directly: no flag (protocol §11).
    if k == reg_key(p, &m.mono_mode) || k == reg_key(p, &m.cue_solo) {
        return Vec::new();
    }
    let outputs = p.unit("output_fu");
    let flagging = [
        outputs,
        p.unit("monitor"),
        p.file.clock.as_ref().and_then(|c| p.unit(&c.selector.unit)),
        p.file.optical.as_ref().and_then(|o| p.unit(&o.reg.unit)),
    ];
    if !flagging.contains(&Some(r.unit())) {
        return Vec::new();
    }
    let index = flag_index(p, r.unit(), r.cn());
    let mut flags = vec![Flag { unit: r.unit(), cs: r.cs(), index }];
    if outputs == Some(r.unit()) {
        // The pair link repeats the write on the other side (protocol §9).
        flags.push(Flag { unit: r.unit(), cs: r.cs(), index: index ^ 1 });
    }
    // Tile 0 copies a dragged register back to storage with its flag.
    for (cause, effect) in dragged(p) {
        if cause == k
            && let Some((unit, cs, _)) = effect
        {
            flags.push(Flag { unit, cs, index: 0 });
        }
    }
    flags
}

/// After power-on storage holds Talk source 0 and tile 1 none, and a
/// write of the stored value is skipped (protocol §9): source 0 reaches
/// tile 1 only through none, a tick earlier.
pub(super) fn needs_none_first(p: &Profile, r: &Request) -> bool {
    Some(key_of(r)) == reg_key(p, &p.file.monitor.talkback_src) && r.data() == [0]
}

/// The routing half alone: for a card nothing of ours has touched since it
/// opened. The official app leaves the masters at 0x8000 after a power-up
/// (it never writes Main's) and the kernel's mixer may move them, but the
/// app always writes the routing, never in this order (protocol §12).
pub(super) fn power_on_routing(link: &mut Link) -> Result<bool, LinkError> {
    let p = link.profile().clone();
    let Some(out) = p.reg_opt(&p.file.routing.out_reg) else { return Ok(false) };
    let n = p.file.outputs.iter().map(|o| o.routing_cn.len()).sum::<usize>() as u8;
    for cn in 0..n {
        if link.send(&Request::get(out.unit, out.cs, cn, 1))?[0] != cn + 1 {
            return Ok(false);
        }
    }
    Ok(n > 0)
}

/// Has the card been through a power-on since our last write (protocol
/// §12)? Either half of the power-on shadow pattern is enough, because a
/// write of ours between the loss and this check may have broken the
/// other half. Our writes produce neither: no source plays output e from
/// code e + 1, and Main's master is held at 0 dB, never at 0x8000.
pub fn power_on_pattern(link: &mut Link) -> Result<bool, LinkError> {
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
