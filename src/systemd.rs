//! The user's systemd units: the driver's (spec §5.1, §8.5) and PipeWire's
//! (spec §7). Clients run these themselves: the daemon cannot restart its
//! own unit from inside, a client asks whether the unit is installed before
//! it starts a driver of its own, and PipeWire belongs to the session, not
//! to the card.

use std::process::{Command, Stdio};

pub const UNIT: &str = "audient-desk.service";

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Unit {
    /// The unit file exists for this user.
    pub installed: bool,
    pub active: bool,
    /// Starts with the graphical session.
    pub enabled: bool,
    /// The unit comes from the system configuration (NixOS, /etc), so the
    /// user cannot enable or disable it with systemctl.
    pub managed: bool,
}

fn systemctl(args: &[&str]) -> Option<String> {
    let out = Command::new("systemctl").arg("--user").args(args).stderr(Stdio::null()).output().ok()?;
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

pub fn unit() -> Unit {
    // A window on the simulator talks to its own daemon, never the unit.
    if crate::runtime::simulated() {
        return Unit::default();
    }
    let Some(show) = systemctl(&["show", UNIT, "-p", "LoadState,ActiveState,UnitFileState,FragmentPath"]) else { return Unit::default() };
    let get = |k: &str| show.lines().find_map(|l| l.strip_prefix(k)?.strip_prefix('=')).unwrap_or("").to_string();
    let path = get("FragmentPath");
    Unit {
        installed: get("LoadState") == "loaded",
        active: get("ActiveState") == "active",
        enabled: get("UnitFileState") == "enabled" || get("UnitFileState") == "linked-runtime" || get("UnitFileState") == "enabled-runtime",
        managed: path.starts_with("/nix/store")
            || path.starts_with("/etc/")
            || path.starts_with("/usr/")
            || get("UnitFileState") == "static",
    }
}

pub fn set_enabled(on: bool) -> Result<(), String> {
    if crate::runtime::simulated() {
        return Err("the simulator has no unit".into());
    }
    let st = Command::new("systemctl").args(["--user", if on { "enable" } else { "disable" }, UNIT]).status().map_err(|e| e.to_string())?;
    if st.success() { Ok(()) } else { Err(format!("systemctl {} {UNIT} failed", if on { "enable" } else { "disable" })) }
}

/// Start or restart the unit.
pub fn restart_unit() -> Result<(), String> {
    let st = Command::new("systemctl").args(["--user", "restart", UNIT]).status().map_err(|e| e.to_string())?;
    if st.success() { Ok(()) } else { Err(format!("systemctl restart {UNIT} failed")) }
}

/// Restart the user's PipeWire, so it creates the nodes with the names in
/// the config. Every stream is interrupted: only on the user's request.
/// The window runs it, like the unit's restart: it is about the user's
/// session, not the card. The error says what systemctl said.
pub fn restart_pipewire() -> Result<(), String> {
    // The simulator's driver writes no node config: nothing to rename.
    if crate::runtime::simulated() {
        return Err("the simulator does not manage PipeWire".into());
    }
    let out = Command::new("systemctl")
        .args(["--user", "restart", "pipewire.service", "pipewire-pulse.service", "wireplumber.service"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .output()
        .map_err(|e| format!("Restarting PipeWire: systemctl: {e}"))?;
    if out.status.success() {
        return Ok(());
    }
    let why = String::from_utf8_lossy(&out.stderr);
    let why = why.trim();
    Err(if why.is_empty() { "Restarting PipeWire failed".into() } else { format!("Restarting PipeWire failed: {why}") })
}

/// The driver's last log lines: the journal when it runs as a unit, the
/// file it writes when the window or CLI started it.
pub fn log(u: &Unit) -> String {
    if u.active
        // `-a`: a line with color codes is otherwise shown as "blob data".
        && let Ok(out) = Command::new("journalctl").args(["--user", "-u", UNIT, "-n", "300", "--no-pager", "-a", "-o", "short-iso"]).output()
    {
        return String::from_utf8_lossy(&out.stdout).lines().map(journal_line).collect::<Vec<_>>().join("\n");
    }
    let path = crate::runtime::runtime_dir().join("audient-desk.log");
    match std::fs::read_to_string(&path) {
        Ok(t) => t.lines().rev().take(300).collect::<Vec<_>>().into_iter().rev().map(strip_ansi).collect::<Vec<_>>().join("\n"),
        Err(e) => format!("{}: {e}", path.display()),
    }
}

fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            // CSI: up to and including the final letter.
            for c in chars.by_ref() {
                if c.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// `2026-12-06T16:55:50+02:00 desktop systemd[1321]: text` as
/// `12-06 16:55:50  text`: the host and the process say nothing here. The
/// driver's own lines lose the time tracing wrote before the journal's and
/// the crate's module path.
fn journal_line(line: &str) -> String {
    let line = strip_ansi(line);
    let Some((stamp, rest)) = line.split_once(' ') else { return line };
    let Some(time) = stamp.get(5..19).filter(|_| stamp.len() >= 19 && stamp.as_bytes()[10] == b'T') else { return line };
    let Some((_, msg)) = rest.split_once(": ") else { return line };
    let msg = msg.trim_start();
    let msg = match msg.split_once(' ') {
        Some((t, m)) if t.len() > 20 && t.ends_with('Z') && t.as_bytes()[10] == b'T' => m.trim_start(),
        _ => msg,
    };
    let msg = match msg.split_once(' ') {
        Some((level, m)) if ["ERROR", "WARN", "INFO", "DEBUG", "TRACE"].contains(&level) => match m.split_once(": ") {
            Some((target, m)) if target.starts_with("audient_desk") => format!("{level} {m}"),
            _ => msg.to_string(),
        },
        _ => msg.to_string(),
    };
    format!("{}  {msg}", time.replace('T', " "))
}

#[cfg(test)]
mod tests {
    use super::journal_line;

    #[test]
    fn journal_lines_lose_host_process_and_second_stamp() {
        assert_eq!(
            journal_line("2026-12-06T16:55:50+02:00 desktop systemd[1321]: Started audient-desk driver."),
            "12-06 16:55:50  Started audient-desk driver."
        );
        assert_eq!(
            journal_line(
                "2026-12-06T16:35:58+02:00 desktop audient-desk[1433180]: \x1b[2m2026-12-06T14:35:58.633750Z\x1b[0m \x1b[31mERROR\x1b[0m \x1b[2maudient_desk::daemon::firmware\x1b[0m\x1b[2m:\x1b[0m firmware: short answer"
            ),
            "12-06 16:35:58  ERROR firmware: short answer"
        );
        assert_eq!(
            journal_line("2026-12-06T16:42:01+02:00 desktop audient-desk[1]:  ERROR nusb::error: interface is busy"),
            "12-06 16:42:01  ERROR nusb::error: interface is busy"
        );
        assert_eq!(journal_line("   wall clock time"), "   wall clock time");
    }
}
