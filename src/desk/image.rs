//! The desk as register writes (protocol §7–§9) and the write order of
//! spec §6.2.

use std::collections::BTreeMap;

use super::{Desk, OFF_DB, OutSource, SEND_MAX_DB, Side};
use crate::profile::{BusKind, InputKind, OutKind, Profile};
use crate::protocol::{Request, db_bytes};

/// Write phases, in the order a full write sends them (spec §6.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Phase {
    /// Mute speakers on before anything else.
    MuteOn,
    /// In a full write every master goes to −∞ first: the card may route a
    /// line output to a mix past the knob, which Mute speakers does not
    /// cover, and the masters come back only after the routing.
    MastersOff,
    Matrix,
    /// The cells of a mix with no audible master (Main): in a full write
    /// they go to −∞ with the masters and come back after the routing, so
    /// the new mix is never heard through the old routing (headphones are
    /// not under Mute speakers). In a diff they are ordinary cells.
    MatrixFaded,
    Masters,
    Routing,
    /// Record routing straight after the output routing: the recording must
    /// not carry a rising mix through its old routing.
    Record,
    /// Monitor polarity before mono: turning it off puts back the mono it
    /// found (protocol §9), which must not overrule the desk's mono.
    Polarity,
    /// Turning mono on, its mode goes first: Stereo to Left must not pass
    /// through the sum. Turning it off, the mode follows mono.
    MonoMode,
    /// The monitor section and the inputs before anything rises: Listen,
    /// mono and boost shape what the rising mix sounds like.
    Monitor,
    /// The talkback source and Talk: before a Quieter that goes off, which
    /// Talk's end would otherwise set back on (protocol §9).
    Talkback,
    Inputs,
    /// In a diff, a master that goes up is written after the routing: an
    /// output leaving a mix that bypasses the knob must not play it louder
    /// for the moment between the two writes.
    MastersUp,
    /// Likewise a matrix cell that goes up: after the masters came down
    /// and the outputs moved, so a preset that trades send level for
    /// master level never plays both high for a moment.
    MatrixUp,
    /// Mute speakers back to the saved value.
    MuteRestore,
}

/// One register and the bytes it should hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Key {
    pub unit: u8,
    pub cs: u8,
    pub cn: u8,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Image {
    pub regs: BTreeMap<Key, (Phase, Vec<u8>)>,
    /// The mono and mono mode registers, rewritten after a polarity change.
    mono: Option<(Key, Key)>,
    /// Talk and Quieter: Quieter is written again after Talk.
    talk: Option<(Key, Key)>,
}

impl Image {
    fn put(&mut self, phase: Phase, unit: u8, cs: u8, cn: u8, data: Vec<u8>) {
        self.regs.insert(Key { unit, cs, cn }, (phase, data));
    }

    /// Requests for every register, in write order.
    pub fn full(&self, cut_saved: Option<(u8, bool)>) -> Vec<Request> {
        let mut v: Vec<(Phase, Request)> = Vec::new();
        for (k, (ph, d)) in &self.regs {
            if matches!(ph, Phase::Masters | Phase::MatrixFaded) {
                v.push((Phase::MastersOff, Request::set(k.unit, k.cs, k.cn, db_bytes(OFF_DB))));
                v.push((Phase::MastersUp, Request::set(k.unit, k.cs, k.cn, d.clone())));
            } else {
                v.push((*ph, Request::set(k.unit, k.cs, k.cn, d.clone())));
            }
        }
        if let Some((unit, cut)) = cut_saved {
            v.retain(|(_, r)| !(r.unit == unit && r.cs == CUT_CS));
            // First of all: the worker knows the lead-in by its place.
            v.insert(0, (Phase::MuteOn, Request::set(unit, CUT_CS, 0, vec![1])));
            v.push((Phase::MuteRestore, Request::set(unit, CUT_CS, 0, vec![u8::from(cut)])));
        }
        self.then_quieter(&mut v);
        v.sort_by_key(|(ph, _)| *ph);
        v.into_iter().map(|(_, r)| r).collect()
    }

    /// Talk off puts back the Quieter it saved when it went on (protocol
    /// §9): with a write of Talk, Quieter is written again after it.
    fn then_quieter(&self, v: &mut Vec<(Phase, Request)>) {
        let Some((talk, dim)) = self.talk else { return };
        let is = |r: &Request, k: Key| (r.unit, r.cs, r.cn) == (k.unit, k.cs, k.cn);
        if v.iter().any(|(_, r)| is(r, talk))
            && !v.iter().any(|(ph, r)| *ph == Phase::MuteRestore && is(r, dim))
            && let Some((_, d)) = self.regs.get(&dim)
        {
            v.push((Phase::MuteRestore, Request::set(dim.unit, dim.cs, dim.cn, d.clone())));
        }
    }

