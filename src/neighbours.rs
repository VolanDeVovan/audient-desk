//! What runs next to the daemon: other programs holding the card, the
//! kernel's ALSA controls and PipeWire (spec §6.2, §7). All through
//! sysfs, /proc and the standard command-line tools.

use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc::Sender;

use crate::transport::usb::CardInfo;

/// Programs that write to the card themselves.
const WRITERS: [&str; 2] = ["bid", "mixid"];

/// A program that writes to Audient cards: seen once is enough.
pub fn known_writer(name: &str) -> bool {
    WRITERS.contains(&name.to_ascii_lowercase().as_str())
}

/// The first process that writes to Audient cards or holds this card's
/// device node, by name and pid.
pub fn other_writer(info: &CardInfo) -> Option<(String, u32)> {
    let node = format!("/dev/bus/usb/{:03}/{:03}", info.bus, info.address);
    let me = std::process::id();
    for e in std::fs::read_dir("/proc").ok()?.flatten() {
        let Ok(pid) = e.file_name().to_string_lossy().parse::<u32>() else { continue };
        if pid == me {
            continue;
        }
        let comm = std::fs::read_to_string(e.path().join("comm")).unwrap_or_default().trim().to_string();
        if WRITERS.contains(&comm.to_ascii_lowercase().as_str()) {
            return Some((comm, pid));
        }
        if let Ok(fds) = std::fs::read_dir(e.path().join("fd"))
            && fds.flatten().any(|fd| std::fs::read_link(fd.path()).is_ok_and(|t| t == Path::new(&node)))
        {
            return Some((comm, pid));
        }
    }
    None
}

/// A virtual machine took the card: its audio interface is no longer
/// bound to `snd-usb-audio`.
pub fn in_vm(info: &CardInfo) -> bool {
    info.interfaces.iter().any(|i| i.class == 1) && info.audio_driver().is_none_or(|d| d != "snd-usb-audio")
}

/// ALSA card number of this USB device, once the kernel created it.
pub fn alsa_card(info: &CardInfo) -> Option<u32> {
    let sysfs = info.sysfs.as_ref()?;
    let dev = sysfs.file_name()?.to_string_lossy().into_owned();
    let dir = sysfs.join(format!("{dev}:1.0")).join("sound");
    std::fs::read_dir(dir).ok()?.flatten().find_map(|e| e.file_name().to_string_lossy().strip_prefix("card")?.parse().ok())
}

/// Kernel controls on registers the model owns (spec §7). Clock validity,
/// the clock selector and the channel maps are the kernel's own.
pub fn owned_control(name: &str) -> bool {
    ["Monitor Mix Playback Volume", "ADAT-8 Volume", "Input Gain Control", "Phase Inverter Control"].iter().any(|c| name.contains(c))
}

/// Watch the card's ALSA controls (the kernel's, on registers the model
/// owns) and send the names of those that change. Ends with the card.
pub fn watch_alsa(card: u32, tx: Sender<String>) -> Result<std::thread::JoinHandle<()>, alsa::Error> {
    let ctl = alsa::Ctl::new(&format!("hw:{card}"), false)?;
    ctl.subscribe_events(true)?;
    let thread = std::thread::Builder::new().name("alsa-watch".into()).spawn(move || {
        // A blocking read; it fails when the card goes away.
        while let Ok(ev) = ctl.read() {
            let Some(ev) = ev else { continue };
            if !ev.get_mask().value() {
                continue;
            }
            if let Ok(name) = ev.get_id().get_name()
                && owned_control(name)
                && tx.send(name.to_string()).is_err()
            {
                break;
            }
        }
    });
    thread.map_err(|_| alsa::Error::unsupported("spawning the ALSA watch"))
}

/// PipeWire node names the packaged config creates (spec §7).
pub const MIX_RECORDING_NODE: &str = "audient_desk.mix_recording";

/// Mute or unmute a PipeWire node by id.
pub fn set_mute(id: u64, on: bool) -> std::io::Result<bool> {
    let st = Command::new("wpctl").args(["set-mute", &id.to_string(), if on { "1" } else { "0" }]).stderr(Stdio::null()).status()?;
    Ok(st.success())
}

/// The PipeWire graph as `pw-dump` prints it.
pub fn pw_dump() -> std::io::Result<serde_json::Value> {
    let out = Command::new("pw-dump").stderr(Stdio::null()).output()?;
    serde_json::from_slice(&out.stdout).map_err(std::io::Error::other)
}

/// A node's id and its mute as PipeWire has it now (`None`: not shown).
pub fn node_mute_in(dump: &serde_json::Value, name: &str) -> Option<(u64, Option<bool>)> {
    let o = dump.as_array()?.iter().find(|o| o.pointer("/info/props/node.name").and_then(|v| v.as_str()) == Some(name))?;
    Some((o.get("id")?.as_u64()?, o.pointer("/info/params/Props/0/mute").and_then(|v| v.as_bool())))
}

/// Restart the user's PipeWire, so it creates the nodes with the names in
/// the config. Every stream is interrupted: only on the user's request.
pub fn restart_pipewire() -> std::io::Result<bool> {
    let st = Command::new("systemctl")
        .args(["--user", "restart", "pipewire.service", "pipewire-pulse.service", "wireplumber.service"])
        .stderr(Stdio::null())
        .status()?;
    Ok(st.success())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_nodes_mute_is_read_from_its_props() {
        let dump = serde_json::json!([
            { "id": 7, "info": { "props": { "node.name": "other" } } },
            { "id": 9, "info": { "props": { "node.name": MIX_RECORDING_NODE }, "params": { "Props": [ { "mute": true } ] } } },
        ]);
        assert_eq!(node_mute_in(&dump, MIX_RECORDING_NODE), Some((9, Some(true))));
        assert_eq!(node_mute_in(&dump, "other"), Some((7, None)));
        assert_eq!(node_mute_in(&dump, "missing"), None);
    }

    #[test]
    fn owned_controls_are_the_models_registers() {
        assert!(owned_control("Input Gain Control"));
        assert!(!owned_control("Audient Internal Clock Validity"));
    }
}
