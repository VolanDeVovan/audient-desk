//! The driver as systemd sees it (spec §5.1, §8.5). Clients run these
//! themselves: they are about the daemon's unit, which the daemon cannot
//! restart from inside, and a client asks whether the unit is installed
//! before it starts a driver of its own.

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

/// Start or restart the driver: through systemd when the unit is installed
/// (running or stopped: a client never starts a driver beside the unit),
/// otherwise the window starts it again on its next connect. The unit is
/// read again here: the window's copy is only fetched on the Device page.
pub fn restart() -> Result<(), String> {
    if unit().installed {
        let st = Command::new("systemctl").args(["--user", "restart", UNIT]).status().map_err(|e| e.to_string())?;
        return if st.success() { Ok(()) } else { Err(format!("systemctl restart {UNIT} failed")) };
    }
    match crate::ipc::connect(crate::ipc::Encoding::Binary) {
        Ok(mut c) => {
            c.request(crate::ipc::Req::Quit).map_err(|e| e.to_string())?;
        }
        // An older driver refuses this window's protocol, Quit included.
        Err(crate::ipc::ClientError::DaemonOlder { .. }) => terminate_peer()?,
        Err(e) => return Err(e.to_string()),
    }
    let start = std::time::Instant::now();
    loop {
        std::thread::sleep(std::time::Duration::from_millis(200));
        match crate::ipc::connect(crate::ipc::Encoding::Binary) {
            Ok(_) => return Ok(()),
            Err(crate::ipc::ClientError::DaemonOlder { .. }) if start.elapsed() < std::time::Duration::from_secs(10) => continue,
            Err(e) => return Err(e.to_string()),
        }
    }
}

/// SIGTERM to the process behind the driver's socket, if it is this program.
fn terminate_peer() -> Result<(), String> {
    let s = std::os::unix::net::UnixStream::connect(crate::runtime::socket_path()).map_err(|e| e.to_string())?;
    let cred = rustix::net::sockopt::socket_peercred(&s).map_err(|e| e.to_string())?;
    let exe = std::fs::read_link(format!("/proc/{}/exe", cred.pid.as_raw_nonzero())).map_err(|e| e.to_string())?;
    if !exe.file_name().is_some_and(|n| n.to_string_lossy().starts_with("audient-desk")) {
        return Err(format!("the driver's socket belongs to {}", exe.display()));
    }
    rustix::process::kill_process(cred.pid, rustix::process::Signal::TERM).map_err(|e| e.to_string())
}

/// The driver's last log lines: the journal when it runs as a unit, the
/// file it writes when the window or CLI started it.
pub fn log(u: &Unit) -> String {
    if u.active
        // `-a`: a line with color codes is otherwise shown as «blob data».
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
