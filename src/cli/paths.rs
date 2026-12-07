//! Every setting of the desk as a path and a value (spec §8.10): one table
//! for `get`, `set` and `watch`. What `get` prints, `set` takes back.

use anyhow::{Result, anyhow, bail};

use crate::desk::ops::{Level, Op};
use crate::desk::{Clock, Desk, FKey, Listen, Optical, Origin, OutSource, Side, fmt, is_off};
use crate::profile::{BusKind, MonitorRole, OutKind, Profile};

/// What a path holds, and so what `set` takes for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A level in dB: `-6dB`, `-inf`, or a step `+2`, `-2`.
    Level,
    Pan,
    /// `on`, `off`, `toggle`.
    Switch,
    /// A switch that also takes `only`.
    Solo,
    Text,
    /// One of the words the path lists.
    Choice,
}

/// One path with its value now.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub path: String,
    /// The path as spec §8.10 lists it: `mix.<m>.<i>.level`.
    pub pattern: String,
    pub kind: Kind,
    pub value: String,
}

/// A level as `get` prints it and `set` takes it: `-6.0dB`, `+1.5dB`, `-inf`.
pub fn level_text(db: f32) -> String {
    if is_off(db) {
        "-inf".into()
    } else if db.abs() < 0.05 {
        "0.0dB".into()
    } else {
        format!("{db:+.1}dB")
    }
}

fn switch_text(on: bool) -> String {
    if on { "on" } else { "off" }.into()
}

/// An output's source as `set` takes it: `a`, `computer34`, `a+computer3`.
pub fn source_text(main: &str, s: &OutSource) -> String {
    let side = |s: &Side| match s {
        Side::Main => main.to_string(),
        Side::Mono(m) => m.clone(),
        Side::Channel(k) => k.clone(),
    };
    match s {
        OutSource::Mix(m) | OutSource::Direct(m) => m.clone(),
        OutSource::Sides(l, r) => format!("{}+{}", side(l), side(r)),
    }
}

fn parse_source(main: &str, v: &str) -> OutSource {
    if let Some((a, b)) = v.split_once('+') {
        let side = |x: &str| match x {
            _ if x == main => Side::Main,
            _ if x.starts_with("computer") => Side::Channel(x.into()),
            _ => Side::Mono(x.into()),
        };
        return OutSource::Sides(side(a), side(b));
    }
    if v.starts_with("computer") {
        return OutSource::Direct(v.into());
    }
    OutSource::Mix(v.into())
}

fn main_key(p: &Profile) -> &str {
    p.file.buses.iter().find(|b| b.kind == BusKind::Main).map_or("main", |b| b.key.as_str())
}

