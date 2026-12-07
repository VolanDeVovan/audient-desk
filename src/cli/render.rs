//! The status and the firmware's progress as text for a person. The words
//! are the window's (`desk::explain`); the keys beside them are what `get`
//! and `set` take.

use crate::desk::explain::{self, Heard};
use crate::desk::{Desk, Origin, fmt};
use crate::ipc::{CardState, DeviceStatus, Problem, Status};
use crate::profile::{self, Profile};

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

pub fn render_stage(s: Option<&crate::ipc::Stage>) -> String {
    s.map_or("Starting".into(), |s| s.line())
}

/// The first line: the interface, or why there is none.
pub fn headline(s: &Status) -> String {
    if let Some(p) = s.problems.first() {
        return p.title();
    }
    let Some(d) = &s.device else { return "Interface not found".into() };
    let mut parts = vec![d.name.clone(), format!("firmware {}", d.firmware)];
    if let Some(c) = &d.clock {
        parts.push(format!("{} · {} clock", fmt::khz(c.rate), c.in_use.label()));
    }
    if let Some(p) = &d.preset {
        parts.push(format!("preset {p}{}", if d.preset_changed { " (changed)" } else { "" }));
    }
    match &d.state {
        CardState::Ok => {}
        CardState::ReadOnly { reason } => parts.push(format!("read-only: {reason}")),
        CardState::Halted { .. } => parts.push("stopped responding".into()),
    }
    parts.join(" · ")
}

/// What needs the user, each with what to do about it.
fn notes(s: &Status, p: Option<&Profile>) -> Vec<String> {
    let mut v: Vec<String> = s
        .problems
        .iter()
        .filter_map(|x| match x {
            Problem::NotFound | Problem::InVirtualMachine => None,
            Problem::NoAccess => Some("run `sudo audient-desk udev install`".into()),
            Problem::UsedBy { pid, process } => Some(format!("quit {process} (pid {pid})")),
            Problem::UpdateMode => Some("run `audient-desk firmware update` or `firmware restart`".into()),
            Problem::Stopped => Some("replug its USB cable".into()),
        })
        .collect();
    if let Some(job) = &s.firmware
        && job.running
    {
        v.push(format!("firmware: {}", render_stage(job.stage.as_ref())));
    }
    let Some(d) = &s.device else { return v };
    if let CardState::Halted { why } = &d.state {
        v.push(format!("the interface stopped responding ({why}): replug its USB cable"));
    }
    if !d.first_run_done {
        v.push("first run not done: run `audient-desk setup` or open the mixer".into());
    }
    if let Some(u) = &d.firmware_update.update {
        v.push(format!("firmware {} is available (you have {}): `audient-desk firmware update`", u.version, d.firmware));
    }
    if let Some(m) = d.clock.as_ref().and_then(|c| c.message.as_ref()) {
        v.push(m.text(false));
    }
    if let Some(c) = &d.changed_outside {
        v.push(format!("changed outside audient-desk: {c}; `audient-desk outside restore` or `outside accept`"));
    }
    if let Some(b) = &d.broken_state {
        v.push(format!("the saved settings could not be read and are kept as {b}; the interface started from factory settings"));
    }
    if d.unverified_skipped > 0 {
        v.push(format!("{} settings are not yet verified on this interface and were not sent", d.unverified_skipped));
    }
    if let Some(pw) = &d.pipewire {
        if let Some(p) = p
            && let Some(h) = explain::apps_hint(p, &d.desk, |key| {
                pw.nodes.iter().find(|n| n.key == key).map(|n| n.apps.join(", ")).filter(|a| !a.is_empty())
            })
        {
            v.push(h);
        }
        let old: Vec<String> = pw
            .nodes
            .iter()
            .filter_map(|n| n.running.as_ref().filter(|r| **r != n.wanted).map(|r| format!("{} as {r}", n.wanted)))
            .collect();
        if !old.is_empty() {
            v.push(format!(
                "PipeWire still runs {} under the old name; it takes the new one at its next start \
                 (`systemctl --user restart pipewire pipewire-pulse wireplumber` cuts the sound for a moment)",
                old.join(", ")
            ));
        }
    }
    v
}

pub fn render_status(s: &Status) -> String {
    let p = s.device.as_ref().and_then(|d| profile::by_model(&d.model));
    let mut o = headline(s) + "\n";
    for n in notes(s, p.as_deref()) {
        o += &format!("  {n}\n");
    }
    if let (Some(d), Some(p)) = (&s.device, &p) {
        o += &render_desk(p, d);
    }
    o
}

