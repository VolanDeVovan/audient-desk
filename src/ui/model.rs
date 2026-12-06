//! What the window shows, computed from the profile and the desk: the
//! logic of the mockup (the claude.ai artifact named in `docs/spec.md` §8)
//! without iced, so it is tested here rather than in pixels.

use crate::desk::{Desk, Listen, OFF_DB, Optical, Origin, OutSource, Side};
use crate::profile::{BusKind, InputKind, OutKind, Profile};

pub use super::theme::Led;

/// Fader law: more travel around 0 dB and a separate stop for −∞.
const LAW: [(f32, f32); 8] =
    [(-90.0, 0.0), (-60.0, 0.05), (-48.0, 0.12), (-24.0, 0.34), (-12.0, 0.52), (-6.0, 0.66), (0.0, 0.8), (6.0, 1.0)];

pub fn fader_pos(db: f32) -> f32 {
    if db <= LAW[0].0 {
        return 0.0;
    }
    for w in LAW.windows(2) {
        let ((d0, p0), (d1, p1)) = (w[0], w[1]);
        if db <= d1 {
            return p0 + (db - d0) / (d1 - d0) * (p1 - p0);
        }
    }
    1.0
}

/// The level at a fader position; the bottom stop is −∞.
pub fn fader_db(pos: f32) -> f32 {
    if pos <= 0.002 {
        return OFF_DB;
    }
    for w in LAW.windows(2) {
        let ((d0, p0), (d1, p1)) = (w[0], w[1]);
        if pos <= p1 {
            let db = d0 + (pos - p0) / (p1 - p0) * (d1 - d0);
            // Snap to tenths, and onto 0 dB near it, as the number shows.
            let db = (db * 10.0).round() / 10.0;
            return if db.abs() < 0.25 { 0.0 } else { db };
        }
    }
    LAW[7].0
}

/// Where a level sits on a meter: −66 dBFS at the bottom.
pub fn meter_pos(db: f32) -> f32 {
    ((db + 66.0) / 66.0).clamp(0.0, 1.0)
}

pub fn fmt_level(db: f32) -> String {
    if db <= -89.95 {
        "−∞".into()
    } else if db >= 0.05 {
        format!("+{db:.1}")
    } else if db <= -0.05 {
        format!("−{:.1}", -db)
    } else {
        "0.0".into()
    }
}

/// A level as a text field starts it: ASCII, so it can be edited.
pub fn edit_text(db: f32) -> String {
    if db <= -89.95 { "-inf".into() } else { format!("{db:.1}") }
}

/// Typed input: `-6`, `−6`, `-inf`, `0`.
pub fn parse_level(s: &str) -> Option<f32> {
    let t = s.trim().replace('−', "-").replace(',', ".");
    if matches!(t.as_str(), "-inf" | "-∞" | "inf" | "off") {
        return Some(OFF_DB);
    }
    t.parse::<f32>().ok().filter(|x| x.is_finite())
}

pub fn mix_letter(p: &Profile, k: usize) -> char {
    match p.file.buses[k].kind {
        BusKind::Main => 'M',
        _ => p.file.buses[k].key.chars().next().unwrap_or('?').to_ascii_uppercase(),
    }
}

/// The mixes the window shows: Main and the cue mixes.
pub fn mixes(p: &Profile) -> usize {
    p.file.buses.iter().take_while(|b| b.kind != BusKind::Loopback).count()
}

// ---- where a mix goes -------------------------------------------------------

/// An output's icon, in the order the window lists outputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutIcon {
    Phones,
    Speakers,
    Second,
    Computer,
}

/// The cue mix that plays in place of Main mix on this output, if one is
/// soloed (spec §8.2).
fn soloed<'a>(p: &Profile, d: &'a Desk, output: &str) -> Option<&'a str> {
    let o = d.output(output)?;
    let solo = d.monitor.solo.as_deref()?;
    match &o.source {
        OutSource::Mix(m) if p.bus(m).is_some_and(|b| b.kind == BusKind::Main) => Some(solo),
        _ => None,
    }
}

/// Visible outputs in the window's order: headphones, speakers, second
/// speakers.
fn outputs<'a>(p: &'a Profile, d: &'a Desk) -> Vec<(&'a crate::desk::OutputState, &'a crate::profile::Output)> {
    let mut v: Vec<_> = d.outputs.iter().filter(|o| o.visible).filter_map(|o| Some((o, p.output(&o.key)?))).collect();
    v.sort_by_key(|(o, def)| (def.kind != OutKind::Phones, o.key == "alt"));
    v
}

fn icon_of(key: &str, kind: OutKind) -> OutIcon {
    match (key, kind) {
        (_, OutKind::Phones) => OutIcon::Phones,
        ("alt", _) => OutIcon::Second,
        _ => OutIcon::Speakers,
    }
}

/// The outputs that play mix `k`, with To the computer last.
pub fn players(p: &Profile, d: &Desk, k: usize) -> Vec<(OutIcon, String)> {
    let key = &d.mixes[k].key;
    let mut v: Vec<_> = outputs(p, d)
        .into_iter()
        .filter(|(o, _)| o.source.mixes().contains(&key.as_str()) || soloed(p, d, &o.key) == Some(key))
        .map(|(o, def)| (icon_of(&o.key, def.kind), def.label.clone()))
        .collect();
    if d.loopback.as_ref() == Some(key) {
        v.push((OutIcon::Computer, "To the computer".into()));
    }
    v
}

/// One mix tab above the strips.
#[derive(Debug, Clone, PartialEq)]
pub struct MixTab {
    pub letter: char,
    pub name: String,
    /// Where the mix goes: «Headphones», «Speakers +2», «not played», «empty».
    pub note: String,
    /// The note says nothing reaches anyone: drawn fainter.
    pub quiet: bool,
}

pub fn mix_tabs(p: &Profile, d: &Desk) -> Vec<MixTab> {
    (0..mixes(p))
        .map(|k| {
            let to: Vec<String> = players(p, d, k).into_iter().filter(|(i, _)| *i != OutIcon::Computer).map(|(_, n)| n).collect();
            let empty = d.mix_empty(p, k);
            let note = match to.len() {
                _ if empty => "empty".to_string(),
                0 => "not played".to_string(),
                1 => to[0].clone(),
                n => format!("{} +{}", to[0], n - 1),
            };
            MixTab { letter: mix_letter(p, k), name: d.mixes[k].name.clone(), note, quiet: empty || to.is_empty() }
        })
        .collect()
}