/// Every path of this model with its value on this desk, in the order
/// `get` prints them.
pub fn entries(p: &Profile, d: &Desk) -> Vec<Entry> {
    let mut v = Vec::new();
    let mut put = |path: String, pattern: &str, kind: Kind, value: String| v.push(Entry { path, pattern: pattern.into(), kind, value });
    // A linked pair is set through its left input (spec §8.2): the right
    // one has no paths of its own for what the pair shares.
    let leaders: Vec<_> = d.inputs.iter().filter(|i| d.leader(p, &i.key) == i.key).collect();
    for (k, (mix, bus)) in d.mixes.iter().zip(&p.file.buses).enumerate() {
        let m = &mix.key;
        put(format!("mix.{m}.name"), "mix.<m>.name", Kind::Text, mix.name.clone());
        if bus.master.as_ref().is_some_and(|x| x.audible) {
            put(format!("mix.{m}.master"), "mix.<m>.master", Kind::Level, level_text(mix.master));
        }
        if bus.kind == BusKind::Cue && p.solo_code(m).is_some() {
            put(format!("mix.{m}.solo"), "mix.<m>.solo", Kind::Switch, switch_text(d.monitor.solo.as_ref() == Some(m)));
        }
        for i in &leaders {
            let s = i.sends[k];
            put(format!("mix.{m}.{}.send", i.key), "mix.<m>.<i>.send", Kind::Switch, switch_text(s.on));
            put(format!("mix.{m}.{}.level", i.key), "mix.<m>.<i>.level", Kind::Level, level_text(s.level));
            put(format!("mix.{m}.{}.pan", i.key), "mix.<m>.<i>.pan", Kind::Pan, fmt::pan(s.pan));
        }
    }
    for i in &d.inputs {
        let k = &i.key;
        let def = p.input(k);
        let leader = d.leader(p, k) == k;
        put(format!("input.{k}.name"), "input.<i>.name", Kind::Text, i.name.clone());
        if leader {
            put(format!("input.{k}.mute"), "input.<i>.mute", Kind::Switch, switch_text(i.mute));
            put(format!("input.{k}.solo"), "input.<i>.solo", Kind::Solo, switch_text(i.solo));
        }
        if def.is_some_and(|x| x.caps.polarity) {
            put(format!("input.{k}.polarity"), "input.<i>.polarity", Kind::Switch, switch_text(i.polarity));
        }
        if leader && def.is_some_and(|x| x.caps.boost) {
            put(format!("input.{k}.boost"), "input.<i>.boost", Kind::Switch, switch_text(i.boost));
        }
    }
    for pair in &d.pairs {
        let k = &pair.key;
        put(format!("pair.{k}.name"), "pair.<p>.name", Kind::Text, pair.name.clone());
        put(format!("pair.{k}.stereo"), "pair.<p>.stereo", Kind::Switch, switch_text(pair.stereo));
        put(format!("pair.{k}.sum"), "pair.<p>.sum", Kind::Switch, switch_text(pair.sum_to_mono));
    }
    let m = &d.monitor;
    let main = main_key(p);
    for o in &d.outputs {
        let Some(def) = p.output(&o.key) else { continue };
        let k = &o.key;
        put(format!("output.{k}.source"), "output.<o>.source", Kind::Choice, source_text(main, &o.source));
        put(format!("output.{k}.visible"), "output.<o>.visible", Kind::Switch, switch_text(o.visible));
        // The monitor section's controls belong to the output they act on.
        let volume = |db: f32, known: bool| if known { level_text(db) } else { "unknown".into() };
        match (def.kind, def.monitor_role) {
            (OutKind::Phones, _) => {
                let known = !matches!(m.phones_origin, Origin::Knob | Origin::Unknown);
                put(format!("output.{k}.volume"), "output.phones.volume", Kind::Level, volume(m.phones, known));
                put(format!("output.{k}.mute"), "output.phones.mute", Kind::Switch, switch_text(m.phones_mute));
            }
            (_, MonitorRole::Main) => {
                let known = m.level_origin != Origin::Unknown;
                put(format!("output.{k}.volume"), "output.speakers.volume", Kind::Level, volume(m.level, known));
                put(format!("output.{k}.cut"), "output.speakers.cut", Kind::Switch, switch_text(m.cut));
                put(format!("output.{k}.dim"), "output.speakers.dim", Kind::Switch, switch_text(m.dim));
                put(format!("output.{k}.dim_depth"), "output.speakers.dim_depth", Kind::Level, level_text(m.dim_depth));
            }
            (_, MonitorRole::Alt) => {
                put(format!("output.{k}.on"), "output.alt.on", Kind::Switch, switch_text(m.alt));
                put(format!("output.{k}.trim"), "output.alt.trim", Kind::Level, level_text(m.alt_trim));
            }
            _ => {}
        }
    }
    put("output.record.source".into(), "output.record.source", Kind::Choice, d.loopback.clone().unwrap_or_else(|| "mics".into()));
    put("talkback.talk".into(), "talkback.talk", Kind::Switch, switch_text(m.talkback));
    put("talkback.source".into(), "talkback.source", Kind::Choice, m.talkback_source.clone().unwrap_or_else(|| "none".into()));
    put("listen".into(), "listen", Kind::Choice, m.listen.key().into());
    put(
        "clock.preferred".into(),
        "clock.preferred",
        Kind::Choice,
        match d.clock {
            Clock::Internal => "internal",
            Clock::Optical => "optical",
        }
        .into(),
    );
    if p.file.optical.is_some() {
        let mode = match d.optical {
            Optical::Adat => "adat",
            Optical::Spdif => "spdif",
        };
        put("device.optical".into(), "device.optical", Kind::Choice, mode.into());
    }
    if let Some(f) = d.fkeys.first() {
        put("device.function_key".into(), "device.function_key", Kind::Choice, f.key().into());
    }
    v
}

