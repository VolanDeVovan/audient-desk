//! What runs next to the daemon: other programs holding the card, the
//! kernel's ALSA controls and PipeWire (spec §6.2, §7). All through
//! sysfs, /proc and the standard command-line tools.

use std::io::BufRead;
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

/// Run `alsactl monitor` on the card and send the names of changed
/// controls the model owns. Ends with the card.
pub fn watch_alsa(card: u32, tx: Sender<String>) -> std::io::Result<std::thread::JoinHandle<()>> {
    let mut cmd = Command::new("alsactl");
    cmd.args(["monitor", &format!("hw:{card}")]).stdout(Stdio::piped()).stderr(Stdio::null());
    // Outside systemd nothing else reaps it when the daemon dies.
    // SAFETY: prctl is async-signal-safe and touches no memory of the parent.
    unsafe {
        std::os::unix::process::CommandExt::pre_exec(&mut cmd, || {
            rustix::process::set_parent_process_death_signal(Some(rustix::process::Signal::KILL)).map_err(std::io::Error::from)
        });
    }
    let mut child = cmd.spawn()?;
    let out = child.stdout.take().unwrap();
    std::thread::Builder::new().name("alsa-monitor".into()).spawn(move || {
        for line in std::io::BufReader::new(out).lines().map_while(Result::ok) {
            if let Some(name) = parse_alsa_event(&line)
                && owned_control(&name)
                && tx.send(name).is_err()
            {
                break;
            }
        }
        let _ = child.kill();
        let _ = child.wait();
    })
}

/// `node hw:2, #6 (2,0,0,Monitor Mix Playback Volume,0) VALUE` → the name.
pub fn parse_alsa_event(line: &str) -> Option<String> {
    if !line.trim_end().ends_with("VALUE") {
        return None;
    }
    let inner = line.split_once('(')?.1.rsplit_once(')')?.0;
    let mut parts = inner.splitn(4, ',');
    parts.nth(3).and_then(|rest| rest.rsplit_once(',')).map(|(name, _)| name.to_string())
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

pub fn node_id_in(dump: &serde_json::Value, name: &str) -> Option<u64> {
    dump.as_array()?.iter().find_map(|o| (o.pointer("/info/props/node.name")?.as_str()? == name).then(|| o.get("id")?.as_u64()).flatten())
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
    fn alsa_monitor_lines() {
        assert_eq!(
            parse_alsa_event("node hw:2, #6 (2,0,0,Monitor Mix Playback Volume,0) VALUE").as_deref(),
            Some("Monitor Mix Playback Volume")
        );
        assert_eq!(parse_alsa_event("node hw:2, #6 (2,0,0,Monitor Mix Playback Volume,0) INFO"), None);
        assert!(owned_control("Input Gain Control"));
        assert!(!owned_control("Audient Internal Clock Validity"));
    }
}
