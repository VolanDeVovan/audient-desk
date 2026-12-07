//! What may be written: the registers the profile models, each with the
//! channels it covers and whether its code is verified. The list is built
//! once when the profile is parsed; the transport asks it for every SET,
//! the daemon for what the card has not received.

use super::{Caps, Profile, ProfileFile, RegDef, writable};
use crate::protocol::{Request, db_bytes};

/// A register that may be written, with the channels it covers.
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

/// One register definition of the file and the channels it is written on.
pub(super) struct Entry<'a> {
    pub def: &'a RegDef,
    pub cns: Vec<u8>,
    pub routing: bool,
    only: Option<Vec<u8>>,
}

/// Every register definition in the file with its channels: the one table
/// the write targets and [`Profile::reg_defs`] both come from, so a
/// register cannot be modelled and not be a target.
pub(super) fn entries<'a>(f: &'a ProfileFile) -> Vec<Entry<'a>> {
    let mut out = Vec::new();
    let mut push = |def: Option<&'a RegDef>, cns: Vec<u8>, routing: bool, only: Option<Vec<u8>>| {
        if let Some(def) = def {
            out.push(Entry { def, cns, routing, only });
        }
    };

    let cells = u8::try_from(f.inputs.len() * f.buses.len() * 2).unwrap_or(u8::MAX);
    push(f.matrix.as_ref(), (0..cells).collect(), false, None);
    let masters = |audible: bool| -> Vec<u8> {
        f.buses.iter().filter_map(|b| b.master.as_ref()).filter(|m| m.audible == audible).flat_map(|m| m.cn).collect()
    };
    push(f.bus_master.as_ref(), masters(true), false, None);
    // A master that is not one (Main's) is held at 0 dB: nothing else is
    // verified on it (protocol §3).
    let held = masters(false);
    if !held.is_empty() {
        push(f.bus_master.as_ref(), held, false, Some(db_bytes(0.0)));
    }
    push(f.routing.out_reg.as_ref(), f.outputs.iter().flat_map(|o| o.routing_cn.clone()).collect(), true, None);
    push(f.routing.rec_reg.as_ref(), (0..f.routing.rec.channels).collect(), true, None);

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
        push(def.as_ref(), vec![cn], false, None);
    }
    // Phones k sit on CN base + 2k; the pair repeats the write on CN + 1.
    for def in [&m.phones_level, &m.phones_mute] {
        let base = def.as_ref().and_then(|d| d.cn).unwrap_or(0);
        let cns = f.outputs.iter().filter_map(|o| o.phones_index).flat_map(|k| [base + 2 * k, base + 2 * k + 1]).collect();
        push(def.as_ref(), cns, false, None);
    }
    // Only the channels that have the switch: a verified register is
    // verified on those (the boost on Mic 1 and 2).
    let in_cns = |has: fn(&Caps) -> bool| f.inputs.iter().filter(|i| has(&i.caps)).filter_map(|i| i.input_fu_cn).collect();
    push(f.input_controls.polarity.as_ref(), in_cns(|c| c.polarity), false, None);
    push(f.input_controls.gain.as_ref(), in_cns(|c| c.boost), false, None);
    push(f.function_keys.reg.as_ref(), (0..f.function_keys.count).collect(), false, None);
    if let Some(o) = &f.optical {
        push(Some(&o.reg), vec![o.reg.cn.unwrap_or(0)], false, None);
    }
    if let Some(c) = &f.clock {
        push(Some(&c.selector), vec![c.selector.cn.unwrap_or(0)], false, None);
    }
    out
}

/// Every register definition in the file, each once.
#[cfg(test)]
pub(super) fn reg_defs(f: &ProfileFile) -> Vec<&RegDef> {
    let mut v: Vec<&RegDef> = entries(f).into_iter().map(|e| e.def).collect();
    // The bus masters make two targets from one definition.
    v.dedup_by(|a, b| std::ptr::eq(*a, *b));
    v
}

/// The write targets of a file.
pub(super) fn build(f: &ProfileFile) -> Vec<WriteTarget> {
    entries(f)
        .into_iter()
        .filter_map(|e| {
            let unit = f.entities.get(&e.def.unit)?.id;
            Some(WriteTarget { unit, cs: e.def.cs, cns: e.cns, writable: writable(&e.def.verified), routing: e.routing, only: e.only })
        })
        .collect()
}

impl Profile {
    #[cfg(test)]
    pub fn write_targets(&self) -> &[WriteTarget] {
        &self.targets
    }

    fn target(&self, req: &Request) -> Option<&WriteTarget> {
        self.targets.iter().find(|t| t.unit == req.unit() && t.cs == req.cs() && t.cns.contains(&req.cn()))
    }

    /// Is this SET on a register the profile models?
    pub fn is_write_target(&self, req: &Request) -> bool {
        self.target(req).is_some()
    }

    /// Is this SET a register and value the profile marks as verified?
    pub fn write_verified(&self, req: &Request) -> bool {
        let Some(target) = self.target(req) else { return false };
        if !target.writable {
            return false;
        }
        if target.routing {
            return req.data().first().is_some_and(|c| self.code_writable(*c));
        }
        target.only.as_ref().is_none_or(|v| *v == req.data())
    }

    /// The clock selector, the clock sources, the optical mode and the
    /// unit of the event read, which also holds the sample rate: `lab`
    /// writes none of them and its confirmation never reaches them
    /// (AGENTS.md rule 3). The daemon writes the clock selector and the
    /// optical mode as verified codes, under the rules of spec §6.6.
    pub fn lab_never(&self, req: &Request) -> bool {
        let f = &self.file;
        let roles =
            [f.clock.as_ref().map(|c| &c.selector.unit), f.optical.as_ref().map(|o| &o.reg.unit), f.events.as_ref().map(|e| &e.unit)];
        let units = roles.into_iter().flatten().filter_map(|role| self.unit(role));
        units.chain(f.clock_sources.iter().map(|c| c.id)).any(|u| u == req.unit())
    }
}
