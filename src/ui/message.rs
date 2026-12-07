//! What happens in the window: every message its update takes.

use std::time::Instant;

use iced::keyboard;

use super::hotkeys::Hotkey;
use super::link::Incoming;
use super::model::GroupKind;
use crate::desk::OutSource;
use crate::desk::firstrun::HearSelf;
use crate::desk::ops::Op;
use crate::ipc::PresetInfo;
use crate::systemd;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Mixer,
    Inputs,
    Device,
}

/// The one open menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Menu {
    Preset,
    /// An output's source menu; `sides` opens Left and right separately.
    Output {
        key: String,
        sides: bool,
    },
    Talk,
}

/// A value being typed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Field {
    Send { input: String, mix: usize },
    Master(usize),
    Pan { input: String, mix: usize },
    Rename { key: String, pair: bool },
}

/// A control a drag moves: one change of each is on its way at a time.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Drag {
    Level { input: String, mix: String },
    Pan { input: String, mix: String },
    Master { mix: String },
    DimDepth,
    AltTrim,
    MonitorLevel,
    PhonesLevel,
}

impl Drag {
    /// The control `op` moves, if a drag sends many of it.
    pub fn of(op: &Op) -> Option<Drag> {
        Some(match op {
            Op::SendLevel { input, mix, .. } => Drag::Level { input: input.clone(), mix: mix.clone() },
            Op::SendPan { input, mix, .. } => Drag::Pan { input: input.clone(), mix: mix.clone() },
            Op::Master { mix, .. } => Drag::Master { mix: mix.clone() },
            Op::DimDepth { .. } => Drag::DimDepth,
            Op::AltTrim { .. } => Drag::AltTrim,
            Op::MonitorLevel { .. } => Drag::MonitorLevel,
            Op::PhonesLevel { .. } => Drag::PhonesLevel,
            _ => return None,
        })
    }
}

/// What a sheet asks before something is done.
#[derive(Debug, Clone, PartialEq)]
pub enum Confirm {
    /// An output source that bypasses the knob; the master it lowers.
    Knob {
        output: String,
        source: OutSource,
        lowered: Option<f32>,
    },
    /// A preset that makes an output bypass the knob.
    PresetKnob {
        name: String,
        output: String,
    },
    /// A preset that turns Mute speakers off.
    Unmute {
        name: String,
    },
    Reset,
}

#[derive(Debug, Clone)]
pub enum Message {
    Daemon(Incoming),
    Apply(Op),
    /// A coalesced change was answered: the next one of its kind goes.
    Answered(Drag, Result<(), String>),
    /// An answer that asks for nothing more.
    Nothing,
    /// Something could not be done: said in the status line.
    Failed(String),
    Ask(Confirm),
    Confirm(bool),
    /// The second choice of a sheet: Keep muted.
    ConfirmAlt,
    Edit(usize),
    Page(Page),
    Matrix(bool),
    Fold(GroupKind),
    Menu(Option<Menu>),
    /// An input's Solo; Ctrl+click leaves it alone.
    Solo(String, bool),
    ClearClips,
    Field(FieldMsg),
    Undo,
    Redo,
    Rescan,
    Mods(keyboard::Modifiers),
    Width(f32),
    /// The right column's edge is dragged; `true` when it is let go.
    SideWidth(f32, bool),
    Key(Hotkey),
    Tick,
    /// A display frame while a meter moves.
    Frame(Instant),
    /// A second `mixer` asked this window to come forward.
    Raise,
    Preset(PresetMsg),
    Driver(DriverMsg),
    Wizard(WizardMsg),
    MetersOnly,
    GoUpdate,
    Firmware(FwMsg),
    Restore,
    Accept,
    Copy(String),
    /// Ask the process with this pid to quit (BiD holding the card).
    QuitProcess(u32),
}

/// A value or a name being typed.
#[derive(Debug, Clone)]
pub enum FieldMsg {
    Type(Field, String),
    Done,
}

#[derive(Debug, Clone)]
pub enum PresetMsg {
    /// The presets there are, as the driver lists them.
    List(Vec<PresetInfo>),
    /// The preset picked in the Device page's list.
    Pick(String),
    Load(String),
    Save,
    Revert,
    SaveAs(Option<String>),
    SaveAsDone,
    Delete(String),
    Export(String),
    Import,
    SaveExport(String, String),
    ImportText(String),
}

/// The driver's unit and its log.
#[derive(Debug, Clone)]
pub enum DriverMsg {
    Unit(systemd::Unit),
    StartAtLogin(bool),
    Restart,
    RestartPipeWire,
    ShowLog,
    Log(String),
    /// Selection, scrolling and Ctrl+C in the log; edits are dropped.
    LogAction(iced::widget::text_editor::Action),
    CopyLog,
    CloseLog,
}

#[derive(Debug, Clone)]
pub enum WizardMsg {
    Step(u8),
    Speakers(bool),
    SecondSpeakers(bool),
    Headphones(bool),
    Mic(usize, bool),
    MicName(usize, String),
    Hear(HearSelf),
    Write,
}

/// What the user asked for, before they confirm it.
#[derive(Debug, Clone, PartialEq)]
pub enum FwAction {
    Update { version: Option<String>, untested: bool },
    File(String),
    Revert,
    Restart,
}

#[derive(Debug, Clone)]
pub enum FwMsg {
    Check,
    Checked,
    Ask(FwAction),
    PickFile,
    Go,
    Dismiss,
}