    /// Requests for what changed from `old`, in write order.
    pub fn diff(&self, old: &Image) -> Vec<Request> {
        // Polarity off puts back the mono it saved (protocol §9): after a
        // change of it, mono and its mode are written again whatever the
        // image says they were.
        let polarity = self.regs.iter().find(|(_, (ph, _))| *ph == Phase::Polarity).map(|(k, _)| *k);
        let relisten = polarity.is_some_and(|k| old.regs.get(&k) != self.regs.get(&k));
        let mono = |k: &Key| relisten && self.mono.is_some_and(|(m, mode)| *k == m || *k == mode);
        let mut v: Vec<(Phase, Request)> = self
            .regs
            .iter()
            .filter(|(k, (_, d))| mono(k) || old.regs.get(k).is_none_or(|(_, od)| od != d))
            .map(|(k, (ph, d))| {
                let up = old.regs.get(k).is_some_and(|(_, od)| level(d) > level(od));
                let ph = match ph {
                    Phase::Masters if up => Phase::MastersUp,
                    Phase::Matrix | Phase::MatrixFaded if up => Phase::MatrixUp,
                    Phase::MatrixFaded => Phase::Matrix,
                    other => *other,
                };
                (ph, Request::set(k.unit, k.cs, k.cn, d.clone()))
            })
            .collect();
        self.then_quieter(&mut v);
        v.sort_by_key(|(ph, _)| *ph);
        v.into_iter().map(|(_, r)| r).collect()
    }

    pub fn get(&self, unit: u8, cs: u8, cn: u8) -> Option<&[u8]> {
        self.regs.get(&Key { unit, cs, cn }).map(|(_, d)| d.as_slice())
    }
}

const CUT_CS: u8 = 0x04;

/// A level register's value, for comparing louder and quieter.
fn level(d: &[u8]) -> i16 {
    d.get(..2).map(|b| i16::from_le_bytes([b[0], b[1]])).unwrap_or(i16::MIN)
}

/// The app's pan law (protocol §7), p ∈ [0, 1], in dB.
pub fn pan_law(p: f32) -> (f32, f32) {
    let p = p.clamp(0.0, 1.0);
    let k = 2.0 - 4.0 * 10f32.powf(-0.3);
    let to_db = |lin: f32| if lin <= 0.0 { OFF_DB } else { 20.0 * lin.log10() };
    (to_db((1.0 - p) * (1.0 - k * p)), to_db(p * (1.0 - k * (1.0 - p))))
}

/// Level plus a pan or balance gain; a −∞ gain stays −∞ whatever the level.
fn cell(level: f32, gain: f32) -> f32 {
    if gain <= OFF_DB || level + gain <= OFF_DB { OFF_DB } else { (level + gain).clamp(OFF_DB, SEND_MAX_DB) }
}

/// Matrix cells (L, R column) of one input row in one mix.
pub fn send_cells(desk: &Desk, p: &Profile, input: &str, mix: usize) -> (f32, f32) {
    if !desk.audible(p, input, mix) {
        return (OFF_DB, OFF_DB);
    }
    let lead = desk.leader(p, input);
    let s = desk.inputs[desk.input_idx(lead).unwrap()].sends[mix];
    let pos = (s.pan + 1.0) / 2.0;
    match desk.pair_of(p, input) {
        Some((pair, left)) if pair.stereo && !pair.sum_to_mono => {
            // Balance: attenuate the far side, never boost the near one.
            let (bl, br) = pan_law(pos);
            let (cl, cr) = pan_law(0.5);
            if left {
                (cell(s.level, if bl <= OFF_DB { OFF_DB } else { (bl - cl).min(0.0) }), OFF_DB)
            } else {
                (OFF_DB, cell(s.level, if br <= OFF_DB { OFF_DB } else { (br - cr).min(0.0) }))
            }
        }
        _ => {
            let (l, r) = pan_law(pos);
            (cell(s.level, l), cell(s.level, r))
        }
    }
}

