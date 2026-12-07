//! The desk in words: what each output plays, its marks, and the one reason
//! it is silent (spec §2, principle 4). The window, the CLI and the tray
//! say the same thing, so the words are made here and not in a frontend.

use super::{Desk, OutSource, OutputState, Side, fmt, is_off};
use crate::profile::{BusKind, InputKind, MonitorRole, OutKind, Profile};

/// The mix letter of the switches and the talkback note: M, A, B.
pub fn mix_letter(p: &Profile, k: usize) -> char {
    match p.file.buses[k].kind {
        BusKind::Main => 'M',
        _ => p.file.buses[k].key.chars().next().unwrap_or('?').to_ascii_uppercase(),
    }
}

/// The cue mix that plays in place of Main mix on this output, if one is
/// soloed (spec §8.2).
pub fn soloed<'a>(p: &Profile, d: &'a Desk, output: &str) -> Option<&'a str> {
    let o = d.output(output)?;
    let solo = d.monitor.solo.as_deref()?;
    match &o.source {
        OutSource::Mix(m) if p.bus(m).is_some_and(|b| b.kind == BusKind::Main) => Some(solo),
        _ => None,
    }
}

/// Visible outputs in the window's order: headphones, speakers, second
/// speakers.
pub fn outputs<'a>(p: &'a Profile, d: &'a Desk) -> Vec<(&'a OutputState, &'a crate::profile::Output)> {
    let mut v: Vec<_> = d.outputs.iter().filter(|o| o.visible).filter_map(|o| Some((o, p.output(&o.key)?))).collect();
    v.sort_by_key(|(_, def)| (def.kind != OutKind::Phones, def.monitor_role == MonitorRole::Alt));
    v
}

/// What an output plays now: its source, or the soloed cue mix in place
/// of Main mix.
pub fn plays(p: &Profile, d: &Desk, o: &OutputState) -> OutSource {
    match soloed(p, d, &o.key) {
        Some(s) => OutSource::Mix(s.to_string()),
        None => o.source.clone(),
    }
}

fn is_main(p: &Profile, src: &OutSource) -> bool {
    matches!(src, OutSource::Mix(k) if p.bus(k).is_some_and(|b| b.kind == BusKind::Main))
}

fn main_name(p: &Profile, d: &Desk) -> String {
    d.mixes.iter().zip(&p.file.buses).find(|(_, b)| b.kind == BusKind::Main).map(|(m, _)| m.name.clone()).unwrap_or_default()
}

fn side_words(p: &Profile, d: &Desk, s: &Side) -> String {
    match s {
        Side::Main => main_name(p, d),
        Side::Mono(m) => d.mix_name(m),
        Side::Channel(k) => p.input(k).map(|i| i.label.clone()).unwrap_or_else(|| k.clone()),
    }
}

/// An output's source in words: "Mix A", "Computer 3–4", "Mix A / Computer 3".
pub fn source_words(p: &Profile, d: &Desk, src: &OutSource) -> String {
    match src {
        OutSource::Mix(m) => d.mix_name(m),
        OutSource::Direct(pk) => p.file.pairs.iter().find(|x| &x.key == pk).map(|x| x.label.clone()).unwrap_or_else(|| pk.clone()),
        OutSource::Sides(l, r) => format!("{} / {}", side_words(p, d, l), side_words(p, d, r)),
    }
}

/// A cue mix whose master the window sets and that is at −∞.
pub fn master_off(p: &Profile, d: &Desk, k: usize) -> bool {
    p.file.buses[k].master.as_ref().is_some_and(|m| m.audible) && is_off(d.mixes[k].master)
}

/// Whether an output is heard, and if not, why.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Heard {
    /// It plays; the words are its source with marks.
    Plays,
    /// Mute speakers or the headphone mute: the words are "muted".
    Muted,
    /// Silent for another reason, named by the words.
    Silent,
    /// The monitor feed is switched to the other speakers.
    Off,
}

