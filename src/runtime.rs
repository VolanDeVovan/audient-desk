//! Paths and the one-process-per-user lock (spec §5.1, §5.5).

use std::fs::File;
use std::os::fd::AsFd;
use std::path::PathBuf;

/// `$XDG_RUNTIME_DIR`, or the directory logind gives the user when the
/// variable is missing (sudo, a bare shell): the lock and the halt markers
/// must be the same files for the daemon and `lab`.
pub fn runtime_dir() -> PathBuf {
    if cfg!(test) {
        return test_dir().join("run");
    }
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(format!("/run/user/{}", rustix::process::getuid().as_raw())))
}

/// Where a unit test's sockets, lock and files live: a test must never
/// reach the user's driver, hence the card, nor the user's settings.
fn test_dir() -> PathBuf {
    std::env::temp_dir().join(format!("audient-desk-test-{}", std::process::id()))
}

pub fn config_dir() -> PathBuf {
    if cfg!(test) {
        return test_dir().join("config");
    }
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("audient-desk")
}

/// `AUDIENT_DESK_SIM=1` runs the daemon on a simulated card, for working
/// on the window and the CLI without touching hardware.
pub fn simulated() -> bool {
    std::env::var_os("AUDIENT_DESK_SIM").is_some_and(|v| v == "1")
}

pub fn socket_path() -> PathBuf {
    runtime_dir().join(if simulated() { "audient-desk-sim.sock" } else { "audient-desk.sock" })
}

/// The open mixer window listens here; a second `mixer` raises it.
pub fn mixer_socket_path() -> PathBuf {
    runtime_dir().join(if simulated() { "audient-desk-mixer-sim.sock" } else { "audient-desk-mixer.sock" })
}

pub fn lock_path() -> PathBuf {
    runtime_dir().join("audient-desk.lock")
}

/// Marker of a card that stopped responding, per plug-in of the card.
pub fn halt_marker(instance: &str) -> PathBuf {
    runtime_dir().join("audient-desk").join(format!("halted-{instance}"))
}

/// Remove halt markers of card instances that left the bus: replugging is
/// the cure for a stopped card (spec §6.4).
pub fn clear_stale_halt_markers(present: &[String]) {
    let dir = runtime_dir().join("audient-desk");
    let Ok(entries) = std::fs::read_dir(&dir) else { return };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if let Some(inst) = name.strip_prefix("halted-")
            && !present.iter().any(|p| p == inst)
        {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// Exclusive lock held by whoever talks to the cards: the daemon or `lab`.
/// A second reader of the event flags would steal them (protocol §11).
pub struct Lock {
    _file: File,
}

impl Lock {
    pub fn try_acquire() -> std::io::Result<Option<Lock>> {
        let path = lock_path();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let file = File::options().create(true).truncate(false).write(true).open(&path)?;
        match rustix::fs::flock(file.as_fd(), rustix::fs::FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => Ok(Some(Lock { _file: file })),
            Err(rustix::io::Errno::WOULDBLOCK) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_test_cannot_reach_the_users_driver_or_settings() {
        let own = test_dir();
        for path in [socket_path(), mixer_socket_path(), lock_path(), halt_marker("x"), config_dir()] {
            assert!(path.starts_with(&own), "{}", path.display());
            if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR") {
                assert!(!path.starts_with(dir), "{}", path.display());
            }
        }
    }
}
