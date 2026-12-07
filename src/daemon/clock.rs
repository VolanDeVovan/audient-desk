//! The clock as the card reports it and the rule that follows it (spec §6.6).

use std::collections::BTreeMap;

use crate::desk::Desk;
use crate::device::Reading;
use crate::ipc::ClockStatus;
use crate::profile::{self, Profile};
use crate::protocol::Request;

/// The clock as last read: selector pin, and rate and validity by source unit.
#[derive(Default)]
pub(super) struct ClockSeen {
    pub(super) pin: Option<u8>,
    /// The optical mode the card holds, as last read or written.
    pub(super) optical_mode: Option<u8>,
    pub(super) rate: BTreeMap<u8, u32>,
    pub(super) valid: BTreeMap<u8, bool>,
}

/// The clock selector register and its two values.
pub(super) fn selector(p: &Profile) -> Option<((u8, u8, u8), u8, u8)> {
    let c = p.file.clock.as_ref()?;
    let r = p.reg(&c.selector)?;
    Some(((r.unit, r.cs, r.cn), c.internal, c.optical))
}

/// The optical mode resets the receiver: it is written only with the
/// selector on Internal (protocol §6), so Internal goes just ahead of it.
/// The clock rule selects Optical again once the input is valid.
pub(super) fn guard_optical(p: &Profile, clock: &mut ClockSeen, reqs: &mut Vec<Request>) {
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
pub(super) fn interface_rate(p: &Profile, c: &ClockSeen) -> Option<u32> {
    c.rate.get(&p.file.clock_sources.first()?.id.get()?).copied()
}

/// The optical clock source: valid, and its rate.
pub(super) fn optical_seen(p: &Profile, c: &ClockSeen) -> (bool, u32) {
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
pub(super) fn talkback_lost(p: &Profile, d: &Desk, rate: Option<u32>) -> Option<String> {
    let k = d.monitor.talkback_source.as_ref()?;
    let slot = p.file.inputs.iter().filter(|i| i.kind == profile::InputKind::Digital).position(|i| &i.key == k)?;
    (slot >= digital_inputs(d.optical, rate)).then(|| k.clone())
}

/// The clock as shown (spec §6.6): the selector names what may drive the
/// clock; Optical drives it only while its input is valid.
pub(super) fn clock_status(p: &Profile, c: &ClockSeen, preferred: crate::desk::Clock) -> Option<ClockStatus> {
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

pub(super) fn take_clock(c: &mut ClockSeen, readings: &[Reading]) {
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