/// The entries `get` prints for these arguments: a path, or the start of
/// paths (`mix.a`); nothing named, all of them.
pub fn select<'a>(all: &'a [Entry], wanted: &[String]) -> Result<Vec<&'a Entry>> {
    if wanted.is_empty() {
        return Ok(all.iter().collect());
    }
    let mut out = Vec::new();
    for w in wanted {
        let w = w.trim_end_matches('.');
        let before = out.len();
        out.extend(all.iter().filter(|e| e.path == w || e.path.strip_prefix(w).is_some_and(|r| r.starts_with('.'))));
        if out.len() == before {
            bail!("no path {w}; `audient-desk get` lists them all");
        }
    }
    Ok(out)
}

enum LevelIn {
    To(f32),
    By(f32),
}

/// `-6dB`, `0dB`, `-inf`: a level; `+2`, `-2`: a step. A bare number is
/// neither: written without its minus, `6` would be a loud level.
fn parse_level(v: &str) -> Result<LevelIn> {
    let t = v.trim().replace('−', "-");
    let absolute = t.ends_with("dB") || t.ends_with("db") || matches!(t.as_str(), "-inf" | "-∞");
    if absolute {
        return fmt::parse_level(&t).map(LevelIn::To).ok_or_else(|| anyhow!("expected a level such as -6dB, got {v}"));
    }
    if t.starts_with('+') || t.starts_with('-') {
        return t
            .parse::<f32>()
            .ok()
            .filter(|x| x.is_finite())
            .map(LevelIn::By)
            .ok_or_else(|| anyhow!("expected a step such as +2, got {v}"));
    }
    bail!("write a level with dB (-6dB), -inf, or a step with its sign (+2, -2)")
}

fn parse_switch(v: &str, now: &str) -> Result<bool> {
    match v {
        "on" => Ok(true),
        "off" => Ok(false),
        "toggle" => Ok(now != "on"),
        _ => bail!("expected on, off or toggle, got {v}"),
    }
}