/// One output as the Outputs rows, the CLI and the tray put it.
#[derive(Debug, Clone, PartialEq)]
pub struct OutputLine {
    pub key: String,
    /// The output's name: "Headphones".
    pub name: String,
    pub plays: OutSource,
    pub heard: Heard,
    /// "Main mix · quieter · mono", "Mix B is empty", "muted", "off".
    pub words: String,
}

/// Visible outputs, in the window's order, each with its one line.
pub fn output_lines(p: &Profile, d: &Desk) -> Vec<OutputLine> {
    let m = &d.monitor;
    outputs(p, d)
        .into_iter()
        .map(|(o, def)| {
            let phones = def.kind == OutKind::Phones;
            let bypass = Desk::bypasses_knob(p, &o.key, &o.source);
            let plays = plays(p, d, o);
            let heard_mix = match &plays {
                OutSource::Mix(k) => d.mix_idx(k),
                _ => None,
            };
            // Mute speakers, Quieter and Second speakers act on the monitor
            // feed only (protocol §8): an output past the knob ignores them.
            let unselected = !bypass && ((o.key == "alt" && !m.alt) || (o.key == "speakers" && m.alt));
            let (vol, origin) = if phones { (m.phones, m.phones_origin) } else { (m.level, m.level_origin) };
            let known = !matches!(origin, super::Origin::Unknown | super::Origin::Knob);
            let (heard, words) = if unselected {
                (Heard::Off, "off".to_string())
            } else if (!phones && !bypass && m.cut) || (phones && m.phones_mute) {
                (Heard::Muted, "muted".to_string())
            } else if !bypass && is_off(vol) && known {
                (Heard::Silent, "volume −∞".to_string())
            } else if let Some(k) = heard_mix.filter(|k| d.mix_empty(p, *k)) {
                (Heard::Silent, format!("{} is empty", d.mixes[k].name))
            } else if let Some(k) = heard_mix.filter(|k| master_off(p, d, *k)) {
                (Heard::Silent, format!("{} master −∞", d.mixes[k].name))
            } else {
                let mut words = source_words(p, d, &plays);
                if plays != o.source {
                    words.push_str(" (solo)");
                }
                let mut marks = vec![words];
                if bypass {
                    marks.push("knob bypassed".into());
                } else if !phones && m.dim_applied() {
                    marks.push("quieter".into());
                }
                // Main mix check acts on every output that plays Main mix
                // (spec §8.3), the soloed cue in its place included.
                if is_main(p, &o.source)
                    && let Some(mark) = m.listen.mark()
                {
                    marks.push(mark.into());
                }
                (Heard::Plays, marks.join(" · "))
            };
            OutputLine { key: o.key.clone(), name: def.label.clone(), plays, heard, words }
        })
        .collect()
}

/// To the computer in words: "Mics only", "Mics + Main mix".
pub fn record_words(d: &Desk) -> String {
    d.loopback.as_ref().map(|k| format!("Mics + {}", d.source_name(k))).unwrap_or_else(|| "Mics only".into())
}

/// The outputs that play mix `k`, by name, To the computer not counted.
pub fn players(p: &Profile, d: &Desk, k: usize) -> Vec<String> {
    let key = &d.mixes[k].key;
    outputs(p, d)
        .into_iter()
        .filter(|(o, _)| o.source.mixes().contains(&key.as_str()) || soloed(p, d, &o.key) == Some(key))
        .map(|(_, def)| def.label.clone())
        .collect()
}

/// The outputs Main mix check acts on now: those that play Main mix and
/// are not switched away by Second speakers (spec §8.3).
pub fn listen_outputs(p: &Profile, d: &Desk) -> Vec<String> {
    let m = &d.monitor;
    outputs(p, d)
        .into_iter()
        .filter(|(o, _)| !((o.key == "alt" && !m.alt) || (o.key == "speakers" && m.alt)))
        .filter(|(o, _)| is_main(p, &plays(p, d, o)))
        .map(|(_, def)| def.label.clone())
        .collect()
}

