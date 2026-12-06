//! Every request to a card goes through [`Link`]. It checks the safe list,
//! the verification status of the code and the value range, and stops all
//! traffic after the first timeout (protocol §3).

pub mod usb;

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;

use crate::profile::Refusal;
use crate::profile::{Profile, writable};
use crate::protocol::{Dir, Request, Setup};

/// The raw USB side: a real device or the simulator. It sends whatever it
/// is given, so nothing but [`Link`] may call it.
pub trait RawTransport: Send {
    fn control_in(&mut self, setup: Setup) -> Result<Vec<u8>, UsbError>;
    fn control_out(&mut self, setup: Setup, data: &[u8]) -> Result<(), UsbError>;
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum UsbError {
    #[error("timeout")]
    Timeout,
    #[error("stall")]
    Stall,
    #[error("device disconnected")]
    Disconnected,
    #[error("protocol error")]
    Fault,
    #[error("{0}")]
    Other(String),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LinkError {
    #[error("refused: {0}")]
    Refused(Refusal),
    #[error("usb: {0}")]
    Usb(UsbError),
    #[error("short answer: {got} of {want} bytes")]
    Short { want: u16, got: usize },
}

impl LinkError {
    pub fn is_disconnect(&self) -> bool {
        matches!(self, LinkError::Usb(UsbError::Disconnected))
    }
}

/// What the profile and firmware allow on this card at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Policy {
    /// Profile verified, firmware tested: the full safe list.
    Full,
    /// Read-only: only the meter blocks (spec §5.4).
    MetersOnly,
    /// No safe list for this model or firmware: nothing at all.
    Nothing,
}

/// Which SETs pass beyond the safe list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteGate {
    /// The real card: only registers and codes verified on hardware.
    VerifiedOnly,
    /// The simulator: every register the profile knows. Only the simulated
    /// bus hands this out.
    Simulated,
}

/// One request that went on the wire, for the record after a hang.
struct Sent {
    request: Request,
    result: Result<(), String>,
}

pub struct Link {
    raw: Box<dyn RawTransport>,
    profile: Arc<Profile>,
    policy: Policy,
    gate: WriteGate,
    interface: u8,
    halted: Option<String>,
    halt_marker: Option<PathBuf>,
    history: VecDeque<Sent>,
    /// A single unverified SET the lab operator confirmed in the terminal.
    allow_once: Option<Request>,
}

const HISTORY: usize = 64;

impl Link {
    /// A link to a real card: only codes verified on hardware are written.
    pub fn new(raw: Box<dyn RawTransport>, profile: Arc<Profile>, policy: Policy) -> Result<Self, Refusal> {
        Self::build(raw, profile, policy, WriteGate::VerifiedOnly)
    }

    /// A link to the simulator, which takes every register of the profile.
    /// The type keeps this gate away from real cards.
    pub fn simulated(raw: crate::sim::SimTransport, profile: Arc<Profile>, policy: Policy) -> Result<Self, Refusal> {
        Self::build(Box::new(raw), profile, policy, WriteGate::Simulated)
    }

    pub fn gate(&self) -> WriteGate {
        self.gate
    }

    fn build(raw: Box<dyn RawTransport>, profile: Arc<Profile>, policy: Policy, gate: WriteGate) -> Result<Self, Refusal> {
        let interface = profile.interface().ok_or(Refusal::NothingAllowed)?;
        Ok(Self { raw, profile, policy, gate, interface, halted: None, halt_marker: None, history: VecDeque::new(), allow_once: None })
    }

    /// Persist a hang across restarts of the process: while the marker
    /// exists, the link starts stopped. The marker is named after the bus
    /// address of this plug-in of the card; markers of cards no longer on
    /// the bus are removed by [`crate::runtime::clear_stale_halt_markers`].
    pub fn with_halt_marker(mut self, path: PathBuf) -> Self {
        // The first line is the reason; the requests sent before follow.
        if let Ok(text) = std::fs::read_to_string(&path) {
            self.halted = Some(text.lines().next().unwrap_or_default().trim().to_string());
        }
        self.halt_marker = Some(path);
        self
    }

    pub fn profile(&self) -> &Arc<Profile> {
        &self.profile
    }

    pub fn policy(&self) -> Policy {
        self.policy
    }

    pub fn halted(&self) -> Option<&str> {
        self.halted.as_deref()
    }

    /// Let exactly the next request through even if its code is not
    /// verified, when it is the same request. Only registers the profile
    /// models qualify; clock, rate, optical mode and the other registers
    /// in [`never_on_real_card`] never do. The safe list and value ranges
    /// still apply.
    pub fn allow_unverified_once(&mut self, req: Request) {
        self.allow_once = Some(req);
    }