/// Output routing codes of one output for a source; `None` when the
/// profile has no code for it.
pub fn out_codes(p: &Profile, output: &str, source: &OutSource) -> Option<Vec<u8>> {
    let o = p.output(output)?;
    let r = &p.file.routing.out;
    let n = o.channels().len();
    let pair = |c: [u8; 2]| -> Vec<u8> { (0..n).map(|i| c[i % 2]).collect() };
    match source {
        OutSource::Mix(m) => {
            let bus = p.bus(m)?;
            match bus.kind {
                BusKind::Main => {
                    let c = match (o.kind, o.monitor_role) {
                        (OutKind::Line, crate::profile::MonitorRole::Alt) => r.alt?,
                        (OutKind::Line, _) => r.main.line?,
                        (OutKind::Phones, _) => r.main.phones?,
                        (OutKind::Digital, _) => r.main.digital?,
                    };
                    Some(pair(c))
                }
                _ => Some(pair(*r.cue.get(m)?)),
            }
        }
        OutSource::Direct(pk) => {
            let pdef = p.file.pairs.iter().find(|x| &x.key == pk)?;
            let l = p.input(&pdef.inputs[0])?;
            let rr = p.input(&pdef.inputs[1])?;
            if l.kind != InputKind::Daw {
                return None;
            }
            Some(pair([l.source_code.get()?, rr.source_code.get()?]))
        }
        OutSource::Sides(l, rr) => {
            if n != 2 {
                return None;
            }
            let main = match (o.kind, o.monitor_role) {
                (OutKind::Line, crate::profile::MonitorRole::Alt) => r.alt?,
                (OutKind::Line, _) => r.main.line?,
                (OutKind::Phones, _) => r.main.phones?,
                (OutKind::Digital, _) => r.main.digital?,
            };
            let code = |side: &Side, k: usize| -> Option<u8> {
                match side {
                    Side::Main => Some(main[k]),
                    Side::Mono(m) => r.mono_sum.get(m).copied(),
                    Side::Channel(c) => p.input(c).filter(|i| i.kind == InputKind::Daw)?.source_code.get(),
                }
            };
            Some(vec![code(l, 0)?, code(rr, 1)?])
        }
    }
}

/// The cue solo value that plays this mix (protocol §9): 1 for the first
/// cue, 2 for the second.
pub fn solo_code(p: &Profile, mix: &str) -> Option<u8> {
    let k = p.file.buses.iter().filter(|b| b.kind == BusKind::Cue).position(|b| b.key == mix)?;
    u8::try_from(k + 1).ok().filter(|v| *v <= 2)
}

/// Record routing codes per channel.
pub fn rec_codes(p: &Profile, desk: &Desk) -> Vec<Option<u8>> {
    let r = &p.file.routing.rec;
    let mut codes = vec![None; usize::from(r.channels)];
    // Channels in front of the loopback carry the hardware inputs in order.
    let hw: Vec<u8> = p.file.inputs.iter().filter(|i| i.kind != InputKind::Daw).filter_map(|i| i.source_code.get()).collect();
    let lb = r.loopback_cn.map(|c| [usize::from(c[0]), usize::from(c[1])]);
    let mut k = 0;
    for (ch, slot) in codes.iter_mut().enumerate() {
        if lb.is_some_and(|l| l.contains(&ch)) {
            continue;
        }
        *slot = hw.get(k).copied();
        k += 1;
    }
    if let Some(l) = lb {
        let pair = match &desk.loopback {
            // "Mics only": the card has no silent code (0xff plays a
            // constant −12 dBFS, protocol §8), so the channels keep Main and
            // the PipeWire node of the pair is muted instead (spec §7).
            None => r.main,
            Some(m) => match p.bus(m).map(|b| b.kind) {
                Some(BusKind::Main) => r.main,
                Some(_) => r.cue.get(m).copied(),
                // A Computer pair, straight from playback.
                None => computer_pair_codes(p, m),
            },
        };
        if let Some(c) = pair {
            codes[l[0]] = Some(c[0]);
            codes[l[1]] = Some(c[1]);
        }
    }
    codes
}

/// The source codes of a Computer pair, left and right.
pub fn computer_pair_codes(p: &Profile, pair: &str) -> Option<[u8; 2]> {
    let x = p.file.pairs.iter().find(|x| x.key == pair)?;
    let code = |k: &String| p.input(k).filter(|i| i.kind == InputKind::Daw).and_then(|i| i.source_code.get());
    Some([code(x.inputs.first()?)?, code(x.inputs.get(1)?)?])
}

