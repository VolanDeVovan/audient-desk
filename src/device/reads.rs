//! What is read from the card and how an answer becomes a reading.

use super::{Control, Flag, Meters, Reading};
use crate::profile::{Profile, Readable};
use crate::protocol::{Request, bytes_i16, i16_to_db};
use crate::transport::{Link, LinkError};

/// A read and how to decode its answer.
pub(super) type Read = (Request, fn(&[u8]) -> Reading);

/// Registers whose reads mean something, from the profile.
/// Monitor registers to read. `unknown` adds the ones whose read-back is
/// not known to be the truth (protocol §4): only a panel flag justifies
/// trusting them, never a periodic read or our own write.
/// The index a write raises its flag with (protocol §11): an output's
/// number, 0-based, for the output feature unit; 0 for the monitor section.
pub(super) fn flag_index(p: &Profile, unit: u8, cn: u8) -> u8 {
    if p.unit("output_fu") == Some(unit) { cn.saturating_sub(1) } else { 0 }
}

/// The control a flag names. An output's flag names it by its number; the
/// monitor section's carry no number that matters.
pub fn control_of(p: &Profile, f: Flag) -> Control {
    let m = &p.file.monitor;
    let is = |def: &Option<crate::profile::RegDef>| {
        p.reg_opt(def).is_some_and(|r| {
            (r.unit, r.cs) == (f.unit, f.cs) && (p.unit("output_fu") != Some(r.unit) || flag_index(p, r.unit, r.cn) == f.index)
        })
    };
    if is(&m.level) {
        Control::SpeakerLevel
    } else if is(&m.phones_level) {
        Control::PhonesLevel
    } else if is(&m.phones_mute) {
        Control::PhonesMute
    } else if is(&m.cut) {
        Control::Cut
    } else if is(&m.dim) {
        Control::Dim
    } else if is(&m.alt) {
        Control::Alt
    } else if is(&m.mono) || is(&m.mono_mode) || is(&m.polarity) {
        Control::Listen
    } else if is(&m.talkback) || is(&m.talkback_src) {
        Control::Talkback
    } else {
        Control::Other { unit: f.unit, cs: f.cs, index: f.index }
    }
}

/// The flag the headphone mute raises: its register is read only for it.
pub fn phones_mute_flag(p: &Profile) -> Option<Flag> {
    let r = p.reg_opt(&p.file.monitor.phones_mute)?;
    Some(Flag { unit: r.unit, cs: r.cs, index: flag_index(p, r.unit, r.cn) })
}

pub(super) fn monitor_reads(p: &Profile, unknown: bool) -> Vec<Read> {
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
pub(super) fn reread_for(p: &Profile, flag: Flag) -> Vec<Read> {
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

/// The routing half alone: for a card nothing of ours has touched since it
/// opened. The official app leaves the masters at 0x8000 after a power-up
/// (it never writes Main's) and the kernel's mixer may move them, but the
/// app always writes the routing, never in this order (protocol §12).
pub(super) fn power_on_routing(link: &mut Link) -> Result<bool, LinkError> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_flag_is_named_by_the_profiles_registers() {
        let p = crate::profile::by_model("id14mk2").unwrap();
        let of = |unit, cs, index| control_of(&p, Flag { unit, cs, index });
        assert_eq!(of(0x36, 0x12, 0), Control::SpeakerLevel);
        assert_eq!(of(0x0a, 2, 4), Control::PhonesLevel);
        assert_eq!(of(0x0a, 1, 4), Control::PhonesMute);
        assert_eq!(of(0x36, 4, 0), Control::Cut);
        assert_eq!(of(0x36, 5, 0), Control::Dim);
        assert_eq!(of(0x36, 0x0c, 0), Control::Alt);
        assert_eq!(of(0x36, 3, 0), Control::Listen);
        assert_eq!(of(0x36, 8, 0), Control::Talkback);
        // Another output's volume is not the headphones'.
        assert_eq!(of(0x0a, 2, 0), Control::Other { unit: 0x0a, cs: 2, index: 0 });
        assert_eq!(phones_mute_flag(&p), Some(Flag { unit: 0x0a, cs: 1, index: 4 }));
    }
}
