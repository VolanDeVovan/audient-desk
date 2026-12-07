//! The command line as clap reads it (spec §8.10).

use clap::{Args, Parser, Subcommand, ValueEnum};

#[derive(Parser)]
#[command(name = "audient-desk", version, about = "Driver and mixer for the Audient iD14 MKII", after_help = AFTER_HELP)]
pub struct Cli {
    /// Without a command: `status`.
    #[command(subcommand)]
    pub cmd: Option<Cmd>,
}

const AFTER_HELP: &str = "Settings are paths: `audient-desk get` lists them with their values, and `set` takes the same text back.
Exit status: 0 done, 1 failed, 2 wrong command line, 3 needs confirmation (--yes).";

#[derive(Args, Clone, Copy)]
pub struct Json {
    /// JSON for scripts and bar widgets.
    #[arg(long)]
    pub json: bool,
}

#[derive(Args, Clone, Copy)]
pub struct Yes {
    /// Go ahead without asking. Without it a terminal asks, and a script
    /// exits with status 3.
    #[arg(long, short)]
    pub yes: bool,
}

#[derive(Subcommand)]
pub enum Cmd {
    /// What plays where, and why an output is silent.
    Status {
        #[command(flatten)]
        json: Json,
    },
    /// Settings as `path value`: all, or the paths that start with PATH.
    /// One whole path prints its value alone.
    Get {
        path: Vec<String>,
        #[command(flatten)]
        json: Json,
    },
    /// Change one setting: `set output.phones.source a`,
    /// `set mix.a.mic1.level -6dB`, `set output.speakers.volume +2`,
    /// `set output.speakers.cut toggle`.
    Set {
        path: String,
        #[arg(allow_hyphen_values = true)]
        value: String,
        #[command(flatten)]
        yes: Yes,
    },
    /// The settings that change, one `path value` line each, as they change.
    /// `--json`: the whole status on each change.
    Watch {
        #[command(flatten)]
        json: Json,
    },
    /// Undo the last change.
    Undo,
    /// Redo what was undone.
    Redo,
    /// Copy every send of one mix into another.
    CopyMix { from: String, to: String },
    /// Saved setups: list, load, save, revert, delete, export, import.
    #[command(subcommand)]
    Preset(PresetCmd),
    /// The first run without the window: what is connected and how to hear
    /// yourself.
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
    /// Sends, routing and names back to what the first run set; the volume
    /// and the monitor section stay.
    Reset {
        #[command(flatten)]
        yes: Yes,
    },
    /// Answer "Changed outside audient-desk".
    #[command(subcommand)]
    Outside(OutsideCmd),
    /// The interface's firmware.
    #[command(subcommand)]
    Firmware(FirmwareCmd),
    /// The driver process.
    #[command(subcommand)]
    Driver(DriverCmd),
    /// The udev rule that lets the logged-in user open the interface.
    #[command(subcommand)]
    Udev(UdevCmd),
    /// Open the mixer window.
    Mixer,
    /// Run the driver (the systemd unit does this).
    #[command(hide = true)]
    Daemon,
    /// Protocol checks on the real card (spec §9).
    #[command(subcommand, hide = true)]
    Lab(crate::lab::LabCmd),
}

#[derive(Subcommand)]
pub enum PresetCmd {
    /// The presets, built-in first.
    List {
        #[command(flatten)]
        json: Json,
    },
    /// Load a preset. It may ask about an output that then bypasses the
    /// volume knob, or about Mute speakers going off.
    Load {
        name: String,
        /// Go ahead, and un-mute the speakers if the preset says so.
        #[command(flatten)]
        yes: Yes,
        /// Go ahead, and keep the speakers muted.
        #[arg(long, conflicts_with = "yes")]
        keep_muted: bool,
    },
    /// Save the desk as a preset.
    Save {
        name: String,
    },
    /// Load the current preset again, dropping the changes since.
    Revert,
    Delete {
        name: String,
    },
    /// Print a preset as TOML.
    Export {
        name: String,
    },
    /// Add the preset in a TOML file.
    Import {
        file: std::path::PathBuf,
    },
}

#[derive(Subcommand)]
pub enum OutsideCmd {
    /// Write the mixer's settings back over the change.
    Restore,
    /// Take the change into the mixer.
    Accept,
}

#[derive(Subcommand)]
pub enum FirmwareCmd {
    /// Ask the vendor's index for a newer version.
    Check,
    /// Install the newest tested version, a named one, or a file.
    Update {
        #[arg(long, conflicts_with = "file")]
        version: Option<String>,
        /// A `.img` or `.bin` file.
        #[arg(long)]
        file: Option<std::path::PathBuf>,
        /// Accept a version audient-desk has not tested: the mixer is then
        /// read-only.
        #[arg(long)]
        untested: bool,
        #[command(flatten)]
        yes: Yes,
    },
    /// Delete the update and run the factory firmware.
    Revert {
        #[command(flatten)]
        yes: Yes,
    },
    /// Take an interface out of firmware update mode.
    Restart {
        #[command(flatten)]
        yes: Yes,
    },
}

#[derive(Subcommand)]
pub enum DriverCmd {
    /// Stop the driver. Under the systemd unit it stays stopped until
    /// started again.
    Stop,
    Restart,
    /// Look for the interface again and read settings.toml.
    Scan,
    /// The driver's last log lines.
    Log,
}

#[derive(Subcommand)]
pub enum UdevCmd {
    /// Write the rule to /etc/udev/rules.d and apply it; run as root.
    Install,
    /// Print the rule, for a system configuration.
    Print,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum Hear {
    OwnMix,
    MicEverywhere,
    OnlyComputer,
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::{CommandFactory, Parser};

    /// clap checks a command's definition only when it is parsed; this
    /// checks all of them, and that a negative value is a value.
    #[test]
    fn the_command_line_is_well_formed() {
        Cli::command().debug_assert();
        let cli = Cli::try_parse_from(["audient-desk", "set", "output.speakers.volume", "-2"]).unwrap();
        assert!(matches!(cli.cmd, Some(Cmd::Set { value, .. }) if value == "-2"));
        assert!(Cli::try_parse_from(["audient-desk"]).unwrap().cmd.is_none());
        assert!(Cli::try_parse_from(["audient-desk", "preset", "load", "x", "--yes", "--keep-muted"]).is_err());
    }
}
