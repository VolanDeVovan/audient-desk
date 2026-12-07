//! The status and the firmware's progress as text.

use crate::desk::fmt;
use crate::desk::{OutSource, Side};
use crate::ipc::{CardState, DeviceStatus, Problem, Status};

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

pub fn render_status(s: &Status) -> String {
    let mut out = String::new();
    for p in &s.problems {
        out += &match p {
            Problem::NotFound | Problem::InVirtualMachine => format!("{}\n", p.title()),
            Problem::NoAccess => format!("{}; run `audient-desk udev install`\n", p.title()),
            Problem::UsedBy { pid, .. } => format!("{} (pid {pid})\n", p.title()),
            Problem::UpdateMode => format!("{}; run `audient-desk firmware update` or `firmware restart`\n", p.title()),
            Problem::Stopped => format!("{}; replug its USB cable\n", p.title()),
        };
    }
    if let Some(d) = &s.device {
        out += &render_device(d);
    }
    out
}

fn render_device(d: &DeviceStatus) -> String {
    let mut o = format!("{}, firmware {}", d.name, d.firmware);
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
        fmt::db(m.level),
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
        fmt::db(m.phones),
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
            fmt::khz(c.rate),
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
            .filter(|i| i.sends[k].sounds())
            .map(|i| {
                format!(
                    "{} {}{}",
                    i.name,
                    fmt::db(i.sends[k].level),
                    if i.sends[k].pan != 0.0 { format!(" {}", fmt::pan(i.sends[k].pan)) } else { String::new() }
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
