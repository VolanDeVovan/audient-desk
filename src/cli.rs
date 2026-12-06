//! Command-line client of the daemon (spec §8.10). Parsing lives here so it
//! can be tested without a daemon.

use anyhow::{Result, anyhow, bail};

use crate::desk::ops::{Op, fmt_db, fmt_pan, parse_pan};
use crate::desk::{Desk, Listen, OFF_DB, OutSource, Side};
use crate::ipc::{CardState, DeviceStatus, Problem, Status};

fn on_off(v: &str) -> Result<bool> {
    match v.to_ascii_lowercase().as_str() {
        "on" | "1" | "true" | "yes" => Ok(true),
        "off" | "0" | "false" | "no" => Ok(false),
        _ => bail!("expected on or off, got {v}"),
    }
}

pub fn parse_db(v: &str) -> Result<f32> {
    let t = v.trim().trim_end_matches("dB").trim_end_matches("db").trim();
    if matches!(t, "-inf" | "−∞" | "-∞" | "off") {
        return Ok(OFF_DB);
    }
    let x: f32 = t.replace('−', "-").parse().map_err(|_| anyhow!("expected a level in dB, got {v}"))?;
    if !x.is_finite() {
        bail!("expected a level in dB, got {v}");
    }
    Ok(x)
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
            Op::SendPan { input: s(input), mix: s(mix), pan: parse_pan(value).ok_or_else(|| anyhow!("pan is L100..C..R100"))? }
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

pub fn toggle(desk: &Desk, what: &str) -> Result<Op> {
    let m = &desk.monitor;
    Ok(match what {
        "cut" => Op::Cut { on: !m.cut },
        "dim" => Op::Dim { on: !m.dim },
        "alt" => Op::Alt { on: !m.alt },
        "phones-mute" => Op::PhonesMute { on: !m.phones_mute },
        "mono" => Op::Listen { mode: if m.listen == Listen::Mono { Listen::Stereo } else { Listen::Mono } },
        "difference" => Op::Listen { mode: if m.listen == Listen::Difference { Listen::Stereo } else { Listen::Difference } },
        "talkback" => Op::Talkback { on: !m.talkback },
        _ => bail!("toggle cut, dim, alt, mono, difference, talkback or phones-mute"),
    })
}

/// What the firmware index offers, for `firmware check`.
pub fn render_firmware(f: &crate::ipc::FirmwareStatus) -> String {
    let mut o = String::new();
    if let Some(e) = &f.error {
        o += &format!("Could not check: {e}\n");
    }
    match &f.update {
        Some(u) => o += &format!("Firmware {} is available: {}\nInstall it with `audient-desk firmware update`.\n", u.version, u.changelog),
        None if f.checked => o += "The firmware is up to date.\n",
        None => {}
    }
    if let Some(u) = &f.untested {
        o += &format!("Firmware {} is available, not yet tested with audient-desk: {}\n", u.version, u.changelog);
    }
    o
}

pub fn render_stage(s: Option<&crate::firmware::dfu::Stage>) -> String {
    use crate::firmware::dfu::Stage;
    match s {
        None => "Starting".into(),
        Some(Stage::Downloading) => "Downloading".into(),
        Some(Stage::Entering) => "Switching the interface to update mode".into(),
        // Tens of percent: a line per block would scroll the terminal away.
        Some(Stage::Writing { done, total }) => format!("Writing {}%", done * 10 / (*total).max(1) * 10),
        Some(Stage::Checking { done, total }) => format!("Checking {}%", done * 10 / (*total).max(1) * 10),
        Some(Stage::Reverting) => "Deleting the update".into(),
        Some(Stage::Restarting) => "Restarting the interface".into(),
    }
}

pub fn render_status(s: &Status) -> String {
    let mut out = String::new();
    for p in &s.problems {
        out += &match p {
            Problem::NotFound => "Interface not found\n".to_string(),
            Problem::NoAccess { device } => format!("{device}: no access to the interface; run `audient-desk udev install`\n"),
            Problem::UsedBy { device, process, pid } => format!("{device}: interface is used by {process} (pid {pid})\n"),
            Problem::InVirtualMachine { device } => format!("{device}: interface is in a virtual machine\n"),
            Problem::UpdateMode { device } => {
                format!("{device}: interface is in firmware update mode; run `audient-desk firmware update` or `firmware restart`\n")
            }
            Problem::Stopped { device } => format!("{device}: interface stopped responding; replug its USB cable\n"),
        };
    }
    for d in &s.devices {
        out += &render_device(d);
    }
    out
}

fn render_device(d: &DeviceStatus) -> String {
    let mut o = format!("{} ({}), firmware {}", d.name, d.id, d.firmware);
    match &d.state {
        CardState::Ok => {}
        CardState::ReadOnly { reason } => o += &format!(" — read-only: {reason}"),
        CardState::Halted { why } => o += &format!(" — stopped responding ({why}); replug its USB cable"),
    }
    o += "\n";
    if let Some(u) = &d.firmware_update.update {
        o += &format!("  firmware {} is available (you have {}): `audient-desk firmware update`\n", u.version, d.firmware);
    }
    if !d.first_run_done {
        o += "  first run not done: open the mixer or run `audient-desk setup`\n";
    }
    let m = &d.desk.monitor;
    o += &format!(
        "  speakers {}{}{}{}{}   headphones {}{}\n",
        fmt_db(m.level),
        if m.dim {
            ", quieter"
        } else if m.talkback {
            ", quieter by talkback"
        } else {
            ""
        },
        if m.cut { ", muted" } else { "" },
        if m.alt { ", second speakers" } else { "" },
        m.listen.mark().map(|x| format!(", {x}")).unwrap_or_default(),
        fmt_db(m.phones),
        if m.phones_mute { ", muted" } else { "" },
    );
    if let Some(k) = &m.solo {
        o += &format!("  solo             {} on the speakers and headphones\n", d.desk.mix_name(k));
    }
    let source = m.talkback_source.as_ref().and_then(|k| d.desk.input_idx(k)).map(|i| d.desk.inputs[i].name.clone());
    if m.talkback || source.is_some() {
        o += &format!("  talkback         {}{}\n", source.as_deref().unwrap_or("no source"), if m.talkback { ", talking" } else { "" });
    }
    if let Some(k) = &d.talkback_dropped {
        o += &format!("  talkback source {k} is gone with the optical mode or the rate: set to none\n");
    }
    if let Some(c) = &d.clock {
        o += &format!(
            "  clock            {} at {}{}{}\n",
            c.in_use.label(),
            crate::ipc::khz(c.rate),
            if d.desk.clock != c.in_use { format!(", {} preferred", d.desk.clock.label()) } else { String::new() },
            c.message.as_ref().map(|x| format!("\n  {}", x.text(false))).unwrap_or_default(),
        );
    }
    for out in d.desk.outputs.iter().filter(|x| x.visible) {
        let src = match &out.source {
            OutSource::Mix(k) => d.desk.mix_name(k),
            OutSource::Direct(p) => d.desk.pair(p).map(|x| x.name.clone()).unwrap_or_else(|| p.clone()),
            OutSource::Sides(l, r) => format!("{} left, {} right", side_name(&d.desk, l), side_name(&d.desk, r)),
        };
        o += &format!("  {:<16} {src}\n", out.key);
    }
    o += &format!(
        "  record           {}\n",
        d.desk.loopback.as_ref().map(|k| format!("mics + {}", d.desk.source_name(k))).unwrap_or_else(|| "mics only".into())
    );
    for (k, mix) in d.desk.mixes.iter().enumerate() {
        let open: Vec<String> = d
            .desk
            .inputs
            .iter()
            .filter(|i| i.sends[k].on && i.sends[k].level > OFF_DB)
            .map(|i| {
                format!(
                    "{} {}{}",
                    i.name,
                    fmt_db(i.sends[k].level),
                    if i.sends[k].pan != 0.0 { format!(" {}", fmt_pan(i.sends[k].pan)) } else { String::new() }
                )
            })
            .collect();
        o += &format!("  {:<16} {}\n", mix.name, if open.is_empty() { "empty".into() } else { open.join(", ") });
    }
    if let Some(p) = &d.preset {
        o += &format!("  preset {p}{}\n", if d.preset_changed { " (changed)" } else { "" });
    }
    if let Some(c) = &d.changed_outside {
        o += &format!("  changed outside audient-desk: {c} (restore or accept)\n");
    }
    if d.unverified_skipped > 0 {
        o += &format!("  {} settings are not yet verified on this interface and were not sent\n", d.unverified_skipped);
    }
    o
}

/// One side of an output, as the status shows it.
pub fn side_name(d: &crate::desk::Desk, s: &Side) -> String {
    match s {
        Side::Main => "Main".into(),
        Side::Mono(m) => format!("{} mono", d.mix_name(m)),
        Side::Channel(k) => d.input_idx(k).map(|i| d.inputs[i].name.clone()).unwrap_or_else(|| k.clone()),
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
