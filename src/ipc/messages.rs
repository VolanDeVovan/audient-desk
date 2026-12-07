//! What a client asks and what the daemon answers and pushes.

use serde::{Deserialize, Serialize};

use super::{FirmwareStatus, Meters, Status};
use crate::desk::Desk;
use crate::desk::ops::{Op, OpError};
use crate::device::Control;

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
        op: Op,
    },
    Undo,
    Redo,
    Presets,
    PresetLoad {
        name: String,
        /// The user agreed to outputs that bypass the volume knob.
        confirmed: bool,
        /// The answer to a preset that turns Mute speakers off: `None`
        /// asks, `Some(false)` loads and keeps the speakers muted.
        unmute: Option<bool>,
    },
    PresetSave {
        name: String,
    },
    PresetDelete {
        name: String,
    },
    /// The first run is done: write this desk.
    FirstRun {
        desk: Desk,
    },
    /// Changed outside audient-desk: write the model back, or take the change.
    Restore,
    Accept,
    /// Look for cards again now.
    Rescan,
    /// Restart PipeWire so the nodes take the names in the config.
    RestartPipeWire,
    /// Back to the state the first run wrote; volume stays (spec §8.5).
    Reset,
    /// A preset as TOML, for Export.
    PresetExport {
        name: String,
    },
    /// A preset file's text, for Import.
    PresetImport {
        toml: String,
    },
    /// Fetch the firmware index now; the reply comes when it is in.
    FirmwareCheck,
    /// Install a release from the index (`version`, or the newest tested
    /// one) or a file on disk.
    FirmwareUpdate {
        version: Option<String>,
        file: Option<String>,
        /// The user accepted a version audient-desk has not tested.
        untested: bool,
    },
    /// Delete the update image and run the factory one.
    FirmwareRevert,
    /// Restart a card left in firmware update mode normally.
    FirmwareRestart,
    /// Forget the finished job's outcome.
    FirmwareDismiss,
    /// Clear every latched clip LED (spec §8.2).
    ClearClips,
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
    /// The saved state is not written yet; `waiting_for_kernel` when
    /// that waits for the kernel's sound card, not just the first read.
    #[error("{}", if *.waiting_for_kernel {
        "waiting for the kernel's sound card before the saved state is written"
    } else {
        "the interface is still being read: try again in a moment"
    })]
    NotReady { waiting_for_kernel: bool },
    #[error("{0}")]
    Preset(String),
    /// A file of the driver's own could not be read or written.
    #[error("{0}")]
    Store(String),
    #[error("{0}")]
    Firmware(String),
    /// A request to the interface timed out: nothing more is sent to it.
    #[error("the interface stopped responding: replug its USB cable")]
    Stopped,
    #[error("{0}")]
    Other(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Event {
    Status(Status),
    Meters(Meters),
    /// A control was used on the interface's panel.
    Panel {
        control: Control,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PresetInfo {
    pub name: String,
    pub builtin: bool,
    /// What it holds beyond the mixer (spec §8.5).
    pub holds: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ipc::{Encoding, decode, encode};
    use crate::profile::by_model;

    #[test]
    fn messages_survive_both_encodings() {
        let p = by_model("id14mk2").unwrap();
        let msgs = vec![
            ClientMsg { id: 7, req: Req::Apply { op: Op::SendPan { input: "mic1".into(), mix: "a".into(), pan: -0.3 } } },
            ClientMsg { id: 8, req: Req::FirstRun { desk: Desk::factory(&p) } },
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