fn volume(db: f32, origin: Origin) -> String {
    match origin {
        Origin::Unknown => "volume not read yet".into(),
        Origin::Knob => "set by the knob".into(),
        _ => fmt::db(db),
    }
}

fn render_desk(p: &Profile, d: &DeviceStatus) -> String {
    let desk = &d.desk;
    let m = &desk.monitor;
    let mut rows: Vec<[String; 3]> = explain::output_lines(p, desk)
        .into_iter()
        .map(|l| {
            let def = p.output(&l.key);
            // A volume where it is heard through the knob: not beside a
            // reason it is silent, nor on an output that bypasses the knob.
            let through_knob = matches!(l.heard, Heard::Plays | Heard::Muted)
                && d.desk.output(&l.key).is_some_and(|o| !Desk::bypasses_knob(p, &o.key, &o.source));
            let vol = match def.map(|x| (x.kind, x.monitor_role)) {
                _ if !through_knob => String::new(),
                Some((profile::OutKind::Phones, _)) => volume(m.phones, m.phones_origin),
                Some((_, profile::MonitorRole::Main)) => volume(m.level, m.level_origin),
                Some((_, profile::MonitorRole::Alt)) => volume(m.level, m.level_origin),
                _ => String::new(),
            };
            [l.key, l.words, vol]
        })
        .collect();
    rows.push(["record".into(), explain::record_words(desk), String::new()]);
    let mut o = "\n".to_string();
    let w = rows.iter().map(|r| r[1].chars().count()).max().unwrap_or(0);
    for [k, words, vol] in &rows {
        o += format!("  {k:<9} {words:<w$}  {vol}").trim_end();
        o += "\n";
    }
    o += "\n";
    for (k, (mix, bus)) in desk.mixes.iter().zip(&p.file.buses).enumerate() {
        let mut parts = Vec::new();
        if bus.master.as_ref().is_some_and(|x| x.audible) {
            parts.push(format!("master {}", fmt::db(mix.master)));
        }
        let sends: Vec<String> = desk
            .inputs
            .iter()
            .filter(|i| desk.leader(p, &i.key) == i.key && i.sends[k].sounds())
            .map(|i| {
                let s = i.sends[k];
                let pan = if s.pan != 0.0 { format!(" {}", fmt::pan(s.pan)) } else { String::new() };
                format!("{} {}{pan}", strip_name(p, desk, &i.key), fmt::db(s.level))
            })
            .collect();
        parts.push(if sends.is_empty() { "empty".into() } else { sends.join(", ") });
        o += &format!("  {:<9} {}: {}\n", mix.key, mix.name, parts.join(" · "));
    }
    let marks: Vec<String> = desk
        .inputs
        .iter()
        .filter(|i| desk.leader(p, &i.key) == i.key)
        .filter_map(|i| {
            let on: Vec<&str> = [(i.mute, "muted"), (i.solo, "solo"), (i.boost, "+10 dB"), (i.polarity, "polarity")]
                .into_iter()
                .filter_map(|(b, w)| b.then_some(w))
                .collect();
            (!on.is_empty()).then(|| format!("{} {}", strip_name(p, desk, &i.key), on.join(", ")))
        })
        .collect();
    if !marks.is_empty() {
        o += &format!("  {:<9} {}\n", "inputs", marks.join("; "));
    }
    if m.talkback || m.talkback_source.is_some() || d.talkback_dropped.is_some() {
        let (note, _) = explain::talk_note(p, desk, d.talkback_dropped.as_deref(), d.clock.as_ref().map(|c| c.rate));
        let source = m.talkback_source.as_deref().and_then(|k| desk.input_idx(k)).map(|i| desk.inputs[i].name.clone());
        let talking = if m.talkback { "talking · " } else { "" };
        o += &format!("  {:<9} {talking}{}{note}\n", "talkback", source.map(|s| format!("{s}: ")).unwrap_or_default());
    }
    o
}

/// An input as a strip names it: a linked pair by the pair's name.
fn strip_name(p: &Profile, d: &Desk, input: &str) -> String {
    match d.pair_of(p, input) {
        Some((pair, _)) if pair.stereo => pair.name.clone(),
        _ => d.input_idx(input).map(|i| d.inputs[i].name.clone()).unwrap_or_else(|| input.into()),
    }
}
