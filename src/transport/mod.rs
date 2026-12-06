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
#[derive(Debug, Clone)]
pub struct Sent {
    pub request: Request,
    pub result: Result<(), String>,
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
    pub fn new(raw: Box<dyn RawTransport>, profile: Arc<Profile>, policy: Policy, gate: WriteGate) -> Result<Self, Refusal> {
        let interface = profile.interface().ok_or(Refusal::NothingAllowed)?;
        Ok(Self { raw, profile, policy, gate, interface, halted: None, halt_marker: None, history: VecDeque::new(), allow_once: None })
    }

    /// Persist a hang across restarts of the process: while the marker
    /// exists, the link starts stopped. Replugging the card removes the
    /// marker (spec §6.4), because the kernel gives it a new address.
    pub fn with_halt_marker(mut self, path: PathBuf) -> Self {
        if let Ok(text) = std::fs::read_to_string(&path) {
            self.halted = Some(text.trim().to_string());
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

    pub fn history(&self) -> impl Iterator<Item = &Sent> {
        self.history.iter()
    }

    /// Let exactly this request through once even if its code is not
    /// verified. The safe list and value ranges still apply.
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
        if req.dir == Dir::Set
            && self.gate == WriteGate::VerifiedOnly
            && self.allow_once.as_ref() != Some(req)
            && !write_verified(&self.profile, req)
        {
            return Err(Refusal::NotVerified);
        }
        Ok(())
    }

    /// Send one request. A GET returns exactly `req.len` bytes.
    pub fn send(&mut self, req: &Request) -> Result<Vec<u8>, LinkError> {
        self.check(req).map_err(LinkError::Refused)?;
        if self.allow_once.as_ref() == Some(req) {
            self.allow_once = None;
        }
        let setup = req.setup(self.interface);
        let result = match req.dir {
            Dir::Set => self.raw.control_out(setup, &req.data).map(|()| Vec::new()),
            Dir::Get | Dir::GetMem => self.raw.control_in(setup),
        };
        self.record(req, &result);
        match result {
            Ok(data) if req.dir != Dir::Set && data.len() != usize::from(req.len) => {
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

    fn halt(&mut self, why: String) {
        tracing::error!("card stopped responding: {why}; all requests to it are off until it is replugged");
        if let Some(path) = &self.halt_marker {
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let _ = std::fs::write(path, &why);
        }
        self.halted = Some(why);
    }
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
    true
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
}

pub fn write_targets(profile: &Profile) -> Vec<WriteTarget> {
    let f = &profile.file;
    let mut out = Vec::new();
    let mut push = |def: &Option<crate::profile::RegDef>, cns: Vec<u8>, routing: bool| {
        if let Some(d) = def
            && let Some(unit) = profile.unit(&d.unit)
        {
            out.push(WriteTarget { unit, cs: d.cs, cns, writable: writable(&d.verified), routing });
        }
    };
    let cells = (f.inputs.len() * f.buses.len() * 2) as u8;
    push(&f.matrix, (0..cells).collect(), false);
    push(&f.bus_master, f.buses.iter().filter_map(|b| b.master.as_ref()).flat_map(|m| m.cn).collect(), false);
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
    let in_cns: Vec<u8> = f.inputs.iter().filter_map(|i| i.input_fu_cn).collect();
    push(&f.input_controls.polarity, in_cns.clone(), false);
    push(&f.input_controls.gain, in_cns, false);
    push(&f.function_keys.reg, (0..f.function_keys.count).collect(), false);
    if let Some(o) = &f.optical {
        push(&Some(o.reg.clone()), vec![o.reg.cn.unwrap_or(0)], false);
    }
    out
}

#[cfg(test)]
mod tests;