// ---- outputs ----------------------------------------------------------------

/// What a meter reads: a bus (its two columns) or input rows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Tap {
    Bus(usize),
    Row(usize),
}

#[derive(Debug, Clone, PartialEq)]
pub struct OutputRow {
    /// Output key, or `record` for To the computer.
    pub key: String,
    pub name: String,
    pub icon: OutIcon,
    /// The mix letter lit in the switch.
    pub mix: Option<usize>,
    /// The source is not a plain mix: the `▾` is lit.
    pub custom: bool,
    /// The source in words with its marks, or the reason for silence.
    pub sub: String,
    pub led: Led,
    /// `sub` is a reason for silence other than mute: drawn in warning color.
    pub why: bool,
    /// The meter of the source, before the volume knob; empty when silent.
    pub taps: Vec<Tap>,
    pub hears_editing: bool,
}

fn side_words(p: &Profile, d: &Desk, s: &Side) -> String {
    match s {
        Side::Main => {
            d.mixes.iter().zip(&p.file.buses).find(|(_, b)| b.kind == BusKind::Main).map(|(m, _)| m.name.clone()).unwrap_or_default()
        }
        Side::Mono(m) => d.mix_name(m),
        Side::Channel(k) => p.input(k).map(|i| i.label.clone()).unwrap_or_else(|| k.clone()),
    }
}

/// An output's source in words: «Mix A», «Computer 3–4», «Mix A / Computer 3».
pub fn source_words(p: &Profile, d: &Desk, src: &OutSource) -> String {
    match src {
        OutSource::Mix(m) => d.mix_name(m),
        OutSource::Direct(pk) => p.file.pairs.iter().find(|x| &x.key == pk).map(|x| x.label.clone()).unwrap_or_else(|| pk.clone()),
        OutSource::Sides(l, r) => format!("{} / {}", side_words(p, d, l), side_words(p, d, r)),
    }
}

fn bus_tap(d: &Desk, mix: &str) -> Vec<Tap> {
    d.mix_idx(mix).map(Tap::Bus).into_iter().collect()
}

fn pair_rows(p: &Profile, pair: &str) -> Vec<Tap> {
    p.file
        .pairs
        .iter()
        .find(|x| x.key == pair)
        .map(|x| x.inputs.iter().filter_map(|k| p.input(k)).map(|i| Tap::Row(usize::from(i.row))).collect())
        .unwrap_or_default()
}

fn source_taps(p: &Profile, d: &Desk, src: &OutSource) -> Vec<Tap> {
    match src {
        OutSource::Mix(m) => bus_tap(d, m),
        OutSource::Direct(pk) => pair_rows(p, pk),
        OutSource::Sides(l, r) => [l, r]
            .into_iter()
            .flat_map(|s| match s {
                Side::Main => d
                    .mixes
                    .iter()
                    .zip(&p.file.buses)
                    .find(|(_, b)| b.kind == BusKind::Main)
                    .map(|(m, _)| bus_tap(d, &m.key))
                    .unwrap_or_default(),
                Side::Mono(m) => bus_tap(d, m),
                Side::Channel(k) => p.input(k).map(|i| vec![Tap::Row(usize::from(i.row))]).unwrap_or_default(),
            })
            .collect(),
    }
}

/// The outputs Speakers play acts on now: those that play Main mix and
/// are not switched away by Second speakers (spec §8.3).
pub fn listen_outputs(p: &Profile, d: &Desk) -> Vec<String> {
    let m = &d.monitor;
    outputs(p, d)
        .into_iter()
        .filter(|(o, _)| !((o.key == "alt" && !m.alt) || (o.key == "speakers" && m.alt)))
        .filter(|(o, _)| {
            let plays = match soloed(p, d, &o.key) {
                Some(s) => OutSource::Mix(s.to_string()),
                None => o.source.clone(),
            };
            matches!(&plays, OutSource::Mix(k) if p.bus(k).is_some_and(|b| b.kind == BusKind::Main))
        })
        .map(|(_, def)| def.label.clone())
        .collect()
}

