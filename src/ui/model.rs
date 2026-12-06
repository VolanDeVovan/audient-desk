//! What the window shows, computed from the profile and the desk: the
//! logic of the mockup without iced.

use crate::desk::{Desk, OFF_DB, OutSource};
use crate::profile::{BusKind, InputKind, OutKind, Profile};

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

pub fn fmt_level(db: f32) -> String {
    if db <= -89.95 { "−∞".into() } else { format!("{db:.1}").replace('-', "−") }
}

/// Typed input: `-6`, `−6`, `-inf`, `0`.
pub fn parse_level(s: &str) -> Option<f32> {
    let t = s.trim().replace('−', "-");
    if matches!(t.as_str(), "-inf" | "-∞" | "inf" | "off") {
        return Some(OFF_DB);
    }
    t.parse::<f32>().ok().filter(|x| x.is_finite())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Led {
    On,
    Off,
    Warn,
    Bad,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OutputRow {
    /// Output key, or `record` for To the computer.
    pub key: String,
    pub name: String,
    pub sub: String,
    pub led: Led,
    /// The mix this row plays, as a mix index.
    pub mix: Option<usize>,
    pub hears_editing: bool,
}

pub fn mix_letter(p: &Profile, k: usize) -> char {
    match p.file.buses[k].kind {
        BusKind::Main => 'M',
        _ => p.file.buses[k].key.chars().next().unwrap_or('?').to_ascii_uppercase(),
    }
}

fn mix_master_off(p: &Profile, d: &Desk, k: usize) -> bool {
    p.file.buses[k].master.as_ref().is_some_and(|m| m.audible) && d.mixes[k].master <= -89.95
}

pub fn output_rows(p: &Profile, d: &Desk, editing: usize) -> Vec<OutputRow> {
    let mut rows = Vec::new();
    // Headphones first, as on the panel.
    let mut outs: Vec<_> = d.outputs.iter().filter(|o| o.visible).collect();
    outs.sort_by_key(|o| p.output(&o.key).map(|x| x.kind != OutKind::Phones));
    for o in outs {
        let Some(def) = p.output(&o.key) else { continue };
        let phones = def.kind == OutKind::Phones;
        let mix = match &o.source {
            OutSource::Mix(m) => d.mix_idx(m),
            _ => None,
        };
        let bypass = Desk::bypasses_knob(p, &o.key, &o.source);
        // Mute speakers, Quieter and Second speakers act on the monitor
        // feed only (protocol §8): an output past the knob ignores them.
        let is_off = !bypass && ((o.key == "alt" && !d.monitor.alt) || (o.key == "speakers" && d.monitor.alt));
        let vol = if phones { d.monitor.phones } else { d.monitor.level };
        let why = if is_off {
            None
        } else if (!phones && !bypass && d.monitor.cut) || (phones && d.monitor.phones_mute) {
            Some("muted".to_string())
        } else if !bypass && vol <= -59.5 {
            Some("volume −∞".to_string())
        } else if let Some(k) = mix.filter(|k| d.mix_empty(p, *k)) {
            Some(format!("{} is empty", d.mixes[k].name))
        } else {
            mix.filter(|k| mix_master_off(p, d, *k)).map(|k| format!("{} master −∞", d.mixes[k].name))
        };
        let (sub, led) = if is_off {
            (format!("{} · off", def.hw_name), Led::Off)
        } else if let Some(w) = why {
            let led = if w == "muted" { Led::Bad } else { Led::Warn };
            (w, led)
        } else {
            let sub = match &o.source {
                OutSource::Direct(pk) => {
                    let name = d.pair(pk).map(|x| x.name.clone()).unwrap_or_else(|| pk.clone());
                    if bypass { format!("{name} · knob bypassed") } else { name }
                }
                OutSource::Split(a, b) => format!("{} left · {} right", d.mix_name(a), d.mix_name(b)),
                OutSource::Mix(_) if bypass && d.monitor.cut => format!("{} · knob bypassed, Mute speakers has no effect", def.hw_name),
                OutSource::Mix(_) if bypass => format!("{} · knob bypassed", def.hw_name),
                OutSource::Mix(_) if !phones && d.monitor.dim => format!("{} · quieter", def.hw_name),
                // Speakers play acts on the headphones too while they play
                // Main mix (spec §8.3).
                OutSource::Mix(m)
                    if phones && p.bus(m).is_some_and(|b| b.kind == BusKind::Main) && d.monitor.listen != crate::desk::Listen::Stereo =>
                {
                    let mode = match d.monitor.listen {
                        crate::desk::Listen::Mono => "mono",
                        crate::desk::Listen::Left => "left only",
                        _ => "right only",
                    };
                    format!("{} · {mode}", def.hw_name)
                }
                OutSource::Mix(_) => def.hw_name.clone(),
            };
            (sub, Led::On)
        };
        rows.push(OutputRow { key: o.key.clone(), name: def.label.clone(), sub, led, mix, hears_editing: mix == Some(editing) });
    }
    let lb = d.loopback.as_ref().and_then(|m| d.mix_idx(m));
    rows.push(OutputRow {
        key: "record".into(),
        name: "To the computer".into(),
        sub: lb.map(|k| format!("Mics + {}", d.mixes[k].name)).unwrap_or_else(|| "Mics only".into()),
        led: Led::On,
        mix: lb,
        hears_editing: false,
    });
    rows
}

/// The status line under the mixer: where the edited mix is heard.
pub fn hint(p: &Profile, d: &Desk, editing: usize) -> String {
    let name = &d.mixes[editing].name;
    let names: Vec<String> =
        output_rows(p, d, editing).into_iter().filter(|r| r.key != "record" && r.mix == Some(editing)).map(|r| r.name).collect();
    if names.is_empty() {
        format!("{name} is not played by any output")
    } else if d.mix_empty(p, editing) {
        format!("{name} is empty · nothing reaches {}", names.join(", "))
    } else {
        format!("{name} is heard in {}", names.join(", "))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Strip {
    /// The input whose sends the strip edits: the left one of a stereo pair.
    pub input: String,
    pub name: String,
    pub hw: String,
    pub stereo: bool,
    /// Matrix rows the meter shows.
    pub rows: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Group {
    pub name: &'static str,
    pub strips: Vec<Strip>,
}

pub fn groups(p: &Profile, d: &Desk) -> Vec<Group> {
    let mut out = vec![
        Group { name: "Mics", strips: vec![] },
        Group { name: "Digital 1–8", strips: vec![] },
        Group { name: "Computer", strips: vec![] },
    ];
    for (k, i) in p.file.inputs.iter().enumerate() {
        let st = &d.inputs[k];
        if !st.visible {
            continue;
        }
        let g = match i.kind {
            InputKind::Analogue => 0,
            InputKind::Daw => 2,
            _ => 1,
        };
        let strip = match d.pair_of(p, &i.key) {
            Some((pair, left)) if pair.stereo => {
                if !left {
                    continue;
                }
                let def = p.file.pairs.iter().find(|x| x.key == pair.key).unwrap();
                let r = def.inputs.iter().filter_map(|x| p.input(x)).map(|x| usize::from(x.row)).collect();
                // Under the user's name: the name the profile gives.
                Strip { input: i.key.clone(), name: pair.name.clone(), hw: def.label.clone(), stereo: true, rows: r }
            }
            _ => Strip { input: i.key.clone(), name: st.name.clone(), hw: i.label.clone(), stereo: false, rows: vec![usize::from(i.row)] },
        };
        out[g].strips.push(strip);
    }
    out.retain(|g| !g.strips.is_empty());
    out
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desk::ops::{Op, apply};
    use crate::profile::by_model;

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
    }

    #[test]
    fn output_rows_name_one_reason_for_silence() {
        let p = by_model("id14mk2").unwrap();
        let mut d = Desk::factory(&p);
        d.monitor.level = -20.0;
        d.monitor.phones = -20.0;
        let rows = output_rows(&p, &d, 0);
        assert_eq!(rows.iter().map(|r| r.key.as_str()).collect::<Vec<_>>(), ["phones", "speakers", "alt", "record"]);
        assert_eq!(rows[1].sub, "Line 1/2");
        assert_eq!(rows[2].sub, "Line 3/4 · off");
        assert_eq!(rows[3].sub, "Mics + Main mix");
        apply(&p, &mut d, &Op::Cut { on: true }).unwrap();
        assert_eq!(output_rows(&p, &d, 0)[1].sub, "muted");
        apply(&p, &mut d, &Op::Cut { on: false }).unwrap();
        apply(&p, &mut d, &Op::OutputSource { output: "phones".into(), source: OutSource::Mix("b".into()), confirmed: false }).unwrap();
        let r = &output_rows(&p, &d, 0)[0];
        assert_eq!((r.sub.as_str(), r.led), ("Mix B is empty", Led::Warn));
        d.monitor.level = OFF_DB;
        assert_eq!(output_rows(&p, &d, 0)[1].sub, "volume −∞");
        apply(&p, &mut d, &Op::Loopback { mix: None }).unwrap();
        assert_eq!(output_rows(&p, &d, 0)[3].sub, "Mics only");
    }

    #[test]
    fn hint_says_where_the_mix_is_heard() {
        let p = by_model("id14mk2").unwrap();
        let mut d = Desk::factory(&p);
        d.monitor.level = -20.0;
        d.monitor.phones = -20.0;
        // As in the mockup, an output switched off by Second speakers still counts.
        assert_eq!(hint(&p, &d, 0), "Main mix is heard in Headphones, Speakers, Second speakers");
        assert_eq!(hint(&p, &d, 1), "Mix A is not played by any output");
        apply(&p, &mut d, &Op::OutputSource { output: "phones".into(), source: OutSource::Mix("a".into()), confirmed: false }).unwrap();
        assert_eq!(hint(&p, &d, 1), "Mix A is empty · nothing reaches Headphones");
    }

    #[test]
    fn strips_group_and_join_stereo_pairs() {
        let p = by_model("id14mk2").unwrap();
        let mut d = Desk::factory(&p);
        let g = groups(&p, &d);
        assert_eq!(g.iter().map(|x| x.name).collect::<Vec<_>>(), ["Mics", "Digital 1–8", "Computer"]);
        assert_eq!(g[2].strips.len(), 3);
        assert_eq!(g[2].strips[0].hw, "Computer 1–2");
        assert_eq!(g[2].strips[0].rows, [10, 11]);
        apply(&p, &mut d, &Op::Stereo { pair: "computer12".into(), on: false }).unwrap();
        assert_eq!(groups(&p, &d)[2].strips.len(), 4);
    }

    #[test]
    fn pipewire_hints_name_the_program() {
        use crate::ipc::{PipeWireNode, PipeWireStatus};
        let p = by_model("id14mk2").unwrap();
        let mut d = crate::desk::Desk::factory(&p);
        let node = |key: &str, app: &str| PipeWireNode {
            name: format!("{}{key}", crate::pwnodes::PREFIX),
            wanted: String::new(),
            running: Some(String::new()),
            apps: vec![app.to_string()],
        };
        let pw = |nodes| PipeWireStatus { profile: None, config_current: true, nodes };
        let silent = d.pairs.iter().map(|x| x.key.clone()).find(|k| {
            let pdef = p.file.pairs.iter().find(|x| &x.key == k).unwrap();
            pdef.inputs.iter().filter_map(|i| d.input_idx(i)).all(|i| d.inputs[i].sends.iter().all(|s| !s.on || s.level <= OFF_DB))
        });
        // The factory desk leaves Computer 3–4 and 5–6 out of every mix.
        let k = silent.unwrap();
        let h = pipewire_hint(&p, &d, &pw(vec![node(&k, "Game")])).unwrap();
        assert!(h.starts_with("Game plays into") && h.ends_with("which is in no mix"), "{h}");
        // A pair in Main mix raises nothing, also while a mic is soloed.
        assert_eq!(pipewire_hint(&p, &d, &pw(vec![node("computer12", "Firefox")])), None);
        let mic1 = d.input_idx("mic1").unwrap();
        d.inputs[mic1].solo = true;
        assert_eq!(pipewire_hint(&p, &d, &pw(vec![node("computer12", "Firefox")])), None);
        d.inputs[mic1].solo = false;
        // Main mix to the computer with a mic in it.
        let main = d.mixes.iter().position(|m| d.is_main(&p, d.mix_idx(&m.key).unwrap())).unwrap();
        d.loopback = Some(d.mixes[main].key.clone());
        let mic = d.input_idx("mic1").unwrap();
        d.inputs[mic].sends[main].on = true;
        d.inputs[mic].sends[main].level = 0.0;
        d.inputs[mic].mute = false;
        let h = pipewire_hint(&p, &d, &pw(vec![node("mix_recording", "Discord")])).unwrap();
        assert!(h.starts_with("Discord records Mix recording: ") && h.contains("the mics"), "{h}");
    }
}