/// `set <path> <value>` on this desk → one change. `toggle` flips what the
/// desk holds now; a step is left for the daemon to resolve. `yes`
/// answers the knob-bypass question in advance.
pub fn write(p: &Profile, d: &Desk, path: &str, value: &str, yes: bool) -> Result<Op> {
    let all = entries(p, d);
    let e = all.iter().find(|e| e.path == path).ok_or_else(|| anyhow!("no path {path}; `audient-desk get` lists them all"))?;
    let s = |x: &str| x.to_string();
    let parts: Vec<&str> = path.split('.').collect();
    let on = || parse_switch(value, &e.value);
    // A level to the op that sets it, or a step of the named level.
    let level = |level: Level, to: fn(f32) -> Op| -> Result<Op> {
        Ok(match parse_level(value)? {
            LevelIn::To(db) => to(db),
            LevelIn::By(by) => Op::Step { level, by },
        })
    };
    let choice = |what: &str, words: &[&str]| -> Result<String> {
        if words.contains(&value) { Ok(value.to_string()) } else { bail!("{what} is {}", words.join(", ")) }
    };
    Ok(match parts.as_slice() {
        ["mix", m, "name"] => Op::RenameMix { mix: s(m), name: s(value) },
        ["mix", m, "master"] => match parse_level(value)? {
            LevelIn::To(db) => Op::Master { mix: s(m), db },
            LevelIn::By(by) => Op::Step { level: Level::Master { mix: s(m) }, by },
        },
        ["mix", m, "solo"] => Op::MixSolo { mix: on()?.then(|| s(m)) },
        ["mix", m, i, "send"] => Op::SendOn { input: s(i), mix: s(m), on: on()? },
        ["mix", m, i, "level"] => match parse_level(value)? {
            LevelIn::To(db) => Op::SendLevel { input: s(i), mix: s(m), db },
            LevelIn::By(by) => Op::Step { level: Level::Send { input: s(i), mix: s(m) }, by },
        },
        ["mix", m, i, "pan"] => {
            Op::SendPan {
                input: s(i), mix: s(m), pan: fmt::parse_pan(value).ok_or_else(|| anyhow!("pan is L100…C…R100, got {value}"))?
            }
        }
        ["input", i, "name"] => Op::RenameInput { input: s(i), name: s(value) },
        ["input", i, "mute"] => Op::Mute { input: s(i), on: on()? },
        // `only` solos it alone, as Ctrl+click does.
        ["input", i, "solo"] if value == "only" => Op::SoloOnly { input: s(i) },
        ["input", i, "solo"] => Op::Solo { input: s(i), on: on()? },
        ["input", i, "polarity"] => Op::Polarity { input: s(i), on: on()? },
        ["input", i, "boost"] => Op::Boost { input: s(i), on: on()? },
        ["pair", k, "name"] => Op::RenamePair { pair: s(k), name: s(value) },
        ["pair", k, "stereo"] => Op::Stereo { pair: s(k), on: on()? },
        ["pair", k, "sum"] => Op::SumToMono { pair: s(k), on: on()? },
        ["output", "record", "source"] => Op::Loopback { mix: (value != "mics").then(|| s(value)) },
        ["output", o, "source"] => Op::OutputSource { output: s(o), source: parse_source(main_key(p), value), confirmed: yes },
        ["output", o, "visible"] => Op::Visible { output: s(o), on: on()? },
        ["output", _, "volume"] if e.pattern == "output.phones.volume" => level(Level::Phones, |db| Op::PhonesLevel { db })?,
        ["output", _, "volume"] => level(Level::Speakers, |db| Op::MonitorLevel { db })?,
        ["output", _, "mute"] => Op::PhonesMute { on: on()? },
        ["output", _, "cut"] => Op::Cut { on: on()? },
        ["output", _, "dim"] => Op::Dim { on: on()? },
        ["output", _, "dim_depth"] => level(Level::DimDepth, |db| Op::DimDepth { db })?,
        ["output", _, "on"] => Op::Alt { on: on()? },
        ["output", _, "trim"] => level(Level::AltTrim, |db| Op::AltTrim { db })?,
        ["talkback", "talk"] => Op::Talkback { on: on()? },
        ["talkback", "source"] => Op::TalkbackSource { input: (value != "none").then(|| s(value)) },
        ["listen"] => {
            let k = choice("listen", &Listen::ALL.map(|l| l.key()))?;
            Op::Listen { mode: Listen::ALL.into_iter().find(|l| l.key() == k).unwrap() }
        }
        ["clock", "preferred"] => Op::PreferredClock {
            clock: if choice("the clock", &["internal", "optical"])? == "internal" { Clock::Internal } else { Clock::Optical },
        },
        ["device", "optical"] => {
            Op::OpticalMode { mode: if choice("the optical mode", &["adat", "spdif"])? == "adat" { Optical::Adat } else { Optical::Spdif } }
        }
        ["device", "function_key"] => {
            let k = choice("the function key", &FKey::ALL.map(|k| k.key()))?;
            Op::FunctionKey { key: 0, mode: FKey::parse(&k).unwrap() }
        }
        _ => unreachable!("every entry has a writer: {path}"),
    })
}

