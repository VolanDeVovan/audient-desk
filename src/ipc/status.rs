//! The daemon's state as a client sees it.

use serde::{Deserialize, Serialize};

use crate::desk::{Desk, fmt};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Status {
    pub version: String,
    /// The card in use. The driver serves one: a second one plugged in is
    /// left alone (spec §5.4).
    pub device: Option<Box<DeviceStatus>>,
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
    NoAccess,
    UsedBy {
        process: String,
        pid: u32,
    },
    InVirtualMachine,
    /// The card is in firmware update mode, with no audio.
    UpdateMode,
    /// The card stopped answering during a firmware update: nothing is
    /// sent to it until it is replugged.
    Stopped,
}

impl Problem {
    /// The problem in a line, as every client heads it.
    pub fn title(&self) -> String {
        match self {
            Problem::NotFound => "Interface not found".into(),
            Problem::NoAccess => "No access to the interface".into(),
            Problem::UsedBy { process, .. } => format!("Interface is used by {process}"),
            Problem::InVirtualMachine => "Interface is in a virtual machine".into(),
            Problem::UpdateMode => "Interface is in firmware update mode".into(),
            Problem::Stopped => "Interface stopped responding".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceStatus {
    pub model: String,
    pub name: String,
    pub firmware: String,
    /// The USB serial number, if the interface reports one.
    #[serde(default)]
    pub serial: Option<String>,
    /// What audient-desk thinks of this card (spec §5.4); the window picks
    /// its error sheet by it.
    pub standing: crate::device::access::Standing,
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
    /// The key of the pair or input in the model, or `mix_recording`.
    pub key: String,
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
                format!(
                    "Mismatched Sample Rates — the optical input runs at {}, the interface at {}",
                    fmt::khz(*optical),
                    fmt::khz(*interface)
                )
            }
            (ClockMessage::Mismatch { optical, interface }, true) => {
                format!("Mismatched Sample Rates — optical {} ≠ {}", fmt::khz(*optical), fmt::khz(*interface))
            }
        }
    }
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