/// The line under Talk (spec §8.3) and whether it explains a silence.
/// `dropped` is the source the optical mode or the rate took away.
pub fn talk_note(p: &Profile, d: &Desk, dropped: Option<&str>, rate: Option<u32>) -> (String, bool) {
    let m = &d.monitor;
    if m.talkback_source.is_none()
        && let Some(k) = dropped
    {
        let name = p.input(k).map(|i| i.label.clone()).unwrap_or_else(|| k.to_string());
        let why = if d.optical == super::Optical::Spdif && p.input(k).is_some_and(|i| i.kind == InputKind::Digital) {
            "in S/PDIF".to_string()
        } else {
            rate.map(|r| format!("at {}", fmt::khz(r))).unwrap_or_else(|| "now".into())
        };
        return (format!("No {name} {why}: source set to none"), true);
    }
    let Some(src) = m.talkback_source.as_deref() else { return ("No source: nothing to talk into".into(), true) };
    let lead = d.leader(p, src);
    let Some(i) = d.input_idx(lead) else { return ("No source: nothing to talk into".into(), true) };
    let st = &d.inputs[i];
    let to: Vec<String> =
        (0..p.file.buses.len()).filter(|&k| !st.mute && st.sends[k].sounds()).map(|k| mix_letter(p, k).to_string()).collect();
    if to.is_empty() {
        return ("In no mix: nobody hears it".into(), true);
    }
    let silent = if m.talkback { "" } else { " · silent until you talk" };
    (format!("Heard in {}{silent}", to.join(", ")), false)
}

/// What PipeWire shows that the mixer makes go wrong (spec §7): sound into
/// a pair no mix carries, or a program recording a mix with the mics in it.
/// `apps` names the programs on a named node: a pair's key or
/// `mix_recording`.
pub fn apps_hint(p: &Profile, d: &Desk, apps: impl Fn(&str) -> Option<String>) -> Option<String> {
    // A linked pair sounds by its left input's sends. A solo on Main does
    // not take a pair out of the mix.
    let open = |i: usize, m: usize| {
        let st = &d.inputs[d.input_idx(d.leader(p, &d.inputs[i].key)).unwrap_or(i)];
        !st.mute && st.sends[m].sounds() && !is_off(d.mixes[m].master)
    };
    let heard = |i: usize, m: usize| d.audible(p, &d.inputs[i].key, m) && !is_off(d.mixes[m].master);
    for pair in &p.file.pairs {
        let Some(who) = apps(&pair.key) else { continue };
        let ins: Vec<usize> = pair.inputs.iter().filter_map(|k| d.input_idx(k)).collect();
        let mixed = ins.iter().any(|&i| (0..d.mixes.len()).any(|m| open(i, m)));
        let direct = d.outputs.iter().any(|o| o.source == OutSource::Direct(pair.key.clone()));
        if !mixed && !direct {
            let name = d.pair(&pair.key).map_or(pair.label.as_str(), |x| x.name.as_str());
            return Some(format!("{who} plays into {name}, which is in no mix"));
        }
    }
    let who = apps("mix_recording")?;
    let m = d.mix_idx(d.loopback.as_ref()?)?;
    let mics = p.file.inputs.iter().filter(|i| i.kind == InputKind::Analogue).filter_map(|i| d.input_idx(&i.key)).any(|i| heard(i, m));
    let solo = d.is_main(p, m) && d.inputs.iter().any(|x| x.solo);
    let what = match (solo, mics) {
        (true, true) => "Solo and the mics",
        (true, false) => "Solo",
        (false, true) => "the mics",
        (false, false) => return None,
    };
    Some(format!("{who} records Mix recording: {what} in {} reach them too", d.mixes[m].name))
}