/// A volume above 0 dB is refused here, before the daemon clamps it: it
/// is most likely a forgotten minus.
pub fn check_volume(op: &Op) -> Result<()> {
    match op {
        Op::MonitorLevel { db } | Op::PhonesLevel { db } if *db > 0.0 => bail!("a volume is 0dB at most"),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desk::OFF_DB;
    use crate::desk::ops::apply;
    use crate::profile::by_model;

    fn desk() -> (std::sync::Arc<Profile>, Desk) {
        let p = by_model("id14mk2").unwrap();
        let mut d = Desk::factory(&p);
        // As after a change from the app: what a volume write leaves.
        d.monitor.level_origin = Origin::App;
        d.monitor.phones_origin = Origin::App;
        (p, d)
    }

    /// What `get` prints, `set` takes back and changes nothing.
    #[test]
    fn every_value_get_prints_set_takes_back() {
        let (p, mut d) = desk();
        apply(&p, &mut d, &Op::OutputSource { output: "phones".into(), source: parse_source("main", "b+computer3"), confirmed: true })
            .unwrap();
        apply(&p, &mut d, &Op::SendPan { input: "mic1".into(), mix: "a".into(), pan: -0.3 }).unwrap();
        for e in entries(&p, &d) {
            // A level opens a closed send, as a fader does.
            if e.pattern == "mix.<m>.<i>.level" && all_off(&d, &e.path) {
                continue;
            }
            let op = write(&p, &d, &e.path, &e.value, true).unwrap_or_else(|x| panic!("{}: {x}", e.path));
            let mut again = d.clone();
            apply(&p, &mut again, &op).unwrap_or_else(|x| panic!("{} {}: {x}", e.path, e.value));
            assert_eq!(again, d, "{} {}", e.path, e.value);
        }
    }

    fn all_off(d: &Desk, path: &str) -> bool {
        let [_, m, i, _] = path.split('.').collect::<Vec<_>>()[..] else { return false };
        let k = d.mix_idx(m).unwrap();
        !d.inputs[d.input_idx(i).unwrap()].sends[k].on
    }

    #[test]
    fn values_have_one_grammar() {
        let (p, d) = desk();
        let w = |path: &str, v: &str| write(&p, &d, path, v, false);
        assert_eq!(w("mix.a.mic1.level", "-6dB").unwrap(), Op::SendLevel { input: "mic1".into(), mix: "a".into(), db: -6.0 });
        assert_eq!(w("mix.a.mic1.level", "-inf").unwrap(), Op::SendLevel { input: "mic1".into(), mix: "a".into(), db: OFF_DB });
        assert_eq!(
            w("mix.a.mic1.level", "-6").unwrap(),
            Op::Step { level: Level::Send { input: "mic1".into(), mix: "a".into() }, by: -6.0 }
        );
        assert_eq!(w("output.speakers.volume", "+2").unwrap(), Op::Step { level: Level::Speakers, by: 2.0 });
        assert_eq!(w("output.phones.volume", "-30dB").unwrap(), Op::PhonesLevel { db: -30.0 });
        assert!(w("output.speakers.volume", "12").is_err(), "a bare number is refused");
        assert!(check_volume(&w("output.speakers.volume", "+5dB").unwrap()).is_err());
        assert_eq!(w("output.speakers.cut", "toggle").unwrap(), Op::Cut { on: true });
        assert_eq!(w("input.mic1.solo", "only").unwrap(), Op::SoloOnly { input: "mic1".into() });
        assert_eq!(w("output.record.source", "mics").unwrap(), Op::Loopback { mix: None });
        assert_eq!(
            w("output.phones.source", "main+computer1").unwrap(),
            Op::OutputSource {
                output: "phones".into(),
                source: OutSource::Sides(Side::Main, Side::Channel("computer1".into())),
                confirmed: false
            }
        );
        assert!(w("mix.a.mic1.level", "loud").is_err());
        assert!(w("monitor.quieter", "on").is_err(), "an unknown path");
        assert!(w("mix.main.master", "-6dB").is_err(), "Main mix has no master");
    }

    #[test]
    fn get_selects_a_path_or_what_starts_with_it() {
        let (p, d) = desk();
        let all = entries(&p, &d);
        let one = select(&all, &["output.speakers.volume".into()]).unwrap();
        assert_eq!(one.len(), 1);
        let mix = select(&all, &["mix.a".into()]).unwrap();
        assert!(mix.iter().all(|e| e.path.starts_with("mix.a.")) && mix.len() > 3);
        assert!(select(&all, &["mix.ab".into()]).is_err());
    }
}
