//! A client's end of the socket, and how a client finds a driver to talk
//! to: the one that runs, or one it starts (spec §5.1).

use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::time::{Duration, Instant};

use super::{
    ClientMsg, DaemonError, Encoding, Event, Hello, PROTOCOL, Reply, Req, ServerMsg, Welcome, decode, encode, read_frame, write_frame,
};

/// How long a request waits for its reply.
pub const REPLY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("the driver is not running")]
    NotRunning,
    #[error("the driver is older than this program (driver {daemon}, this {client}); restart the driver")]
    DaemonOlder { daemon: String, client: String },
    #[error("the driver refused: {0}")]
    Refused(String),
    #[error(transparent)]
    Daemon(#[from] DaemonError),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// A connection to the daemon.
pub struct Client {
    stream: UnixStream,
    enc: Encoding,
    next_id: u64,
    /// Events that arrived while waiting for a reply.
    pending: std::collections::VecDeque<Event>,
}

impl Client {
    pub fn connect(path: &Path, enc: Encoding) -> Result<Client, ClientError> {
        let mut stream = UnixStream::connect(path).map_err(|_| ClientError::NotRunning)?;
        let hello = Hello { protocol: PROTOCOL, version: env!("CARGO_PKG_VERSION").into(), encoding: enc };
        write_frame(&mut stream, &serde_json::to_vec(&hello).map_err(std::io::Error::other)?)?;
        stream.set_read_timeout(Some(Duration::from_secs(5)))?;
        let w: Welcome = read_frame(&mut stream)?
            .ok_or(ClientError::NotRunning)
            .and_then(|b| serde_json::from_slice(&b).map_err(|e| std::io::Error::other(e).into()))?;
        stream.set_read_timeout(None)?;
        if let Some(why) = w.refused {
            return Err(if w.protocol < PROTOCOL {
                ClientError::DaemonOlder { daemon: w.version, client: env!("CARGO_PKG_VERSION").into() }
            } else {
                ClientError::Refused(why)
            });
        }
        Ok(Client { stream, enc, next_id: 1, pending: Default::default() })
    }

    pub fn request(&mut self, req: Req) -> Result<Reply, ClientError> {
        let id = self.next_id;
        self.next_id += 1;
        write_frame(&mut self.stream, &encode(self.enc, &ClientMsg { id, req })?)?;
        // The daemon answers within a second; a dead one must not hang the
        // window or a script.
        self.stream.set_read_timeout(Some(REPLY_TIMEOUT))?;
        let r = self.await_reply(id);
        self.stream.set_read_timeout(None)?;
        r
    }

    fn await_reply(&mut self, id: u64) -> Result<Reply, ClientError> {
        loop {
            match self.read()? {
                ServerMsg::Reply { id: got, result } if got == id => return Ok(result?),
                ServerMsg::Reply { .. } => {}
                ServerMsg::Event(e) => self.pending.push_back(e),
            }
        }
    }

    /// The next pushed event; blocks.
    pub fn next_event(&mut self) -> Result<Event, ClientError> {
        if let Some(e) = self.pending.pop_front() {
            return Ok(e);
        }
        loop {
            if let ServerMsg::Event(e) = self.read()? {
                return Ok(e);
            }
        }
    }

    fn read(&mut self) -> Result<ServerMsg, ClientError> {
        let b = read_frame(&mut self.stream)?.ok_or(ClientError::NotRunning)?;
        Ok(decode(self.enc, &b)?)
    }
}

/// Connect to the daemon, starting it in the background when no unit
/// runs it (spec §5.1).
pub fn connect(enc: Encoding) -> Result<Client, ClientError> {
    let path = crate::runtime::socket_path();
    match Client::connect(&path, enc) {
        Err(ClientError::NotRunning) => {}
        other => return other,
    }
    // A test starts no driver: the test binary is not one.
    if cfg!(test) {
        return Err(ClientError::NotRunning);
    }
    // With the unit installed, systemd runs the driver: one stopped on
    // purpose stays stopped (spec §5.1).
    if !crate::runtime::simulated() && crate::systemd::unit().installed {
        return Err(ClientError::NotRunning);
    }
    let exe = std::env::current_exe()?;
    // Its own process group, so Ctrl-C in `watch` does not take it down,
    // and a log next to the socket, since no journal collects it.
    let log = std::fs::OpenOptions::new().create(true).append(true).open(crate::runtime::runtime_dir().join("audient-desk.log"))?;
    std::process::Command::new(exe)
        .arg("daemon")
        .stdin(std::process::Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        .process_group(0)
        .spawn()?;
    let start = Instant::now();
    loop {
        std::thread::sleep(Duration::from_millis(100));
        match Client::connect(&path, enc) {
            Err(ClientError::NotRunning) if start.elapsed() < Duration::from_secs(5) => continue,
            other => return other,
        }
    }
}

/// Start or restart the driver: through systemd when the unit is installed
/// (running or stopped: a client never starts a driver beside the unit),
/// otherwise it is told to quit and started again by connecting. The unit
/// is read again here: the window's copy is only fetched on the Device
/// page.
pub fn restart_driver() -> Result<(), String> {
    if crate::systemd::unit().installed {
        return crate::systemd::restart_unit();
    }
    stop_driver()?;
    let start = Instant::now();
    loop {
        std::thread::sleep(Duration::from_millis(200));
        match connect(Encoding::Binary) {
            Ok(_) => return Ok(()),
            Err(ClientError::DaemonOlder { .. }) if start.elapsed() < Duration::from_secs(10) => continue,
            Err(e) => return Err(e.to_string()),
        }
    }
}

/// Stop the driver that runs; `false` when none does. Under the unit it
/// stays stopped: it exits cleanly, and the unit restarts it only on
/// failure.
pub fn stop_driver() -> Result<bool, String> {
    match Client::connect(&crate::runtime::socket_path(), Encoding::Binary) {
        Ok(mut c) => c.request(Req::Quit).map(|_| true).map_err(|e| e.to_string()),
        // An older driver refuses this client's protocol, Quit included.
        Err(ClientError::DaemonOlder { .. }) => terminate_peer().map(|()| true),
        Err(ClientError::NotRunning) => Ok(false),
        Err(e) => Err(e.to_string()),
    }
}

/// SIGTERM to the process behind the driver's socket, if it is this program.
fn terminate_peer() -> Result<(), String> {
    let s = UnixStream::connect(crate::runtime::socket_path()).map_err(|e| e.to_string())?;
    let cred = rustix::net::sockopt::socket_peercred(&s).map_err(|e| e.to_string())?;
    let exe = std::fs::read_link(format!("/proc/{}/exe", cred.pid.as_raw_nonzero())).map_err(|e| e.to_string())?;
    if !exe.file_name().is_some_and(|n| n.to_string_lossy().starts_with("audient-desk")) {
        return Err(format!("the driver's socket belongs to {}", exe.display()));
    }
    rustix::process::kill_process(cred.pid, rustix::process::Signal::TERM).map_err(|e| e.to_string())
}
