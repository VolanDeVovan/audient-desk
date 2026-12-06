//! The driver as systemd sees it, for Device → Driver (spec §5.1, §8.5).
//! The window runs these itself: they are about the daemon's unit, which
//! the daemon cannot restart from inside.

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
    let st = Command::new("systemctl").args(["--user", if on { "enable" } else { "disable" }, UNIT]).status().map_err(|e| e.to_string())?;
    if st.success() { Ok(()) } else { Err(format!("systemctl {} {UNIT} failed", if on { "enable" } else { "disable" })) }
}

/// Restart the driver: through systemd when it runs there, otherwise the
/// window starts it again on its next connect.
pub fn restart(u: &Unit) -> Result<(), String> {
    if u.active {
        let st = Command::new("systemctl").args(["--user", "restart", UNIT]).status().map_err(|e| e.to_string())?;
        return if st.success() { Ok(()) } else { Err(format!("systemctl restart {UNIT} failed")) };
    }
    let mut c = crate::daemon::connect(crate::ipc::Encoding::Binary).map_err(|e| e.to_string())?;
    c.request(crate::ipc::Req::Quit).map_err(|e| e.to_string())?;
    drop(c);
    std::thread::sleep(std::time::Duration::from_millis(300));
    crate::daemon::connect(crate::ipc::Encoding::Binary).map(drop).map_err(|e| e.to_string())
}

/// The driver's last log lines: the journal when it runs as a unit, the
/// file it writes when the window or CLI started it.
pub fn log(u: &Unit) -> String {
    if u.active
        && let Ok(out) = Command::new("journalctl").args(["--user", "-u", UNIT, "-n", "300", "--no-pager", "-o", "short-iso"]).output()
    {
        return String::from_utf8_lossy(&out.stdout).into_owned();
    }
    let path = crate::runtime::runtime_dir().join("audient-desk.log");
    match std::fs::read_to_string(&path) {
        Ok(t) => t.lines().rev().take(300).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("\n"),
        Err(e) => format!("{}: {e}", path.display()),
    }
}