/// The image of a desk over what the card holds. "Mics only" mutes the
/// PipeWire node and leaves the loopback channels as they were: switching
/// them to Main would play Main into a recording before the asynchronous
/// node mute lands.
pub fn build_over(p: &Profile, desk: &Desk, old: Option<&Image>) -> Image {
    let mut img = build(p, desk);
    if desk.loopback.is_none()
        && let (Some(old), Some(reg), Some(lb)) = (old, p.reg_opt(&p.file.routing.rec_reg), p.file.routing.rec.loopback_cn)
    {
        for cn in lb {
            if let Some(d) = old.get(reg.unit, reg.cs, cn) {
                img.put(Phase::Record, reg.unit, reg.cs, cn, d.to_vec());
            }
        }
    }
    img
}

/// The register image of a desk. Monitor level and phones volume are not
/// in it: the knob owns them and a restore never writes them (spec §6.2).
pub fn build(p: &Profile, desk: &Desk) -> Image {
    let f = &p.file;
    let mut img = Image::default();
    let ncols = f.buses.len() * 2;

    if let Some(reg) = p.reg_opt(&f.matrix) {
        for (row, input) in f.inputs.iter().enumerate() {
            for (mix, bus) in f.buses.iter().enumerate() {
                let (l, r) = send_cells(desk, p, &input.key, mix);
                let ph = if bus.master.as_ref().is_some_and(|m| m.audible) { Phase::Matrix } else { Phase::MatrixFaded };
                for (col, db) in [(bus.columns[0], l), (bus.columns[1], r)] {
                    let cn = (row * ncols) as u8 + col;
                    img.put(ph, reg.unit, reg.cs, cn, db_bytes(db));
                }
            }
        }
    }

    if let Some(reg) = p.reg_opt(&f.bus_master) {
        for (mix, bus) in f.buses.iter().enumerate() {
            if let Some(m) = &bus.master {
                // Main's master is held at 0 dB and written only so (spec
                // §6.2): Main fades by its cells, never by a master to −∞.
                let (ph, db) = if m.audible { (Phase::Masters, desk.mixes[mix].master.clamp(OFF_DB, 0.0)) } else { (Phase::Matrix, 0.0) };
                for cn in m.cn {
                    img.put(ph, reg.unit, reg.cs, cn, db_bytes(db));
                }
            }
        }
    }

    if let Some(reg) = p.reg_opt(&f.routing.out_reg) {
        for o in &desk.outputs {
            let Some(def) = p.output(&o.key) else { continue };
            if let Some(codes) = out_codes(p, &o.key, &o.source) {
                for (cn, code) in def.channels().iter().zip(codes) {
                    img.put(Phase::Routing, reg.unit, reg.cs, *cn, vec![code]);
                }
            }
        }
    }

    if let Some(reg) = p.reg_opt(&f.routing.rec_reg) {
        for (cn, code) in rec_codes(p, desk).into_iter().enumerate() {
            if let Some(code) = code {
                img.put(Phase::Record, reg.unit, reg.cs, cn as u8, vec![code]);
            }
        }
    }

    let m = &f.monitor;
    let mon = &desk.monitor;
    let bool8 = |b: bool| vec![u8::from(b)];
    let put_reg = |img: &mut Image, def: &Option<crate::profile::RegDef>, data: Vec<u8>, phase: Phase| {
        if let Some(r) = p.reg_opt(def) {
            img.put(phase, r.unit, r.cs, r.cn, data);
        }
    };
    // What makes quieter goes first and what makes louder last.
    let quieter_first = |on: bool| if on { Phase::MuteOn } else { Phase::MuteRestore };
    put_reg(&mut img, &m.cut, bool8(mon.cut), quieter_first(mon.cut));
    // Talk turns Quieter on and its end puts back what was before (protocol
    // §9): talkback goes before Quieter, so the model has the last word.
    let dim = mon.dim_applied();
    put_reg(&mut img, &m.dim, bool8(dim), quieter_first(dim));
    put_reg(&mut img, &m.dim_depth, db_bytes(mon.dim_depth.clamp(OFF_DB, 0.0)), Phase::Monitor);
    put_reg(&mut img, &m.alt, bool8(mon.alt), Phase::Monitor);
    put_reg(&mut img, &m.alt_trim, db_bytes(mon.alt_trim.clamp(super::ALT_TRIM.0, super::ALT_TRIM.1)), Phase::Monitor);
    let (polarity, mono, mode) = mon.listen.registers();
    put_reg(&mut img, &m.polarity, bool8(polarity), Phase::Polarity);
    put_reg(&mut img, &m.mono, bool8(mono), Phase::Monitor);
    put_reg(&mut img, &m.mono_mode, vec![mode], if mono { Phase::MonoMode } else { Phase::Monitor });
    let key = |d: crate::profile::Reg| Key { unit: d.unit, cs: d.cs, cn: d.cn };
    if let (Some(a), Some(b)) = (p.reg_opt(&m.mono), p.reg_opt(&m.mono_mode)) {
        img.mono = Some((key(a), key(b)));
    }
    if let (Some(a), Some(b)) = (p.reg_opt(&m.talkback), p.reg_opt(&m.dim)) {
        img.talk = Some((key(a), key(b)));
    }
    let tb_code = mon.talkback_source.as_deref().and_then(|k| p.input(k)).and_then(|i| i.source_code.get()).unwrap_or(0xff);
    // The source in the phase before Talk: a Talk with no source yet would
    // open the gate of whatever source was last set.
    put_reg(&mut img, &m.talkback_src, vec![tb_code], Phase::Monitor);
    put_reg(&mut img, &m.talkback, bool8(mon.talkback), Phase::Talkback);
    let solo = mon.solo.as_deref().and_then(|k| solo_code(p, k)).unwrap_or(0);
    put_reg(&mut img, &m.cue_solo, vec![solo], Phase::Monitor);
    if let Some(r) = p.reg_opt(&m.phones_mute) {
        for k in f.outputs.iter().filter_map(|o| o.phones_index) {
            // Headphones are not under Mute speakers: a mute comes first and
            // an unmute last, as Mute speakers does.
            let ph = quieter_first(mon.phones_mute);
            img.put(ph, r.unit, r.cs, r.cn + 2 * k, bool8(mon.phones_mute));
        }
    }
    if let Some(r) = p.reg_opt(&f.function_keys.reg) {
        for (k, fk) in desk.fkeys.iter().enumerate() {
            let code = f.function_keys.codes.get(fk.key()).copied().unwrap_or(-1);
            img.put(Phase::Inputs, r.unit, r.cs, k as u8, code.to_le_bytes().to_vec());
        }
    }
    if let Some(o) = &f.optical
        && let Some(r) = p.reg(&o.reg)
    {
        let v = match desk.optical {
            super::Optical::Adat => o.adat,
            super::Optical::Spdif => o.spdif,
        };
        img.put(Phase::Inputs, r.unit, r.cs, r.cn, vec![v, 0, 0, 0]);
    }
    for input in &f.inputs {
        let Some(cn) = input.input_fu_cn else { continue };
        let Some(st) = desk.inputs.iter().find(|i| i.key == input.key) else { continue };
        if input.caps.polarity.get() == Some(true)
            && let Some(r) = p.reg_opt(&f.input_controls.polarity)
        {
            img.put(Phase::Inputs, r.unit, r.cs, cn, bool8(st.polarity));
        }
        if input.caps.boost
            && let Some(r) = p.reg_opt(&f.input_controls.gain)
        {
            img.put(Phase::Inputs, r.unit, r.cs, cn, db_bytes(if st.boost { 10.0 } else { 0.0 }));
        }
    }
    img
}

