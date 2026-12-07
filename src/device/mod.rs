//! One card: what may be sent to it, what its descriptor says, and the
//! worker that executes the profile on it (spec §5.3, §6.3).

pub mod access;
pub mod descriptor;
mod reads;
mod worker;

use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::profile::Refusal;
use crate::protocol::Request;

pub const EVENTS_ACTIVE: Duration = Duration::from_millis(10);
pub const EVENTS_IDLE: Duration = Duration::from_millis(100);
pub const METERS: Duration = Duration::from_millis(50);
pub const MONITOR_REREAD: Duration = Duration::from_secs(5);
/// How long after a write the card has applied it and raised its flag:
/// one 40 ms apply tick (protocol §11) and a margin.
pub const SETTLE: Duration = Duration::from_millis(50);
/// Most flags read in one tick; repeats collapse, so a burst is short.
const EVENTS_PER_TICK: usize = 16;

#[derive(Debug)]
pub enum Cmd {
    /// Write in order; refused codes are skipped and reported.
    Write(Vec<Request>),
    /// Someone watches the window: poll faster and send meters.
    Watch(bool),
    /// Check the routing registers for the power-on pattern.
    CheckPower,
    /// Re-read the monitor section now.
    Reread,
    /// Read the registers that are otherwise read only after a panel flag
    /// (Mute speakers, Quieter, …): those of these flags, whose reading came
    /// in behind our writes, or all of them (`None`) before anything of ours
    /// is on the card.
    ReadPanel {
        flags: Option<Vec<Flag>>,
    },
    /// Read the registers the kernel's controls also write (spec §7).
    ReadOutside,
    /// Read every panel register at connect, before the state is written
    /// again: what another program or the panel set meanwhile (spec §6.2).
    ReadHandover,
    Stop,
}

/// One decoded event flag (protocol §11).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Flag {
    pub unit: u8,
    pub cs: u8,
    pub index: u8,
}

/// What a flag from the panel stands for (spec §6.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Control {
    SpeakerLevel,
    PhonesLevel,
    PhonesMute,
    Cut,
    Dim,
    Alt,
    /// Mono, its mode or the polarity of the difference.
    Listen,
    /// Talk or its source.
    Talkback,
    /// A flag the profile has no control for.
    Other {
        unit: u8,
        cs: u8,
        index: u8,
    },
}

impl std::fmt::Display for Control {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Control::SpeakerLevel => "speakers volume",
            Control::PhonesLevel => "headphones volume",
            Control::PhonesMute => "headphones mute",
            Control::Cut => "mute speakers",
            Control::Dim => "quieter",
            Control::Alt => "second speakers",
            Control::Listen => "listen mode",
            Control::Talkback => "talkback",
            Control::Other { unit, cs, index } => return write!(f, "unit 0x{unit:02x} control 0x{cs:02x} #{index}"),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Meters {
    /// dBFS per matrix row.
    pub inputs: Vec<f32>,
    /// dBFS per bus column.
    pub buses: Vec<f32>,
    pub in_clip: Vec<bool>,
    pub bus_clip: Vec<bool>,
}

/// A register value read from the card, by what it means.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reading {
    MonitorLevel(f32),
    DimDepth(f32),
    AltTrim(f32),
    Cut(bool),
    Dim(bool),
    Alt(bool),
    Mono(bool),
    MonoMode(u8),
    Talkback(bool),
    /// 0 none, 1 the first cue mix, 2 the second.
    CueSolo(u8),
    Polarity(bool),
    PhonesMute(bool),
    /// Clock selector pin, 1-based into the profile's clock sources.
    ClockSource(u8),
    /// The optical input's mode, as the profile codes it.
    OpticalMode(u8),
    /// Sample rate and validity of one clock source, by unit.
    SourceRate {
        unit: u8,
        hz: u32,
    },
    SourceValid {
        unit: u8,
        ok: bool,
    },
    /// Bus master shadow by FU 12 channel.
    BusMaster {
        cn: u8,
        db: f32,
    },
    /// Input boost and polarity by FU 11 channel.
    InputBoost {
        cn: u8,
        on: bool,
    },
    InputPolarity {
        cn: u8,
        on: bool,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Report {
    Wrote {
        sent: usize,
        refused: Vec<(Request, Refusal)>,
    },
    /// A flag that is not explained by our own write: the panel.
    Panel(Flag),
    /// Registers read, with the panel flags that asked for them: a reading
    /// the hub drops as stale tells it which flags to answer again.
    Read {
        readings: Vec<Reading>,
        flags: Vec<Flag>,
    },
    /// A panel re-read that found the power-on pattern: what it read, for
    /// the hub to take a press from before it rewrites.
    PowerLossRead {
        readings: Vec<Reading>,
        flags: Vec<Flag>,
    },
    /// The registers the kernel writes too, read for Accept.
    Outside(Vec<Reading>),
    /// The panel registers read at connect, and whether the card showed
    /// the power-on pattern (its values are then the firmware's defaults).
    Handover {
        readings: Vec<Reading>,
        power_on: bool,
    },
    Meters(Meters),
    PowerLoss(bool),
    Disconnected,
    /// The card stopped responding; nothing more is sent.
    Halted(String),
}

pub use reads::{control_of, decode_meters, outside_reads, phones_mute_flag, power_on_pattern};
pub use worker::Worker;
