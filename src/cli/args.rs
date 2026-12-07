//! The command line as clap reads it.

use clap::{Parser, Subcommand, ValueEnum};

#[derive(Parser)]
#[command(name = "audient-desk", version, about = "Driver daemon and mixer for Audient iD interfaces")]
pub struct Cli {
    #[command(subcommand)]
    pub cmd: Cmd,
}

#[derive(Subcommand)]
pub enum Cmd {
    /// Run the driver (the systemd unit does this).
    Daemon,
    /// Open the mixer window.
    Mixer,
    /// Show the interface, its outputs and mixes.
    Status {
        #[arg(long)]
        json: bool,
    },
    /// Print every change as it happens.
    Watch {
        #[arg(long)]
        json: bool,
    },
    /// Change one setting, e.g. `set mix.a.mic1.level -6` or
    /// `set output.phones.source a`.
    Set {
        path: String,
        #[arg(allow_hyphen_values = true)]
        value: String,
        /// Confirm that a line output bypasses the volume knob.
        #[arg(long)]
        yes: bool,
    },
    /// Speakers or headphones volume: `+1`, `-1` or a level such as `-30dB`.
    Volume {
        /// `[speakers|phones] CHANGE`; speakers when only CHANGE is given.
        #[arg(num_args = 1..=2, allow_hyphen_values = true, value_name = "[TARGET] CHANGE")]
        args: Vec<String>,
    },
    /// Mute speakers.
    Cut {
        action: Switch,
    },
    /// Quieter.
    Dim {
        action: Switch,
    },
    /// Second speakers.
    Alt {
        action: Switch,
    },
    /// Talk to the talkback source's mixes; it stays on until switched off.
    Talkback {
        action: Switch,
    },
    /// Clip indicators: `clips clear` puts every one out.
    Clips {
        action: ClipsAction,
    },
    /// Presets: list, load NAME, save NAME, delete NAME.
    Preset {
        action: PresetAction,
        name: Option<String>,
        /// Load even if an output then bypasses the volume knob or Mute
        /// speakers goes off.
        #[arg(long)]
        yes: bool,
        /// Load a preset that turns Mute speakers off, and keep them muted.
        #[arg(long)]
        keep_muted: bool,
        /// `list` as one line of JSON, for scripts and bar widgets.
        #[arg(long)]
        json: bool,
    },
    Undo,
    Redo,
    /// The first run without the window.
    Setup {
        #[arg(long)]
        speakers: bool,
        #[arg(long)]
        second_speakers: bool,
        #[arg(long)]
        headphones: bool,
        /// A microphone input in use, as `mic1` or `mic1=Name`.
        #[arg(long = "mic")]
        mics: Vec<String>,
        #[arg(long, value_enum)]
        hear: Option<Hear>,
    },
    /// Back to the state of the first run: mixes, outputs and names are
    /// cleared, volume is left alone.
    Reset,
    /// Changed outside audient-desk: write the model back.
    Restore,
    /// Changed outside audient-desk: take the change into the model.
    Accept,
    /// Firmware of the interface: check, update, revert, restart.
    Firmware {
        action: FirmwareAction,
        /// Install this version from the index rather than the newest
        /// tested one.
        #[arg(long)]
        version: Option<String>,
        /// Install from a file (`.img` or `.bin`).
        #[arg(long)]
        file: Option<std::path::PathBuf>,
        /// Accept a version audient-desk has not tested (the mixer is then
        /// read-only).
        #[arg(long)]
        untested: bool,
        /// Go ahead; without it the command says what it would do.
        #[arg(long)]
        yes: bool,
    },
    /// Stop the driver.
    Quit,
    /// Install the udev rule that lets the logged-in user open the interface.
    #[command(subcommand)]
    Udev(UdevCmd),
    /// Protocol checks on the real card (spec §9).
    #[command(subcommand)]
    Lab(crate::lab::LabCmd),
}

#[derive(Clone, Copy, ValueEnum)]
pub enum Target {
    Speakers,
    Phones,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum Switch {
    Toggle,
    On,
    Off,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum ClipsAction {
    Clear,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum PresetAction {
    List,
    Load,
    Save,
    Delete,
    /// Print the preset as TOML.
    Export,
    /// Add the preset in the file NAME.
    Import,
}

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum FirmwareAction {
    /// Ask the vendor's index for a newer version.
    Check,
    /// Install the newest tested version, `--version` or `--file`.
    Update,
    /// Delete the update and run the factory firmware.
    Revert,
    /// Restart an interface left in firmware update mode.
    Restart,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum Hear {
    OwnMix,
    MicEverywhere,
    OnlyComputer,
}

#[derive(Subcommand)]
pub enum UdevCmd {
    /// Write the rule to /etc/udev/rules.d (run as root), or print it.
    Install {
        #[arg(long)]
        print: bool,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::{CommandFactory, Parser};

    /// clap checks a command's definition only when it is parsed; this
    /// parses every one of them.
    #[test]
    fn the_command_line_is_well_formed() {
        Cli::command().debug_assert();
        for args in [&["volume", "-1"][..], &["volume", "phones", "-30dB"], &["volume", "speakers", "+2"]] {
            let cli = Cli::try_parse_from(std::iter::once("audient-desk").chain(args.iter().copied())).unwrap();
            assert!(matches!(cli.cmd, Cmd::Volume { .. }), "{args:?}");
        }
    }
}