    /// Decide whether a request may go on the wire, without sending it.
    pub fn check(&self, req: &Request) -> Result<(), Refusal> {
        if self.halted.is_some() {
            return Err(Refusal::Halted);
        }
        match self.policy {
            Policy::Nothing => return Err(Refusal::NothingAllowed),
            Policy::MetersOnly if req.dir != Dir::GetMem => return Err(Refusal::MetersOnly),
            _ => {}
        }
        if self.profile.safe.is_empty() {
            return Err(Refusal::NothingAllowed);
        }
        self.profile.safe.check(req)?;
        if req.dir == Dir::Set && self.gate == WriteGate::VerifiedOnly && !write_verified(&self.profile, req) {
            // A `lab` confirmation lets one unverified write through, but
            // never one that changes the clock, the rate or the optical mode
            // (AGENTS.md rule 3).
            let confirmed = self.allow_once.as_ref() == Some(req) && is_write_target(&self.profile, req) && !never_on_real_card(req);
            if !confirmed {
                return Err(Refusal::NotVerified);
            }
        }
        Ok(())
    }

    /// Send one request. A GET returns exactly `req.len` bytes.
    pub fn send(&mut self, req: &Request) -> Result<Vec<u8>, LinkError> {
        let checked = self.check(req);
        // A confirmation covers the very next request only.
        self.allow_once = None;
        checked.map_err(LinkError::Refused)?;
        let setup = req.setup(self.interface);
        let result = match req.dir {
            Dir::Set => self.raw.control_out(setup, &req.data).map(|()| Vec::new()),
            Dir::Get | Dir::GetMem => self.raw.control_in(setup),
        };
        self.record(req, &result);
        match result {
            Ok(data) if req.dir != Dir::Set && data.len() != usize::from(req.len) => {
                // A request from the list is answered in full. A short or
                // empty data stage is how the zero-length hang looks from
                // the host (protocol §3, mechanism 2).
                self.halt(format!("short answer ({} of {} bytes) to {req}", data.len(), req.len));
                Err(LinkError::Short { want: req.len, got: data.len() })
            }
            Ok(data) => Ok(data),
            Err(UsbError::Disconnected) => Err(LinkError::Usb(UsbError::Disconnected)),
            Err(e) => {
                // A request from the safe list is answered at once. Anything
                // else means the control thread may be stuck: stop now.
                self.halt(format!("{e} on {req}"));
                Err(LinkError::Usb(e))
            }
        }
    }

    fn record(&mut self, req: &Request, result: &Result<Vec<u8>, UsbError>) {
        if self.history.len() == HISTORY {
            self.history.pop_front();
        }
        self.history.push_back(Sent { request: req.clone(), result: result.as_ref().map(|_| ()).map_err(|e| e.to_string()) });
    }

    /// Stop for good, and leave the record AGENTS.md rule 4 asks for: the
    /// requests that went out before the one that was not answered, oldest
    /// first, in the log and in the halt marker.
    fn halt(&mut self, why: String) {
        tracing::error!("card stopped responding: {why}; all requests to it are off until it is replugged");
        let sent: Vec<String> = self
            .history
            .iter()
            .map(|s| match &s.result {
                Ok(()) => format!("{} ok", s.request),
                Err(e) => format!("{} {e}", s.request),
            })
            .collect();
        tracing::error!("the last {} requests sent, oldest first:\n{}", sent.len(), sent.join("\n"));
        if let Some(path) = &self.halt_marker {
            let text = format!("{why}\n{}\n", sent.join("\n"));
            let written = path.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| std::fs::write(path, text));
            if let Err(e) = written {
                tracing::error!("could not record the stop in {}: {e}", path.display());
            }
        }
        self.halted = Some(why);
    }
}

/// Clock source, sample rate, optical mode, the mixer input selector and
/// the line-output and input volume shadows: a `lab` confirmation never
/// reaches them (AGENTS.md rule 3). The daemon writes the clock selector and
/// the optical mode as verified codes, under the rules of spec §6.6.
pub fn never_on_real_card(req: &Request) -> bool {
    matches!(req.unit, 0x01 | 0x28 | 0x29 | 0x2c | 0x32)
        || (req.unit == 0x3e && req.cs != 6)
        || (req.unit == 0x0a && req.cn <= 4)
        || (req.unit == 0x0b && matches!(req.cs, 1 | 2))
}

