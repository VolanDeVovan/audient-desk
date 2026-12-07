//! Readings from the card into the model.

use crate::desk::{Desk, Knob, Listen, Origin};
use crate::device::{Control, Flag, Reading};
use crate::profile::{self, Profile};

/// Keep every clip seen lit: `seen` grows to the frame's length.
pub(super) fn latch(seen: &mut Vec<bool>, frame: &mut [bool]) {
    seen.resize(seen.len().max(frame.len()), false);
    for (s, f) in seen.iter_mut().zip(frame.iter_mut()) {
        *s |= *f;
        *f = *s;
    }
}

/// What a control used on the panel means for the model.
pub(super) fn panel_change(d: &mut Desk, control: Control) {
    match control {
        Control::SpeakerLevel => {
            d.monitor.knob_last = Some(Knob::Speakers);
            d.monitor.level_origin = Origin::Knob;
        }
        Control::PhonesLevel => {
            // The card does not report the new value (spec §6.3).
            d.monitor.knob_last = Some(Knob::Phones);
            d.monitor.phones_origin = Origin::Knob;
        }
        _ => {}
    }
}

/// Take values read from the card into the model.
pub(super) fn adopt(p: &Profile, d: &mut Desk, readings: &[Reading], outside: bool) {
    let mut polarity = None;
    let mut mono = None;
    let mut mode = None;
    // A mix's master is one value for both channels: the quieter one wins.
    let mut masters: Vec<Option<f32>> = vec![None; d.mixes.len()];
    for r in readings {
        match *r {
            Reading::MonitorLevel(db) => {
                // Read back truthfully (protocol §4): what the card plays.
                d.monitor.level = db;
                d.monitor.level_origin = Origin::Hardware;
            }
            Reading::DimDepth(db) => d.monitor.dim_depth = db,
            Reading::AltTrim(db) => d.monitor.alt_trim = db,
            Reading::Cut(b) => d.monitor.cut = b,
            // While Talk is on, Quieter reads on whatever the user set.
            Reading::Dim(b) if !talk_on(&d.monitor, readings) => d.monitor.dim = b,
            Reading::Alt(b) => d.monitor.alt = b,
            Reading::Mono(b) => mono = Some(b),
            Reading::MonoMode(m) => mode = Some(m),
            Reading::Talkback(b) => d.monitor.talkback = b,
            Reading::CueSolo(v) => {
                d.monitor.solo = p
                    .file
                    .buses
                    .iter()
                    .filter(|b| b.kind == profile::BusKind::Cue)
                    .nth(usize::from(v).wrapping_sub(1))
                    .map(|b| b.key.clone())
            }
            Reading::Polarity(b) => polarity = Some(b),
            Reading::PhonesMute(b) => d.monitor.phones_mute = b,
            Reading::BusMaster { cn, db } if outside => {
                if let Some(k) = p.file.buses.iter().position(|b| b.master.as_ref().is_some_and(|m| m.audible && m.cn.contains(&cn))) {
                    let db = db.clamp(crate::desk::OFF_DB, 0.0);
                    let m = masters[k].map_or(db, |x: f32| x.min(db));
                    masters[k] = Some(m);
                    d.mixes[k].master = m;
                }
            }
            Reading::InputBoost { cn, on } if outside => {
                if let Some(k) = p.file.inputs.iter().position(|i| i.input_fu_cn == Some(cn)) {
                    d.inputs[k].boost = on;
                }
            }
            Reading::InputPolarity { cn, on } if outside => {
                if let Some(k) = p.file.inputs.iter().position(|i| i.input_fu_cn == Some(cn)) {
                    d.inputs[k].polarity = on;
                }
            }
            _ => {}
        }
    }
    if polarity.is_some() || mono.is_some() || mode.is_some() {
        let (p0, m0, mode0) = d.monitor.listen.registers();
        d.monitor.listen = Listen::from_registers(polarity.unwrap_or(p0), mono.unwrap_or(m0), mode.unwrap_or(mode0));
    }
}

/// Take Mute speakers and Quieter from readings where they show on and the
/// model has them off, and the headphone mute from a reading its panel flag
/// asked for (a periodic one would undo every unmute in the window);
/// returns whether anything changed.
pub(super) fn take_presses(p: &Profile, m: &mut crate::desk::MonitorState, readings: &[Reading], flags: &[Flag]) -> bool {
    // By its register, as the worker reads it for a flag (any output's).
    let mute = p.reg_opt(&p.file.monitor.phones_mute).map(|r| (r.unit, r.cs));
    let phones_flag = flags.iter().any(|f| Some((f.unit, f.cs)) == mute);
    let mut changed = false;
    for r in readings {
        match r {
            Reading::PhonesMute(true) if phones_flag && !m.phones_mute => {
                m.phones_mute = true;
                changed = true;
            }
            Reading::Cut(true) if !m.cut => {
                m.cut = true;
                changed = true;
            }
            // Talk turns Quieter on by itself (protocol §9).
            Reading::Dim(true) if !m.dim && !talk_on(m, readings) => {
                m.dim = true;
                changed = true;
            }
            _ => {}
        }
    }
    changed
}

/// Talk is on, by these readings or else by the model.
pub(super) fn talk_on(m: &crate::desk::MonitorState, readings: &[Reading]) -> bool {
    readings.iter().rev().find_map(|r| if let Reading::Talkback(b) = r { Some(*b) } else { None }).unwrap_or(m.talkback)
}
