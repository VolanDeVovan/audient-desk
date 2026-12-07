//! What `set`, `volume` and the switches mean: text to an operation.
//! Parsing is apart from the commands so it is tested without a daemon.

use anyhow::{Result, anyhow, bail};

use crate::desk::fmt;
use crate::desk::ops::Op;
use crate::desk::{Desk, Listen, OFF_DB, OutSource, Side};

fn on_off(v: &str) -> Result<bool> {
    match v.to_ascii_lowercase().as_str() {
        "on" | "1" | "true" | "yes" => Ok(true),
        "off" | "0" | "false" | "no" => Ok(false),
        _ => bail!("expected on or off, got {v}"),
    }
}

pub fn parse_db(v: &str) -> Result<f32> {
    fmt::parse_level(v).ok_or_else(|| anyhow!("expected a level in dB, got {v}"))
}

/// `output.phones.source` values: a mix, a computer pair, or `L+R` with a
/// side each: `main`, a mix summed to mono, or one computer channel
/// (`computer1` … `computer6`), as spec §8.10 writes `a+b`.
pub fn parse_source(v: &str) -> OutSource {
    if let Some((a, b)) = v.split_once('+') {
        let side = |x: &str| match x {
            "main" => Side::Main,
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

/// `set <path> <value>` → one operation.
pub fn parse_set(path: &str, value: &str, yes: bool) -> Result<Op> {
    let parts: Vec<&str> = path.split('.').collect();
    let s = |x: &str| x.to_string();
    Ok(match parts.as_slice() {
        ["mix", mix, "master"] => Op::Master { mix: s(mix), db: parse_db(value)? },
        ["mix", mix, "name"] => Op::RenameMix { mix: s(mix), name: s(value) },
        ["mix", mix, "copy_from"] => Op::CopyMix { from: s(value), to: s(mix) },
        ["mix", mix, input, "level"] => Op::SendLevel { input: s(input), mix: s(mix), db: parse_db(value)? },
        ["mix", mix, input, "pan"] => {
            Op::SendPan { input: s(input), mix: s(mix), pan: fmt::parse_pan(value).ok_or_else(|| anyhow!("pan is L100..C..R100"))? }
        }
        ["mix", mix, input, "on"] => Op::SendOn { input: s(input), mix: s(mix), on: on_off(value)? },
        ["input", input, "mute"] => Op::Mute { input: s(input), on: on_off(value)? },
        // `only` solos it alone, as Ctrl+click does.
        ["input", input, "solo"] if value == "only" => Op::SoloOnly { input: s(input) },
        ["input", input, "solo"] => Op::Solo { input: s(input), on: on_off(value)? },
        ["input", input, "polarity"] => Op::Polarity { input: s(input), on: on_off(value)? },
        ["input", input, "boost"] => Op::Boost { input: s(input), on: on_off(value)? },
        ["input", input, "name"] => Op::RenameInput { input: s(input), name: s(value) },
        ["pair", pair, "stereo"] => Op::Stereo { pair: s(pair), on: on_off(value)? },
        ["pair", pair, "mono"] => Op::SumToMono { pair: s(pair), on: on_off(value)? },
        ["pair", pair, "name"] => Op::RenamePair { pair: s(pair), name: s(value) },
        ["output", output, "source"] => Op::OutputSource { output: s(output), source: parse_source(value), confirmed: yes },
        ["output", output, "visible"] => Op::Visible { output: s(output), on: on_off(value)? },
        ["record", "source"] => Op::Loopback { mix: (value != "mics").then(|| s(value)) },
        ["monitor", "quieter"] => Op::Dim { on: on_off(value)? },
        ["monitor", "quieter_depth"] => Op::DimDepth { db: parse_db(value)? },
        ["monitor", "mute_speakers"] => Op::Cut { on: on_off(value)? },
        ["monitor", "second_speakers"] => Op::Alt { on: on_off(value)? },
        ["monitor", "second_trim"] => Op::AltTrim { db: parse_db(value)? },
        ["monitor", "phones_mute"] => Op::PhonesMute { on: on_off(value)? },
        ["monitor", "talkback"] => Op::Talkback { on: on_off(value)? },
        ["monitor", "listen"] => Op::Listen {
            mode: Listen::ALL
                .into_iter()
                .find(|l| l.key() == value)
                .ok_or_else(|| anyhow!("listen is stereo, mono, left, right or difference"))?,
        },
        ["monitor", "talkback_source"] => Op::TalkbackSource { input: (value != "none").then(|| s(value)) },
        ["mix", mix, "solo"] => Op::MixSolo { mix: on_off(value)?.then(|| s(mix)) },
        ["device", "function_key"] => Op::FunctionKey {
            key: 0,
            mode: crate::desk::FKey::parse(value)
                .ok_or_else(|| anyhow!("the function key is {}", crate::desk::FKey::ALL.map(|k| k.key()).join(", ")))?,
        },
        ["device", "optical"] => Op::OpticalMode {
            mode: match value {
                "adat" => crate::desk::Optical::Adat,
                "spdif" => crate::desk::Optical::Spdif,
                _ => bail!("the optical mode is adat or spdif"),
            },
        },
        ["clock", "preferred"] => Op::PreferredClock {
            clock: match value {
                "internal" => crate::desk::Clock::Internal,
                "optical" | "optical1" => crate::desk::Clock::Optical,
                _ => bail!("the clock is internal or optical"),
            },
        },
        _ => bail!("unknown path {path}; see `audient-desk set --help`"),
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VolumeTarget {
    Speakers,
    Phones,
}

/// `volume [speakers|phones] (+1|-1|<dB>)` against the current desk.
pub fn volume(target: VolumeTarget, change: &str) -> Result<Op> {
    let absolute = change.ends_with("dB") || change.ends_with("db") || change.contains("inf");
    if !(absolute || change.starts_with('+') || change.starts_with('-')) {
        // A bare number is most likely a level with its minus forgotten:
        // taken as written it would be full volume.
        bail!("write a level with dB (-30dB) or a step with its sign (+2, -2)");
    }
    if absolute {
        let db = parse_db(change)?;
        if db > 0.0 {
            bail!("the level is 0 dB at most");
        }
        let db = db.max(OFF_DB);
        return Ok(match target {
            VolumeTarget::Speakers => Op::MonitorLevel { db },
            VolumeTarget::Phones => Op::PhonesLevel { db },
        });
    }
    // A step is resolved by the daemon from what it knows then: this
    // client's copy of the level may be behind the knob.
    let by: f32 = change.parse().map_err(|_| anyhow!("expected +N, -N or a level such as -30dB"))?;
    Ok(match target {
        VolumeTarget::Speakers => Op::MonitorStep { by },
        VolumeTarget::Phones => Op::PhonesStep { by },
    })
}

/// A switch the command line flips by name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Toggle {
    Cut,
    Dim,
    Alt,
    Talkback,
}

impl Toggle {
    /// The operation that sets the switch.
    pub fn set(self, on: bool) -> Op {
        match self {
            Toggle::Cut => Op::Cut { on },
            Toggle::Dim => Op::Dim { on },
            Toggle::Alt => Op::Alt { on },
            Toggle::Talkback => Op::Talkback { on },
        }
    }

    /// The operation that flips it from what the desk has now.
    pub fn flip(self, desk: &Desk) -> Op {
        let m = &desk.monitor;
        self.set(!match self {
            Toggle::Cut => m.cut,
            Toggle::Dim => m.dim,
            Toggle::Alt => m.alt,
            Toggle::Talkback => m.talkback,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::by_model;

    #[test]
    fn set_paths() {
        assert_eq!(parse_set("mix.a.mic1.level", "-6", false).unwrap(), Op::SendLevel { input: "mic1".into(), mix: "a".into(), db: -6.0 });
        assert_eq!(
            parse_set("mix.a.mic1.level", "-inf", false).unwrap(),
            Op::SendLevel { input: "mic1".into(), mix: "a".into(), db: OFF_DB }
        );
        assert_eq!(
            parse_set("mix.main.mic1.pan", "L30", false).unwrap(),
            Op::SendPan { input: "mic1".into(), mix: "main".into(), pan: -0.3 }
        );
        assert_eq!(
            parse_set("output.phones.source", "a", false).unwrap(),
            Op::OutputSource { output: "phones".into(), source: OutSource::Mix("a".into()), confirmed: false }
        );
        assert_eq!(
            parse_set("output.phones.source", "a+computer3", true).unwrap(),
            Op::OutputSource {
                output: "phones".into(),
                source: OutSource::Sides(Side::Mono("a".into()), Side::Channel("computer3".into())),
                confirmed: true
            }
        );
        assert_eq!(parse_source("a+b"), OutSource::Sides(Side::Mono("a".into()), Side::Mono("b".into())));
        assert_eq!(parse_source("main+computer1"), OutSource::Sides(Side::Main, Side::Channel("computer1".into())));
        assert_eq!(parse_set("record.source", "mics", false).unwrap(), Op::Loopback { mix: None });
        assert!(parse_set("mix.a.mic1.level", "loud", false).is_err());
        assert!(parse_set("nothing", "1", false).is_err());
    }

    #[test]
    fn volume_steps_stay_in_range() {
        let p = by_model("id14mk2").unwrap();
        let mut d = Desk::factory(&p);
        let step = |d: &mut Desk, t, c: &str| {
            crate::desk::ops::apply(&p, d, &volume(t, c).unwrap()).unwrap();
        };
        d.monitor.level = -1.0;
        d.monitor.level_origin = crate::desk::Origin::Hardware;
        step(&mut d, VolumeTarget::Speakers, "+2");
        assert_eq!(d.monitor.level, 0.0);
        step(&mut d, VolumeTarget::Speakers, "-2");
        assert_eq!(d.monitor.level, -2.0);
        assert_eq!(volume(VolumeTarget::Speakers, "-30.5dB").unwrap(), Op::MonitorLevel { db: -30.5 });
        assert!(volume(VolumeTarget::Speakers, "12").is_err());
        assert!(volume(VolumeTarget::Speakers, "+5dB").is_err());
        // Not read since the card opened: a step starts from silence.
        d.monitor.level_origin = crate::desk::Origin::Unknown;
        step(&mut d, VolumeTarget::Speakers, "-1");
        assert_eq!(d.monitor.level, crate::desk::OFF_DB);
        // A knob turn makes the saved headphone level stale.
        d.monitor.phones = -10.0;
        d.monitor.phones_origin = crate::desk::Origin::Knob;
        step(&mut d, VolumeTarget::Phones, "+1");
        assert_eq!(d.monitor.phones, -60.0);
        step(&mut d, VolumeTarget::Phones, "+1");
        assert_eq!(d.monitor.phones, -59.0);
    }
}