/// The single write that sets the monitor level, for a user change only.
pub fn monitor_level(p: &Profile, db: f32) -> Option<Request> {
    let r = p.reg_opt(&p.file.monitor.level)?;
    Some(Request::set(r.unit, r.cs, r.cn, db_bytes(db.clamp(OFF_DB, 0.0))))
}

/// Writes that set phones volume; the pair repeats on CN + 1 (protocol §9).
pub fn phones_level(p: &Profile, db: f32) -> Vec<Request> {
    let Some(r) = p.reg_opt(&p.file.monitor.phones_level) else { return vec![] };
    p.file
        .outputs
        .iter()
        .filter_map(|o| o.phones_index)
        .flat_map(|k| [r.cn + 2 * k, r.cn + 2 * k + 1])
        .map(|cn| Request::set(r.unit, r.cs, cn, db_bytes(db.clamp(OFF_DB, 0.0))))
        .collect()
}

/// Whether the card may get what `op` changes on `desk`: every register
/// write it needs is verified (spec §6.2). The daemon refuses the others
/// whole, so the window does not offer them. An op the model refuses is
/// left to the daemon, which says why.
pub fn op_verified(p: &Profile, desk: &Desk, op: &super::ops::Op) -> bool {
    let mut after = desk.clone();
    if super::ops::apply(p, &mut after, op).is_err() {
        return true;
    }
    let old = build(p, desk);
    build_over(p, &after, Some(&old)).diff(&old).iter().all(|r| crate::transport::write_verified(p, r))
}