pub fn output_rows(p: &Profile, d: &Desk, editing: usize) -> Vec<OutputRow> {
    let m = &d.monitor;
    let mut rows = Vec::new();
    for (o, def) in outputs(p, d) {
        let phones = def.kind == OutKind::Phones;
        let bypass = Desk::bypasses_knob(p, &o.key, &o.source);
        let solo = soloed(p, d, &o.key);
        // A soloed cue plays where Main mix played (spec §8.2).
        let plays = match solo {
            Some(s) => OutSource::Mix(s.to_string()),
            None => o.source.clone(),
        };
        let mix = match &o.source {
            OutSource::Mix(k) => d.mix_idx(k),
            _ => None,
        };
        let heard_mix = match &plays {
            OutSource::Mix(k) => d.mix_idx(k),
            _ => None,
        };
        // Mute speakers, Quieter and Second speakers act on the monitor
        // feed only (protocol §8): an output past the knob ignores them.
        let is_off = !bypass && ((o.key == "alt" && !m.alt) || (o.key == "speakers" && m.alt));
        let vol = if phones { m.phones } else { m.level };
        let vol_known = if phones { m.phones_origin } else { m.level_origin };
        let why = if is_off {
            None
        } else if (!phones && !bypass && m.cut) || (phones && m.phones_mute) {
            Some("muted".to_string())
        } else if !bypass && vol <= -59.5 && vol_known != Origin::Unknown && vol_known != Origin::Knob {
            Some("volume −∞".to_string())
        } else if let Some(k) = heard_mix.filter(|k| d.mix_empty(p, *k)) {
            Some(format!("{} is empty", d.mixes[k].name))
        } else {
            heard_mix.filter(|k| master_off(p, d, *k)).map(|k| format!("{} master −∞", d.mixes[k].name))
        };
        let mut words = source_words(p, d, &plays);
        if solo.is_some() {
            words.push_str(" (solo)");
        }
        let (sub, led) = if is_off {
            ("off".to_string(), Led::Off)
        } else if let Some(w) = &why {
            (w.clone(), if w == "muted" { Led::Bad } else { Led::Warn })
        } else {
            let mut marks = vec![words];
            if bypass {
                marks.push("knob bypassed".into());
            } else if !phones && m.dim_applied() {
                marks.push("quieter".into());
            }
            // Speakers play acts on every output that plays Main mix
            // (spec §8.3), the soloed cue in its place included.
            let main = matches!(&o.source, OutSource::Mix(k) if p.bus(k).is_some_and(|b| b.kind == BusKind::Main));
            if main && let Some(mark) = m.listen.mark() {
                marks.push(mark.into());
            }
            (marks.join(" · "), Led::On)
        };
        let silent = is_off || why.is_some();
        rows.push(OutputRow {
            key: o.key.clone(),
            name: def.label.clone(),
            icon: icon_of(&o.key, def.kind),
            mix,
            custom: mix.is_none(),
            why: why.as_deref().is_some_and(|w| w != "muted"),
            sub,
            led,
            taps: if silent { vec![] } else { source_taps(p, d, &plays) },
            hears_editing: o.source.mixes().contains(&d.mixes[editing].key.as_str()) || heard_mix == Some(editing),
        });
    }
    let lb = d.loopback.as_ref().and_then(|m| d.mix_idx(m));
    rows.push(OutputRow {
        key: "record".into(),
        name: "To the computer".into(),
        icon: OutIcon::Computer,
        mix: lb,
        custom: lb.is_none(),
        // The mics always; with them a mix or a Computer pair (spec §8.2).
        sub: d.loopback.as_ref().map(|k| format!("Mics + {}", d.source_name(k))).unwrap_or_else(|| "Mics only".into()),
        led: Led::On,
        why: false,
        taps: match (lb, &d.loopback) {
            (Some(k), _) => vec![Tap::Bus(k)],
            (None, Some(pair)) => pair_rows(p, pair),
            (None, None) => vec![],
        },
        hears_editing: lb == Some(editing),
    });
    rows
}

fn master_off(p: &Profile, d: &Desk, k: usize) -> bool {
    p.file.buses[k].master.as_ref().is_some_and(|m| m.audible) && d.mixes[k].master <= -89.95
}

/// The status line: where the edited mix is heard.
pub fn hint(p: &Profile, d: &Desk, editing: usize) -> String {
    let name = &d.mixes[editing].name;
    let names: Vec<String> = players(p, d, editing).into_iter().filter(|(i, _)| *i != OutIcon::Computer).map(|(_, n)| n).collect();
    if names.is_empty() {
        format!("{name} is not played by any output")
    } else if d.mix_empty(p, editing) {
        format!("{name} is empty · nothing reaches {}", names.join(", "))
    } else {
        format!("{name} is heard in {}", names.join(", "))
    }
}

// ---- strips -----------------------------------------------------------------

/// Is the input there at this optical mode and rate (spec §8.4)? In
/// S/PDIF mode only the first two digital inputs exist; above an input's
/// highest rate it carries nothing (SMUX).
pub fn present(p: &Profile, d: &Desk, rate: Option<u32>, input: &str) -> bool {
    let Some(i) = p.input(input) else { return false };
    if i.kind != InputKind::Digital {
        return true;
    }
    if d.optical == Optical::Spdif
        && p.file.inputs.iter().filter(|x| x.kind == InputKind::Digital).position(|x| x.key == input).is_none_or(|n| n > 1)
    {
        return false;
    }
    !matches!((i.max_rate, rate), (Some(max), Some(r)) if r > max)
}

