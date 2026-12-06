//! What runs next to the daemon: other programs holding the card, the
//! kernel's ALSA controls and PipeWire (spec §6.2, §7). All through
//! sysfs, /proc and the standard command-line tools.

use std::io::BufRead;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc::Sender;

use crate::transport::usb::CardInfo;

/// Programs that write to the card themselves.
const WRITERS: [&str; 2] = ["bid", "MixiD"];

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
        if WRITERS.contains(&comm.as_str()) {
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
    let mut child =
        Command::new("alsactl").args(["monitor", &format!("hw:{card}")]).stdout(Stdio::piped()).stderr(Stdio::null()).spawn()?;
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

/// Mute or unmute a PipeWire node by name. A missing node is not an error:
/// the config may not be installed.
pub fn set_node_mute(node: &str, on: bool) -> std::io::Result<bool> {
    let Some(id) = node_id(node)? else { return Ok(false) };
    let st = Command::new("wpctl").args(["set-mute", &id.to_string(), if on { "1" } else { "0" }]).status()?;
    Ok(st.success())
}

fn node_id(name: &str) -> std::io::Result<Option<u64>> {
    let out = Command::new("pw-dump").stderr(Stdio::null()).output()?;
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).map_err(std::io::Error::other)?;
    Ok(v.as_array()
        .into_iter()
        .flatten()
        .find_map(|o| (o.pointer("/info/props/node.name")?.as_str()? == name).then(|| o.get("id")?.as_u64()).flatten()))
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
