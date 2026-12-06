//! The daemon socket (spec §5.2). Every message is a frame: a u32 LE
//! length and the payload. The first frame each way is the JSON
//! handshake; after it the payload is postcard, or JSON when the client
//! asked for it (`--json`).

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::desk::Desk;
use crate::desk::ops::{Op, OpError};
use crate::device::Meters;

/// Bumped on any change to the messages below.
pub const PROTOCOL: u32 = 3;

/// How long a request waits for its reply.
pub const REPLY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
pub const MAX_FRAME: usize = 4 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Encoding {
    Binary,
    Json,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Hello {
    pub protocol: u32,
    pub version: String,
    pub encoding: Encoding,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Welcome {
    pub protocol: u32,
    pub version: String,
    /// Set when the daemon cannot talk this protocol.
    pub refused: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClientMsg {
    pub id: u64,
    pub req: Req,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Req {
    Status,
    /// Push status changes, and meters when `meters` is set, to this client.
    Subscribe {
        meters: bool,
    },
    Apply {
        device: Option<String>,
        op: Op,
    },
    Undo {
        device: Option<String>,
    },
    Redo {
        device: Option<String>,
    },
    Presets {
        device: Option<String>,
    },
    PresetLoad {
        device: Option<String>,
        name: String,
        /// The user agreed to outputs that bypass the volume knob.
        confirmed: bool,
        /// The answer to a preset that turns Mute speakers off: `None`
        /// asks, `Some(false)` loads and keeps the speakers muted.
        unmute: Option<bool>,
    },
    PresetSave {
        device: Option<String>,
        name: String,
    },
    PresetDelete {
        device: Option<String>,
        name: String,
    },
    /// The first run is done: write this desk.
    FirstRun {
        device: Option<String>,
        desk: Desk,
    },
    /// Changed outside audient-desk: write the model back, or take the change.
    Restore {
        device: Option<String>,
    },
    Accept {
        device: Option<String>,
    },
    /// Look for cards again now.
    Rescan,
    /// Restart PipeWire so the nodes take the names in the config.
    RestartPipeWire,
    /// Back to the state the first run wrote; volume stays (spec §8.5).
    Reset {
        device: Option<String>,
    },
    /// A preset as TOML, for Export.
    PresetExport {
        device: Option<String>,
        name: String,
    },
    /// A preset file's text, for Import.
    PresetImport {
        device: Option<String>,
        toml: String,
    },
    /// Fetch the firmware index now; the reply comes when it is in.
    FirmwareCheck {
        device: Option<String>,
    },
    /// Install a release from the index (`version`, or the newest tested
    /// one) or a file on disk.
    FirmwareUpdate {
        device: Option<String>,
        version: Option<String>,
        file: Option<String>,
        /// The user accepted a version audient-desk has not tested.
        untested: bool,
    },
    /// Delete the update image and run the factory one.
    FirmwareRevert {
        device: Option<String>,
    },
    /// Restart a card left in firmware update mode normally.
    FirmwareRestart {
        device: Option<String>,
    },
    /// Forget the finished job's outcome.
    FirmwareDismiss,
    /// Clear every latched clip LED (spec §8.2).
    ClearClips {
        device: Option<String>,
    },
    Quit,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServerMsg {
    Reply { id: u64, result: Result<Reply, DaemonError> },
    Event(Event),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reply {
    Done,
    Status(Status),
    Presets(Vec<PresetInfo>),
    Text(String),
    Firmware(FirmwareStatus),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, thiserror::Error)]
#[serde(rename_all = "snake_case")]
pub enum DaemonError {
    #[error("no interface connected")]
    NoDevice,
    #[error("more than one interface; name one with --device")]
    Ambiguous,
    #[error("unknown interface {0}")]
    UnknownDevice(String),
    #[error("the interface is read-only: {0}")]
    ReadOnly(String),
    #[error("finish the first run in the mixer window first")]
    FirstRunPending,
    #[error("nothing to {0}")]
    Nothing(String),
    #[error("not verified on this interface yet, nothing was sent: {0}")]
    Unverified(String),
    #[error(transparent)]
    Op(#[from] OpError),
    #[error("{0} turns Mute speakers off; confirm first")]
    PresetUnmutes(String),
    #[error("firmware {0} is not yet tested with audient-desk: the mixer stays read-only with it")]
    UntestedFirmware(String),
    #[error("a firmware update is running")]
    FirmwareBusy,
    #[error("{0}")]
    Other(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Event {
    Status(Status),
    Meters {
        device: String,
        meters: Meters,
    },
    /// Something changed on the interface's panel.
    Panel {
        device: String,
        what: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PresetInfo {
    pub name: String,
    pub builtin: bool,
    /// What it holds beyond the mixer (spec §8.5).
    pub holds: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Status {
    pub version: String,
    pub devices: Vec<DeviceStatus>,
    /// Why no card is in use, one line each (spec §8.9).
    pub problems: Vec<Problem>,
    /// The firmware update running or just finished.
    #[serde(default)]
    pub firmware: Option<FirmwareJob>,
}

/// What the firmware index offers a card (spec §6.5).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct FirmwareStatus {
    /// The newest release audient-desk is tested with, if newer than the
    /// running firmware.
    pub update: Option<FirmwareOffer>,
    /// A release newer still, not yet tested with audient-desk.
    pub untested: Option<FirmwareOffer>,
    /// The index was read at least once.
    pub checked: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FirmwareOffer {
    pub version: String,
    pub changelog: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FirmwareTask {
    Update { version: Option<String> },
    Revert,
    Restart,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FirmwareJob {
    /// The model's name, "iD14 MKII".
    pub name: String,
    pub task: FirmwareTask,
    pub stage: Option<crate::firmware::dfu::Stage>,
    pub running: bool,
    /// The version running after it, or why it failed.
    pub outcome: Option<Result<String, String>>,
    /// It failed because the card stopped answering: only a replug helps.
    #[serde(default)]
    pub hung: bool,
    /// The file it installs, when not from the index.
    #[serde(default)]
    pub file: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Problem {
    NotFound,
    NoAccess {
        device: String,
    },
    UsedBy {
        device: String,
        process: String,
        pid: u32,
    },
    InVirtualMachine {
        device: String,
    },
    /// The card is in firmware update mode, with no audio.
    UpdateMode {
        device: String,
    },
    /// The card stopped answering during a firmware update: nothing is
    /// sent to it until it is replugged.
    Stopped {
        device: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceStatus {
    pub id: String,
    pub model: String,
    pub name: String,
    pub firmware: String,
    /// The USB serial number, if the interface reports one.
    #[serde(default)]
    pub serial: Option<String>,
    /// What audient-desk thinks of this card (spec §5.4); the window picks
    /// its error sheet by it.
    pub standing: crate::access::Standing,
    pub state: CardState,
    pub desk: Desk,
    pub first_run_done: bool,
    pub preset: Option<String>,
    pub preset_changed: bool,
    pub undo: Option<String>,
    pub redo: Option<String>,
    /// A control the kernel exposes was changed by someone else (spec §7).
    pub changed_outside: Option<String>,
    /// Codes the model writes on the simulator but not yet on this card.
    pub unverified_skipped: usize,
    pub clock: Option<ClockStatus>,
    /// The talkback source the optical mode or the rate took away, set to
    /// none (spec §6.6): the input's key.
    pub talkback_dropped: Option<String>,
    /// The saved state could not be read and was moved here; the card
    /// starts from the factory state.
    pub broken_state: Option<String>,
    /// The named PipeWire nodes; `None` where the daemon does not manage
    /// PipeWire (the simulator).
    pub pipewire: Option<PipeWireStatus>,
    #[serde(default)]
    pub firmware_update: FirmwareStatus,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PipeWireStatus {
    /// The card's PipeWire profile; audient-desk needs `pro-audio`.
    pub profile: Option<String>,
    /// The node config on disk holds the names in the model.
    pub config_current: bool,
    pub nodes: Vec<PipeWireNode>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PipeWireNode {
    pub name: String,
    /// The name in the model.
    pub wanted: String,
    /// The name PipeWire runs it with; `None` if the node is not there.
    pub running: Option<String>,
    /// Applications playing into it or recording from it.
    pub apps: Vec<String>,
}

/// The clock as the card reads it (spec §6.6).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClockStatus {
    /// The clock in use, computed: the selector names what may drive the
    /// clock, not what does (protocol §6).
    pub in_use: crate::desk::Clock,
    /// The interface's rate.
    pub rate: u32,
    /// The optical input carries a valid signal, at this rate.
    pub optical_valid: bool,
    pub optical_rate: u32,
    /// Why the preferred clock is not in use.
    pub message: Option<ClockMessage>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClockMessage {
    /// Optical is preferred and the input is not valid.
    Invalid,
    /// Optical is preferred and valid at another rate.
    Mismatch { optical: u32, interface: u32 },
}

impl ClockMessage {
    /// The two messages of the official app, in full or short (spec §6.6).
    pub fn text(&self, short: bool) -> String {
        match (self, short) {
            (ClockMessage::Invalid, false) => {
                "Clock Source Invalid — no valid digital input. Check the cable and the optical input mode".into()
            }
            (ClockMessage::Invalid, true) => "Clock Source Invalid — no valid digital input".into(),
            (ClockMessage::Mismatch { optical, interface }, false) => {
                format!("Mismatched Sample Rates — the optical input runs at {}, the interface at {}", khz(*optical), khz(*interface))
            }
            (ClockMessage::Mismatch { optical, interface }, true) => {
                format!("Mismatched Sample Rates — optical {} ≠ {}", khz(*optical), khz(*interface))
            }
        }
    }
}

/// 44100 → "44.1 kHz", 48000 → "48 kHz".
pub fn khz(hz: u32) -> String {
    let k = f64::from(hz) / 1000.0;
    if hz.is_multiple_of(1000) { format!("{k:.0} kHz") } else { format!("{k:.1} kHz") }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CardState {
    Ok,
    /// Meters only, or nothing; the reason is shown as is.
    ReadOnly {
        reason: String,
    },
    /// The card stopped responding; replug it.
    Halted {
        why: String,
    },
}

pub fn encode<T: Serialize>(enc: Encoding, v: &T) -> std::io::Result<Vec<u8>> {
    match enc {
        Encoding::Binary => postcard::to_stdvec(v).map_err(std::io::Error::other),
        Encoding::Json => serde_json::to_vec(v).map_err(std::io::Error::other),
    }
}

pub fn decode<T: DeserializeOwned>(enc: Encoding, b: &[u8]) -> std::io::Result<T> {
    match enc {
        Encoding::Binary => postcard::from_bytes(b).map_err(std::io::Error::other),
        Encoding::Json => serde_json::from_slice(b).map_err(std::io::Error::other),
    }
}

pub fn write_frame(w: &mut impl Write, payload: &[u8]) -> std::io::Result<()> {
    if payload.len() > MAX_FRAME {
        return Err(std::io::Error::other("frame too large"));
    }
    let mut buf = Vec::with_capacity(4 + payload.len());
    buf.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    buf.extend_from_slice(payload);
    w.write_all(&buf)?;
    w.flush()
}

/// `None` at a clean end of stream.
pub fn read_frame(r: &mut impl Read) -> std::io::Result<Option<Vec<u8>>> {
    let mut len = [0u8; 4];
    match r.read_exact(&mut len) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let n = u32::from_le_bytes(len) as usize;
    if n > MAX_FRAME {
        return Err(std::io::Error::other("frame too large"));
    }
    let mut buf = vec![0u8; n];
    r.read_exact(&mut buf)?;
    Ok(Some(buf))
}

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
    pub daemon_version: String,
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
        Ok(Client { stream, enc, next_id: 1, daemon_version: w.version, pending: Default::default() })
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

    pub fn try_clone_stream(&self) -> std::io::Result<UnixStream> {
        self.stream.try_clone()
    }

    fn read(&mut self) -> Result<ServerMsg, ClientError> {
        let b = read_frame(&mut self.stream)?.ok_or(ClientError::NotRunning)?;
        Ok(decode(self.enc, &b)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::by_model;

    #[test]
    fn frames_round_trip_and_bound_their_size() {
        let mut buf = Vec::new();
        write_frame(&mut buf, b"abc").unwrap();
        write_frame(&mut buf, b"").unwrap();
        let mut r = &buf[..];
        assert_eq!(read_frame(&mut r).unwrap().unwrap(), b"abc");
        assert_eq!(read_frame(&mut r).unwrap().unwrap(), b"");
        assert!(read_frame(&mut r).unwrap().is_none());
        let huge = ((MAX_FRAME + 1) as u32).to_le_bytes();
        assert!(read_frame(&mut &huge[..]).is_err());
    }

    #[test]
    fn messages_survive_both_encodings() {
        let p = by_model("id14mk2").unwrap();
        let msgs = vec![
            ClientMsg { id: 7, req: Req::Apply { device: None, op: Op::SendPan { input: "mic1".into(), mix: "a".into(), pan: -0.3 } } },
            ClientMsg { id: 8, req: Req::FirstRun { device: Some("default".into()), desk: Desk::factory(&p) } },
        ];
        for enc in [Encoding::Binary, Encoding::Json] {
            for m in &msgs {
                let back: ClientMsg = decode(enc, &encode(enc, m).unwrap()).unwrap();
                assert_eq!(&back, m);
            }
            let s = ServerMsg::Reply {
                id: 3,
                result: Err(DaemonError::Op(OpError::NeedsConfirm { output: "speakers".into(), lowers_master_to: Some(-20.0) })),
            };
            assert_eq!(decode::<ServerMsg>(enc, &encode(enc, &s).unwrap()).unwrap(), s);
        }
    }
}
