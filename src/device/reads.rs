//! What is read from the card and how an answer becomes a reading.

use super::family::{CLOCK_RATE_CS, CLOCK_VALID_CS, flag_index, reg_key};
use super::{Control, Flag, Meters, Reading};
use crate::profile::{Profile, Readable};
use crate::protocol::{Request, bytes_i16, i16_to_db};

/// A read and how to decode its answer; the request names the channel
/// or the unit a reading is of.
pub(super) type Read = (Request, fn(&Request, &[u8]) -> Reading);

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

/// The monitor registers that read the truth (protocol §4), and with them
/// the clock and the optical mode, for the clock rule (spec §6.6).
pub(super) fn monitor_reads(p: &Profile) -> Vec<Read> {
    let m = &p.file.monitor;
    let mut v: Vec<Read> = Vec::new();
    let mut add = |def: &Option<crate::profile::RegDef>, f: fn(&Request, &[u8]) -> Reading| {
        if let Some(r) = p.reg_opt(def)
            && r.read == Readable::Truth
        {
            v.push((Request::get(r.unit, r.cs, r.cn, r.enc.wire_len()), f));
        }
    };
    add(&m.level, |_, b| Reading::MonitorLevel(i16_to_db(bytes_i16(b).unwrap_or(i16::MIN))));
    add(&m.dim_depth, |_, b| Reading::DimDepth(i16_to_db(bytes_i16(b).unwrap_or(i16::MIN))));
    add(&m.alt_trim, |_, b| Reading::AltTrim(i16_to_db(bytes_i16(b).unwrap_or(0))));
    add(&m.cut, |_, b| Reading::Cut(b[0] != 0));
    add(&m.dim, |_, b| Reading::Dim(b[0] != 0));
    add(&m.alt, |_, b| Reading::Alt(b[0] != 0));
    add(&m.mono, |_, b| Reading::Mono(b[0] != 0));
    add(&m.mono_mode, |_, b| Reading::MonoMode(b[0]));
    add(&m.talkback, |_, b| Reading::Talkback(b[0] != 0));
    add(&m.polarity, |_, b| Reading::Polarity(b[0] != 0));
    add(&m.cue_solo, |_, b| Reading::CueSolo(b[0]));
    if let Some(r) = p.reg_opt(&m.phones_mute) {
        v.push((Request::get(r.unit, r.cs, r.cn, 1), |_, b| Reading::PhonesMute(b[0] != 0)));
    }
    if let Some(r) = p.file.clock.as_ref().and_then(|c| p.reg(&c.selector)) {
        v.push((Request::get(r.unit, r.cs, r.cn, r.enc.wire_len()), |_, b| Reading::ClockSource(b[0])));
    }
    if let Some(r) = p.file.optical.as_ref().and_then(|o| p.reg(&o.reg)) {
        v.push((Request::get(r.unit, r.cs, r.cn, 4), |_, b| Reading::OpticalMode(b[0])));
    }
    for src in p.file.clock_sources.iter().map(|c| c.id) {
        v.push((Request::get(src, CLOCK_RATE_CS, 0, 4), |r, b| Reading::SourceRate {
            unit: r.unit(),
            hz: u32::from_le_bytes(b[..4].try_into().unwrap_or([0; 4])),
        }));
        v.push((Request::get(src, CLOCK_VALID_CS, 0, 1), |r, b| Reading::SourceValid { unit: r.unit(), ok: b[0] != 0 }));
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
            v.push((r, |r, b| Reading::BusMaster { cn: r.cn(), db: i16_to_db(bytes_i16(b).unwrap_or(i16::MIN)) }));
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
                        |r, b| Reading::InputBoost { cn: r.cn(), on: bytes_i16(b).unwrap_or(0) > 0 }
                    } else {
                        |r, b| Reading::InputPolarity { cn: r.cn(), on: b[0] != 0 }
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
    let key = |def: &Option<crate::profile::RegDef>| reg_key(p, def).map(|(unit, cs, _)| (unit, cs));
    let groups = [vec![key(&m.dim), key(&m.talkback)], vec![key(&m.mono), key(&m.polarity), key(&m.mono_mode)]];
    let this = Some((flag.unit, flag.cs));
    let group: Vec<Option<(u8, u8)>> = groups.into_iter().find(|g| g.contains(&this)).unwrap_or_else(|| vec![this]);
    monitor_reads(p).into_iter().filter(|(r, _)| group.contains(&Some((r.unit(), r.cs())))).collect()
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