fn is_write_target(profile: &Profile, req: &Request) -> bool {
    write_targets(profile).iter().any(|t| t.unit == req.unit && t.cs == req.cs && t.cns.contains(&req.cn))
}

/// Is this SET a register and value the profile marks as verified?
pub fn write_verified(profile: &Profile, req: &Request) -> bool {
    let Some(target) = write_targets(profile).into_iter().find(|t| t.unit == req.unit && t.cs == req.cs && t.cns.contains(&req.cn)) else {
        return false;
    };
    if !target.writable {
        return false;
    }
    if target.routing {
        return req.data.first().is_some_and(|c| profile.code_writable(*c));
    }
    target.only.as_ref().is_none_or(|v| *v == req.data)
}

/// A register the daemon may write, with the channels it covers.
#[derive(Debug, Clone)]
pub struct WriteTarget {
    pub unit: u8,
    pub cs: u8,
    pub cns: Vec<u8>,
    pub writable: bool,
    /// The value is a routing code with its own verification status.
    pub routing: bool,
    /// The one value verified for it; any other is an unverified write.
    pub only: Option<Vec<u8>>,
}

pub fn write_targets(profile: &Profile) -> Vec<WriteTarget> {
    let f = &profile.file;
    let mut out = Vec::new();
    let mut push = |def: &Option<crate::profile::RegDef>, cns: Vec<u8>, routing: bool| {
        if let Some(d) = def
            && let Some(unit) = profile.unit(&d.unit)
        {
            out.push(WriteTarget { unit, cs: d.cs, cns, writable: writable(&d.verified), routing, only: None });
        }
    };
    let cells = u8::try_from(f.inputs.len() * f.buses.len() * 2).unwrap_or(u8::MAX);
    push(&f.matrix, (0..cells).collect(), false);
    let masters = |audible: bool| -> Vec<u8> {
        f.buses.iter().filter_map(|b| b.master.as_ref()).filter(|m| m.audible == audible).flat_map(|m| m.cn).collect()
    };
    push(&f.bus_master, masters(true), false);
    let held = masters(false);
    if !held.is_empty() {
        push(&f.bus_master, held.clone(), false);
    }
    push(&f.routing.out_reg, f.outputs.iter().flat_map(|o| o.channels().to_vec()).collect(), true);
    push(&f.routing.rec_reg, (0..f.routing.rec.channels).collect(), true);
    let m = &f.monitor;
    for def in [
        &m.level,
        &m.cut,
        &m.dim,
        &m.dim_depth,
        &m.alt,
        &m.alt_trim,
        &m.mono,
        &m.mono_mode,
        &m.polarity,
        &m.talkback,
        &m.talkback_src,
        &m.cue_solo,
    ] {
        let cn = def.as_ref().and_then(|d| d.cn).unwrap_or(0);
        push(def, vec![cn], false);
    }
    // Phones k sit on CN base + 2k; the pair repeats the write on CN + 1.
    for def in [&m.phones_level, &m.phones_mute] {
        let base = def.as_ref().and_then(|d| d.cn).unwrap_or(0);
        let cns = f.outputs.iter().filter_map(|o| o.phones_index).flat_map(|k| [base + 2 * k, base + 2 * k + 1]).collect();
        push(def, cns, false);
    }
    // Only the channels that have the switch: a verified register is
    // verified on those (the boost on Mic 1 and 2).
    let in_cns = |has: fn(&crate::profile::Caps) -> bool| f.inputs.iter().filter(|i| has(&i.caps)).filter_map(|i| i.input_fu_cn).collect();
    push(&f.input_controls.polarity, in_cns(|c| c.polarity.get() == Some(true)), false);
    push(&f.input_controls.gain, in_cns(|c| c.boost), false);
    push(&f.function_keys.reg, (0..f.function_keys.count).collect(), false);
    if let Some(o) = &f.optical {
        push(&Some(o.reg.clone()), vec![o.reg.cn.unwrap_or(0)], false);
    }
    if let Some(c) = &f.clock {
        push(&Some(c.selector.clone()), vec![c.selector.cn.unwrap_or(0)], false);
    }
    // A master that is not one (Main's) is held at 0 dB: nothing else is
    // verified on it (protocol §3).
    let master = f.bus_master.as_ref().map(|d| (profile.unit(&d.unit), d.cs));
    if let Some(t) = out.iter_mut().find(|t| !held.is_empty() && t.cns == held && master == Some((Some(t.unit), t.cs))) {
        t.only = Some(crate::protocol::db_bytes(0.0));
    }
    out
}

#[cfg(test)]
mod tests;