/// The hardware name an input has in the current optical mode.
pub fn hw_label(p: &Profile, d: &Desk, input: &str) -> String {
    let Some(i) = p.input(input) else { return input.into() };
    if i.kind == InputKind::Digital && d.optical == Optical::Spdif {
        let n = p.file.inputs.iter().filter(|x| x.kind == InputKind::Digital).position(|x| x.key == input);
        return match n {
            Some(0) => "S/PDIF L".into(),
            Some(1) => "S/PDIF R".into(),
            _ => i.label.clone(),
        };
    }
    i.label.clone()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GroupKind {
    Mics,
    Digital,
    Computer,
}

impl GroupKind {
    pub fn caption(self) -> &'static str {
        match self {
            GroupKind::Mics => "Mics",
            GroupKind::Digital => "Digital",
            GroupKind::Computer => "Computer",
        }
    }

    /// The label of the folded column.
    pub fn folded(self) -> &'static str {
        match self {
            GroupKind::Mics => "Mics",
            GroupKind::Digital => "Digital 1–8",
            GroupKind::Computer => "Computer 1–6",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Strip {
    /// The input whose sends the strip edits: the left one of a stereo pair.
    pub input: String,
    pub name: String,
    /// Under the name: the hardware name, or «Talkback».
    pub sub: String,
    pub stereo: bool,
    /// Matrix rows the meter shows.
    pub rows: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Group {
    pub kind: GroupKind,
    pub strips: Vec<Strip>,
}

/// The strips by group. `short` is the 900 px window: a pair keeps only
/// its numbers under its name.
pub fn groups(p: &Profile, d: &Desk, rate: Option<u32>, short: bool) -> Vec<Group> {
    let mut out = vec![
        Group { kind: GroupKind::Mics, strips: vec![] },
        Group { kind: GroupKind::Digital, strips: vec![] },
        Group { kind: GroupKind::Computer, strips: vec![] },
    ];
    let talk = d.monitor.talkback_source.as_deref().map(|k| d.leader(p, k));
    for (k, i) in p.file.inputs.iter().enumerate() {
        let st = &d.inputs[k];
        if !st.visible || !present(p, d, rate, &i.key) {
            continue;
        }
        let g = match i.kind {
            InputKind::Analogue => 0,
            InputKind::Digital => 1,
            InputKind::Daw => 2,
        };
        let mut strip = match d.pair_of(p, &i.key) {
            Some((pair, left)) if pair.stereo => {
                if !left {
                    continue;
                }
                let def = p.file.pairs.iter().find(|x| x.key == pair.key).unwrap();
                let rows = def.inputs.iter().filter_map(|x| p.input(x)).map(|x| usize::from(x.row)).collect();
                let hw = if i.kind == InputKind::Digital && d.optical == Optical::Spdif {
                    "S/PDIF L–R".to_string()
                } else {
                    def.label.clone()
                };
                let (name, sub) = if pair.name == def.label {
                    // A pair left at its default name: the numbers are the
                    // name, the kind is under it.
                    match def.label.rsplit_once(' ') {
                        Some((kind, nums)) if short => (nums.to_string(), kind.to_string()),
                        _ => (
                            pair.name.clone(),
                            if i.kind == InputKind::Digital { hw.split(' ').next().unwrap_or("").to_string() } else { hw.clone() },
                        ),
                    }
                } else if short {
                    (pair.name.clone(), def.label.rsplit_once(' ').map_or(def.label.clone(), |(_, n)| n.to_string()))
                } else {
                    (pair.name.clone(), hw)
                };
                Strip { input: i.key.clone(), name, sub, stereo: true, rows }
            }
            _ => {
                let sub = if st.name == i.label { i.hw_name.clone() } else { hw_label(p, d, &i.key) };
                Strip { input: i.key.clone(), name: st.name.clone(), sub, stereo: false, rows: vec![usize::from(i.row)] }
            }
        };
        if talk == Some(i.key.as_str()) {
            strip.sub = "Talkback".into();
        }
        out[g].strips.push(strip);
    }
    out.retain(|g| !g.strips.is_empty());
    out
}

// ---- master -----------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct Master {
    pub name: String,
    /// «master», or «knob» for Main mix.
    pub sub: &'static str,
    /// The level, when the mix has a master the window sets.
    pub db: Option<f32>,
    /// Which of the four outputs play it, in the tally's order.
    pub plays: [bool; 4],
    /// The Solo button: cue mixes only; whether it is on.
    pub solo: Option<bool>,
    pub empty: bool,
}

pub fn master(p: &Profile, d: &Desk, k: usize) -> Master {
    let audible = p.file.buses[k].master.as_ref().is_some_and(|m| m.audible);
    let mut plays = [false; 4];
    for (i, _) in players(p, d, k) {
        plays[i as usize] = true;
    }
    let cue = p.file.buses[k].kind == BusKind::Cue;
    Master {
        name: d.mixes[k].name.clone(),
        sub: if audible { "master" } else { "knob" },
        db: audible.then_some(d.mixes[k].master),
        plays,
        solo: cue.then(|| d.monitor.solo.as_ref() == Some(&d.mixes[k].key)),
        empty: d.mix_empty(p, k) && !d.is_main(p, k),
    }
}

// ---- talkback ---------------------------------------------------------------

/// The line under Talk (spec §8.3) and whether it explains a silence.
pub fn talk_note(p: &Profile, d: &Desk, dropped: Option<&str>, rate: Option<u32>) -> (String, bool) {
    let m = &d.monitor;
    if m.talkback_source.is_none()
        && let Some(k) = dropped
    {
        let name = p.input(k).map(|i| i.label.clone()).unwrap_or_else(|| k.to_string());
        let why = if d.optical == Optical::Spdif && p.input(k).is_some_and(|i| i.kind == InputKind::Digital) {
            "in S/PDIF".to_string()
        } else {
            rate.map(|r| format!("at {}", crate::ipc::khz(r))).unwrap_or_else(|| "now".into())
        };
        return (format!("No {name} {why}: source set to none"), true);
    }
    let Some(src) = m.talkback_source.as_deref() else { return ("No source: nothing to talk into".into(), true) };
    let lead = d.leader(p, src);
    let Some(i) = d.input_idx(lead) else { return ("No source: nothing to talk into".into(), true) };
    let st = &d.inputs[i];
    let to: Vec<String> = (0..mixes(p)).filter(|&k| !st.mute && st.sends[k].sounds()).map(|k| mix_letter(p, k).to_string()).collect();
    if to.is_empty() {
        return ("In no mix: nobody hears it".into(), true);
    }
    let silent = if m.talkback { "" } else { " · silent until you talk" };
    (format!("Heard in {}{silent}", to.join(", ")), false)
}

/// Talkback sources: every input channel of the mixer, by group.
pub fn talk_sources(p: &Profile, d: &Desk, rate: Option<u32>) -> Vec<(GroupKind, String, String)> {
    p.file
        .inputs
        .iter()
        .filter(|i| i.source_code.get().is_some() && present(p, d, rate, &i.key))
        .filter(|i| i.kind != InputKind::Analogue || d.input_idx(&i.key).is_some_and(|k| d.inputs[k].visible))
        .map(|i| {
            let g = match i.kind {
                InputKind::Analogue => GroupKind::Mics,
                InputKind::Digital => GroupKind::Digital,
                InputKind::Daw => GroupKind::Computer,
            };
            let name = d.input_idx(&i.key).map(|k| d.inputs[k].name.clone()).unwrap_or_else(|| i.label.clone());
            // A mic shows its name; a channel of a pair its own label.
            let label = if i.kind == InputKind::Analogue { name } else { hw_label(p, d, &i.key) };
            (g, i.key.clone(), label)
        })
        .collect()
}

// ---- inputs page ------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub enum InputLine {
    /// An input or a linked pair.
    Row(InputRow),
    /// Inputs the optical mode or the rate takes away.
    Gone { label: String, why: String },
}

#[derive(Debug, Clone, PartialEq)]
pub struct InputRow {
    /// What a rename names: the input, or the pair when linked.
    pub key: String,
    pub is_pair: bool,
    pub hw: String,
    pub name: String,
    pub rows: Vec<usize>,
    /// The pair this input belongs to, and whether it is linked.
    pub pair: Option<(String, bool)>,
    /// Sum to mono, on a linked pair.
    pub sum: Option<bool>,
    /// The input that carries polarity, and its state.
    pub polarity: Option<(String, bool)>,
    /// The input that carries boost (the left one of a linked pair), and
    /// its state.
    pub boost: Option<(String, bool)>,
    pub kind: InputKind,
}

pub struct InputGroup {
    pub title: &'static str,
    pub note: String,
    pub lines: Vec<InputLine>,
}

pub const BOOST_NOTE: &str = "+10 dB is digital gain and does not clip softly: a signal that would pass full scale wraps around.";

pub fn input_groups(p: &Profile, d: &Desk, rate: Option<u32>, optical_signal: Option<u32>) -> Vec<InputGroup> {
    let mut out = Vec::new();
    for (kind, title) in
        [(InputKind::Analogue, "Mic inputs"), (InputKind::Digital, "Digital inputs"), (InputKind::Daw, "From the computer")]
    {
        let note = match kind {
            InputKind::Analogue => {
                let hw = p.file.inputs.iter().any(|i| i.kind == kind && i.caps.phantom == crate::profile::Cap::Hardware);
                if hw { "phantom power is a switch on the unit".to_string() } else { String::new() }
            }
            InputKind::Digital => match optical_signal {
                Some(r) => format!("{}, signal at {}", d.optical.label(), crate::ipc::khz(r)),
                None => format!("{}, no signal", d.optical.label()),
            },
            InputKind::Daw => "apps see these as outputs".to_string(),
        };
        let mut lines = Vec::new();
        let mut gone: Vec<&crate::profile::Input> = Vec::new();
        let mut seen = Vec::new();
        for def in p.file.inputs.iter().filter(|i| i.kind == kind) {
            let st = &d.inputs[d.input_idx(&def.key).unwrap()];
            if kind == InputKind::Analogue && !st.visible {
                continue;
            }
            if !present(p, d, rate, &def.key) {
                gone.push(def);
                continue;
            }
            let pdef = def.pair.as_ref().and_then(|k| p.file.pairs.iter().find(|x| &x.key == k));
            let pst = pdef.and_then(|x| d.pair(&x.key));
            let linked = pst.is_some_and(|x| x.stereo);
            if linked {
                let pk = pdef.unwrap().key.clone();
                if seen.contains(&pk) {
                    continue;
                }
                seen.push(pk);
            }
            let (pd, ps) = (pdef, pst);
            let row = if let (true, Some(pd), Some(ps)) = (linked, pd, ps) {
                let hw =
                    if kind == InputKind::Digital && d.optical == Optical::Spdif { "S/PDIF L–R".to_string() } else { pd.label.clone() };
                InputRow {
                    key: pd.key.clone(),
                    is_pair: true,
                    hw,
                    name: ps.name.clone(),
                    rows: pd.inputs.iter().filter_map(|k| p.input(k)).map(|i| usize::from(i.row)).collect(),
                    pair: Some((pd.key.clone(), true)),
                    sum: Some(ps.sum_to_mono),
                    polarity: def.caps.polarity.get().unwrap_or(false).then(|| (def.key.clone(), st.polarity)),
                    boost: def.caps.boost.then(|| (def.key.clone(), st.boost)),
                    kind,
                }
            } else {
                InputRow {
                    key: def.key.clone(),
                    is_pair: false,
                    hw: hw_label(p, d, &def.key),
                    name: st.name.clone(),
                    rows: vec![usize::from(def.row)],
                    pair: pd.map(|x| (x.key.clone(), false)),
                    sum: None,
                    polarity: def.caps.polarity.get().unwrap_or(false).then(|| (def.key.clone(), st.polarity)),
                    boost: def.caps.boost.then(|| (def.key.clone(), st.boost)),
                    kind,
                }
            };
            lines.push(InputLine::Row(row));
        }
        if let (Some(first), Some(last)) = (gone.first(), gone.last()) {
            let num = |l: &str| l.rsplit_once(' ').map_or(l.to_string(), |(_, n)| n.to_string());
            let label = format!("{}–{}", first.label, num(&last.label));
            let why = if d.optical == Optical::Spdif {
                "absent in S/PDIF mode · ADAT brings them back (Device → Optical input)".to_string()
            } else {
                format!("not available at {}", rate.map(crate::ipc::khz).unwrap_or_default())
            };
            lines.push(InputLine::Gone { label, why });
        }
        if !lines.is_empty() {
            out.push(InputGroup { title, note, lines });
        }
    }
    out
}

/// Who plays into or records from the node of this input or pair.
pub fn apps(pw: Option<&crate::ipc::PipeWireStatus>, key: &str) -> Option<String> {
    let pw = pw?;
    let name = format!("{}{key}", crate::pwnodes::PREFIX);
    let n = pw.nodes.iter().find(|n| n.name == name)?;
    Some(if n.apps.is_empty() { "—".into() } else { n.apps.join(", ") })
}

// ---- clock ------------------------------------------------------------------

/// The clock part of the status line: «48 kHz · Internal clock», or the
/// rate alone when a message of §6.6 takes the clock's place.
pub fn clock_line(c: &crate::ipc::ClockStatus) -> String {
    if c.message.is_some() { crate::ipc::khz(c.rate) } else { format!("{} · {} clock", crate::ipc::khz(c.rate), c.in_use.label()) }
}

/// What PipeWire shows that the mixer makes go wrong (spec §7): sound into
/// a pair no mix carries, or a program recording a mix with the mics in it.
pub fn pipewire_hint(p: &Profile, d: &Desk, pw: &crate::ipc::PipeWireStatus) -> Option<String> {
    let apps = |key: &str| {
        let name = format!("{}{key}", crate::pwnodes::PREFIX);
        pw.nodes.iter().find(|n| n.name == name).map(|n| n.apps.join(", ")).filter(|a| !a.is_empty())
    };
    // A linked pair sounds by its left input's sends. A solo on Main does
    // not take a pair out of the mix.
    let open = |i: usize, m: usize| {
        let st = &d.inputs[d.input_idx(d.leader(p, &d.inputs[i].key)).unwrap_or(i)];
        !st.mute && st.sends[m].sounds() && d.mixes[m].master > OFF_DB
    };
    let heard = |i: usize, m: usize| d.audible(p, &d.inputs[i].key, m) && d.mixes[m].master > OFF_DB;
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

/// The speakers' value on the big knob: the level heard after Quieter and
/// the second speakers' trim, or MUTE.
pub fn speakers_label(d: &Desk) -> (String, String) {
    let m = &d.monitor;
    if m.cut {
        return ("MUTE".into(), String::new());
    }
    if m.level_origin == Origin::Unknown {
        return ("– –".into(), String::new());
    }
    let mut heard = m.level;
    if m.dim_applied() {
        heard += m.dim_depth;
    }
    if m.alt {
        heard += m.alt_trim;
    }
    let v = if m.level <= -89.95 { "−∞".to_string() } else { format!("{}", heard.round() as i32).replace('-', "−") };
    (v, if m.dim_applied() { "dB · quieter".into() } else { "dB".into() })
}

/// The headphone knob: unknown after a knob turn or a restart (spec §8.3).
pub fn phones_known(d: &Desk) -> bool {
    matches!(d.monitor.phones_origin, Origin::App | Origin::Hardware)
}

/// The headphones' value on the small knob and the two lines beside it.
pub fn phones_label(d: &Desk) -> (String, String, [&'static str; 2]) {
    let m = &d.monitor;
    let lines = match m.phones_origin {
        Origin::App => ["Set here", "Not confirmed by the unit"],
        Origin::Hardware => ["Read from the unit", "Drag the dial to change it"],
        _ => ["Set by the knob on the unit", "Drag the dial to set it here"],
    };
    let (v, unit) = if m.phones_mute {
        ("MUTE".to_string(), String::new())
    } else if !phones_known(d) {
        ("– –".to_string(), String::new())
    } else if m.phones <= -89.95 {
        ("−∞".to_string(), "dB".to_string())
    } else {
        (fmt_level(m.phones), "dB".to_string())
    };
    (v, unit, lines)
}

// ---- first run --------------------------------------------------------------

/// What one output gets from a first-run desk: its mix and what is in it.
#[derive(Debug, Clone, PartialEq)]
pub struct Route {
    pub icon: OutIcon,
    pub name: String,
    pub mix: Option<usize>,
    /// «Computer + MV7»; for To the computer «MV7 + Main mix as “Mix recording”».
    pub what: String,
}

/// What a mix carries in words: the computer, the digital inputs, each mic.
fn contents(p: &Profile, d: &Desk, k: usize) -> String {
    let mut v: Vec<String> = Vec::new();
    for (i, def) in p.file.inputs.iter().enumerate() {
        if !d.audible(p, &def.key, k) {
            continue;
        }
        let what = match def.kind {
            InputKind::Daw => "Computer".to_string(),
            InputKind::Digital => "Digital".to_string(),
            InputKind::Analogue => d.inputs[i].name.clone(),
        };
        if !v.contains(&what) {
            v.push(what);
        }
    }
    // The computer first, as the mockup reads it.
    v.sort_by_key(|w| w != "Computer");
    if v.is_empty() { "nothing".into() } else { v.join(" + ") }
}

/// The outputs of a first-run desk and what each will play (spec §8.8).
pub fn routes(p: &Profile, d: &Desk) -> Vec<Route> {
    let mut v: Vec<Route> = outputs(p, d)
        .into_iter()
        .map(|(o, def)| {
            let mix = match &o.source {
                OutSource::Mix(m) => d.mix_idx(m),
                _ => None,
            };
            let what = mix.map(|k| contents(p, d, k)).unwrap_or_else(|| source_words(p, d, &o.source));
            Route { icon: icon_of(&o.key, def.kind), name: def.label.clone(), mix, what }
        })
        .collect();
    let mics: Vec<String> = p
        .file
        .inputs
        .iter()
        .enumerate()
        .filter(|(i, def)| def.kind == InputKind::Analogue && d.inputs[*i].visible)
        .map(|(i, _)| d.inputs[i].name.clone())
        .collect();
    let lb = d.loopback.as_ref().and_then(|m| d.mix_idx(m));
    let mut rec = mics;
    if let Some(k) = d.loopback.as_ref() {
        rec.push(format!("{} as “Mix recording”", d.source_name(k)));
    }
    v.push(Route {
        icon: OutIcon::Computer,
        name: "To the computer".into(),
        mix: lb,
        what: if rec.is_empty() { "Mics only".into() } else { rec.join(" + ") },
    });
    v
}

pub fn listen_toggle(l: Listen) -> Listen {
    if l == Listen::Stereo { Listen::Mono } else { Listen::Stereo }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desk::ops::{Op, apply};
    use crate::profile::by_model;

    fn desk() -> (Profile, Desk) {
        let p = by_model("id14mk2").unwrap();
        let mut d = Desk::factory(&p);
        d.monitor.level = -20.0;
        d.monitor.level_origin = Origin::Hardware;
        d.monitor.phones = -20.0;
        d.monitor.phones_origin = Origin::App;
        (p, d)
    }

    #[test]
    fn fader_law_round_trips_and_has_a_stop() {
        for db in [-60.0, -24.0, -12.0, -6.0, -3.5, 0.0, 4.0, 6.0] {
            assert!((fader_db(fader_pos(db)) - db).abs() < 0.11, "{db}");
        }
        assert_eq!(fader_pos(-200.0), 0.0);
        assert_eq!(fader_db(0.0), OFF_DB);
        assert_eq!(fader_pos(0.0), 0.8);
        assert_eq!(fader_db(0.801), 0.0, "snaps onto 0 dB");
        assert_eq!(parse_level("−6"), Some(-6.0));
        assert_eq!(parse_level("-inf"), Some(OFF_DB));
        assert_eq!(parse_level("x"), None);
        assert_eq!(fmt_level(OFF_DB), "−∞");
        assert_eq!(fmt_level(-8.0), "−8.0");
        assert_eq!(fmt_level(0.0), "0.0");
        assert_eq!(fmt_level(2.0), "+2.0");
        assert_eq!(edit_text(OFF_DB), "-inf");
    }

    #[test]
    fn tabs_say_where_each_mix_goes() {
        let (p, mut d) = desk();
        let tabs = mix_tabs(&p, &d);
        assert_eq!(tabs.iter().map(|t| t.letter).collect::<String>(), "MAB");
        assert_eq!(tabs[0].note, "Headphones +2");
        assert_eq!((tabs[1].note.as_str(), tabs[1].quiet), ("empty", true));
        apply(&p, &mut d, &Op::SendLevel { input: "mic1".into(), mix: "a".into(), db: 0.0 }).unwrap();
        assert_eq!(mix_tabs(&p, &d)[1].note, "not played");
        apply(&p, &mut d, &Op::OutputSource { output: "phones".into(), source: OutSource::Mix("a".into()), confirmed: false }).unwrap();
        assert_eq!(mix_tabs(&p, &d)[1].note, "Headphones");
        assert_eq!(mix_tabs(&p, &d)[0].note, "Speakers +1");
    }

    #[test]
    fn output_rows_name_one_reason_for_silence() {
        let (p, mut d) = desk();
        let rows = output_rows(&p, &d, 0);
        assert_eq!(rows.iter().map(|r| r.key.as_str()).collect::<Vec<_>>(), ["phones", "speakers", "alt", "record"]);
        assert_eq!(rows[1].sub, "Main mix");
        assert_eq!((rows[2].sub.as_str(), rows[2].led), ("off", Led::Off));
        assert!(rows[2].taps.is_empty(), "a silent output has no meter");
        assert_eq!(rows[3].sub, "Mics + Main mix");
        apply(&p, &mut d, &Op::Cut { on: true }).unwrap();
        assert_eq!(output_rows(&p, &d, 0)[1].led, Led::Bad);
        apply(&p, &mut d, &Op::Cut { on: false }).unwrap();
        apply(&p, &mut d, &Op::OutputSource { output: "phones".into(), source: OutSource::Mix("b".into()), confirmed: false }).unwrap();
        let r = &output_rows(&p, &d, 0)[0];
        assert_eq!((r.sub.as_str(), r.led, r.why), ("Mix B is empty", Led::Warn, true));
        d.monitor.level = OFF_DB;
        assert_eq!(output_rows(&p, &d, 0)[1].sub, "volume −∞");
        apply(&p, &mut d, &Op::Loopback { mix: None }).unwrap();
        let rec = &output_rows(&p, &d, 0)[3];
        assert_eq!((rec.sub.as_str(), rec.custom), ("Mics only", true));
        apply(&p, &mut d, &Op::Loopback { mix: Some("computer34".into()) }).unwrap();
        let rec = &output_rows(&p, &d, 0)[3];
        assert_eq!((rec.sub.as_str(), rec.custom), ("Mics + Computer 3–4", true));
        assert_eq!(rec.taps, [Tap::Row(12), Tap::Row(13)]);
    }

    #[test]
    fn output_rows_join_marks() {
        let (p, mut d) = desk();
        apply(&p, &mut d, &Op::Dim { on: true }).unwrap();
        apply(&p, &mut d, &Op::Listen { mode: Listen::Left }).unwrap();
        let rows = output_rows(&p, &d, 0);
        assert_eq!(rows[1].sub, "Main mix · quieter · mono, left ear");
        assert_eq!(rows[0].sub, "Main mix · mono, left ear", "Quieter acts on the speakers only");
        // A source per side, in words.
        apply(&p, &mut d, &Op::SendLevel { input: "mic1".into(), mix: "a".into(), db: 0.0 }).unwrap();
        apply(
            &p,
            &mut d,
            &Op::OutputSource {
                output: "phones".into(),
                source: OutSource::Sides(Side::Mono("a".into()), Side::Channel("computer3".into())),
                confirmed: false,
            },
        )
        .unwrap();
        let r = &output_rows(&p, &d, 1)[0];
        assert_eq!(r.sub, "Mix A / Computer 3");
        assert!(r.custom && r.hears_editing);
        assert_eq!(r.taps, [Tap::Bus(1), Tap::Row(12)]);
    }

    #[test]
    fn a_soloed_mix_plays_in_place_of_main() {
        let (p, mut d) = desk();
        apply(&p, &mut d, &Op::SendLevel { input: "mic1".into(), mix: "a".into(), db: 0.0 }).unwrap();
        apply(&p, &mut d, &Op::MixSolo { mix: Some("a".into()) }).unwrap();
        let rows = output_rows(&p, &d, 1);
        assert_eq!(rows[0].sub, "Mix A (solo)");
        assert_eq!(rows[0].taps, [Tap::Bus(1)]);
        assert!(rows[0].hears_editing);
        assert_eq!(master(&p, &d, 1).solo, Some(true));
        assert_eq!(master(&p, &d, 0).solo, None, "Main mix has no Solo");
    }

    #[test]
    fn a_bypassing_output_never_says_muted() {
        let (p, mut d) = desk();
        apply(&p, &mut d, &Op::SendLevel { input: "mic1".into(), mix: "a".into(), db: 0.0 }).unwrap();
        apply(&p, &mut d, &Op::OutputSource { output: "speakers".into(), source: OutSource::Mix("a".into()), confirmed: true }).unwrap();
        apply(&p, &mut d, &Op::Cut { on: true }).unwrap();
        apply(&p, &mut d, &Op::Dim { on: true }).unwrap();
        assert_eq!(output_rows(&p, &d, 0)[1].sub, "Mix A · knob bypassed");
    }

    #[test]
    fn hint_says_where_the_mix_is_heard() {
        let (p, mut d) = desk();
        assert_eq!(hint(&p, &d, 0), "Main mix is heard in Headphones, Speakers, Second speakers");
        assert_eq!(hint(&p, &d, 1), "Mix A is not played by any output");
        apply(&p, &mut d, &Op::OutputSource { output: "phones".into(), source: OutSource::Mix("a".into()), confirmed: false }).unwrap();
        assert_eq!(hint(&p, &d, 1), "Mix A is empty · nothing reaches Headphones");
    }

    #[test]
    fn strips_group_join_pairs_and_follow_the_optical_mode() {
        let (p, mut d) = desk();
        let g = groups(&p, &d, Some(48000), false);
        assert_eq!(g.iter().map(|x| x.kind).collect::<Vec<_>>(), [GroupKind::Mics, GroupKind::Digital, GroupKind::Computer]);
        assert_eq!(g[1].strips.len(), 4);
        assert_eq!((g[2].strips[0].name.as_str(), g[2].strips[0].sub.as_str()), ("Computer 1–2", "Computer 1–2"));
        assert_eq!(g[2].strips[0].rows, [10, 11]);
        let short = groups(&p, &d, Some(48000), true);
        assert_eq!((short[1].strips[0].name.as_str(), short[1].strips[0].sub.as_str()), ("1–2", "Digital"));
        apply(&p, &mut d, &Op::OpticalMode { mode: Optical::Spdif }).unwrap();
        let g = groups(&p, &d, Some(48000), false);
        assert_eq!(g[1].strips.len(), 1, "S/PDIF has two channels");
        apply(&p, &mut d, &Op::OpticalMode { mode: Optical::Adat }).unwrap();
        assert_eq!(groups(&p, &d, Some(96000), false)[1].strips.len(), 2, "SMUX halves ADAT");
        apply(&p, &mut d, &Op::Stereo { pair: "computer12".into(), on: false }).unwrap();
        assert_eq!(groups(&p, &d, Some(48000), false)[2].strips.len(), 4);
        apply(&p, &mut d, &Op::TalkbackSource { input: Some("mic2".into()) }).unwrap();
        assert_eq!(groups(&p, &d, Some(48000), false)[0].strips[1].sub, "Talkback");
    }

    #[test]
    fn talkback_says_where_it_is_heard() {
        let (p, mut d) = desk();
        assert_eq!(talk_note(&p, &d, None, None), ("No source: nothing to talk into".into(), true));
        assert_eq!(talk_note(&p, &d, Some("digi3"), Some(48000)).0, "No Digital 3 at 48 kHz: source set to none");
        apply(&p, &mut d, &Op::OpticalMode { mode: Optical::Spdif }).unwrap();
        assert_eq!(talk_note(&p, &d, Some("digi3"), Some(48000)).0, "No Digital 3 in S/PDIF: source set to none");
        apply(&p, &mut d, &Op::TalkbackSource { input: Some("mic2".into()) }).unwrap();
        assert_eq!(talk_note(&p, &d, None, None), ("In no mix: nobody hears it".into(), true));
        apply(&p, &mut d, &Op::SendLevel { input: "mic2".into(), mix: "a".into(), db: 0.0 }).unwrap();
        assert_eq!(talk_note(&p, &d, None, None).0, "Heard in A · silent until you talk");
        d.monitor.talkback = true;
        assert_eq!(talk_note(&p, &d, None, None).0, "Heard in A");
        let src = talk_sources(&p, &d, Some(48000));
        assert!(src.iter().any(|(g, k, _)| *g == GroupKind::Computer && k == "computer6"));
        assert!(src.iter().all(|(_, k, _)| k != "digi3"), "absent in S/PDIF");
    }

    #[test]
    fn inputs_page_follows_the_optical_mode() {
        let (p, mut d) = desk();
        apply(&p, &mut d, &Op::OpticalMode { mode: Optical::Spdif }).unwrap();
        let g = input_groups(&p, &d, Some(48000), Some(44100));
        assert_eq!(g[1].note, "S/PDIF, signal at 44.1 kHz");
        let InputLine::Row(r) = &g[1].lines[0] else { panic!() };
        assert_eq!(r.hw, "S/PDIF L–R");
        assert_eq!(
            g[1].lines[1],
            InputLine::Gone {
                label: "Digital 3–8".into(),
                why: "absent in S/PDIF mode · ADAT brings them back (Device → Optical input)".into()
            }
        );
        let InputLine::Row(mic) = &g[0].lines[0] else { panic!() };
        assert_eq!((mic.boost.clone(), mic.pair.clone()), (Some(("mic1".into(), false)), Some(("mics".into(), false))));
    }

    #[test]
    fn first_run_routes_say_what_each_output_gets() {
        use crate::desk::firstrun::{Connected, HearSelf, desk};
        let p = by_model("id14mk2").unwrap();
        let c = Connected { speakers: true, second_speakers: false, headphones: true, mics: vec![("mic1".into(), "MV7".into())] };
        let r = routes(&p, &desk(&p, &c, HearSelf::OwnMix));
        assert_eq!(r.iter().map(|x| x.name.as_str()).collect::<Vec<_>>(), ["Headphones", "Speakers", "To the computer"]);
        assert_eq!((r[0].mix, r[0].what.as_str()), (Some(1), "Computer + MV7"));
        assert_eq!((r[1].mix, r[1].what.as_str()), (Some(0), "Computer"));
        assert!(r[2].what.starts_with("MV7 + "), "{}", r[2].what);
    }

    #[test]
    fn the_big_knob_reads_after_quieter() {
        let (p, mut d) = desk();
        apply(&p, &mut d, &Op::Dim { on: true }).unwrap();
        let (v, unit) = speakers_label(&d);
        assert_eq!(unit, "dB · quieter");
        assert_eq!(v, format!("−{}", (20.0 - d.monitor.dim_depth).round() as i32));
        d.monitor.cut = true;
        assert_eq!(speakers_label(&d).0, "MUTE");
    }

    #[test]
    fn pipewire_hints_name_the_program() {
        use crate::ipc::{PipeWireNode, PipeWireStatus};
        let p = by_model("id14mk2").unwrap();
        let mut d = Desk::factory(&p);
        let node = |key: &str, app: &str| PipeWireNode {
            name: format!("{}{key}", crate::pwnodes::PREFIX),
            wanted: String::new(),
            running: Some(String::new()),
            apps: vec![app.to_string()],
        };
        let pw = |nodes| PipeWireStatus { profile: None, config_current: true, nodes };
        let h = pipewire_hint(&p, &d, &pw(vec![node("computer34", "Game")])).unwrap();
        assert!(h.starts_with("Game plays into") && h.ends_with("which is in no mix"), "{h}");
        assert_eq!(pipewire_hint(&p, &d, &pw(vec![node("computer12", "Firefox")])), None);
        let mic = d.input_idx("mic1").unwrap();
        d.inputs[mic].sends[0] = crate::desk::Send::open(0.0, 0.0);
        let h = pipewire_hint(&p, &d, &pw(vec![node("mix_recording", "Discord")])).unwrap();
        assert!(h.starts_with("Discord records Mix recording: ") && h.contains("the mics"), "{h}");
    }
}
