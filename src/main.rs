use anyhow::{Result, anyhow, bail};
use clap::{Parser, Subcommand, ValueEnum};

use audient_desk::cli::{self, VolumeTarget};
use audient_desk::daemon;
use audient_desk::desk::firstrun::{self, Connected, HearSelf};
use audient_desk::ipc::{Client, Encoding, Event, Reply, Req, Status};
use audient_desk::lab;
use audient_desk::profile;
use audient_desk::protocol::{Request, db_bytes, hex};

#[derive(Parser)]
#[command(name = "audient-desk", version, about = "Driver daemon and mixer for Audient iD interfaces")]
struct Cli {
    /// The interface to act on, by serial number or USB port, when more
    /// than one is connected.
    #[arg(long, global = true)]
    device: Option<String>,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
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
    Lab(LabCmd),
}

#[derive(Clone, Copy, ValueEnum)]
enum Target {
    Speakers,
    Phones,
}

#[derive(Clone, Copy, ValueEnum)]
enum Switch {
    Toggle,
    On,
    Off,
}

#[derive(Clone, Copy, ValueEnum)]
enum ClipsAction {
    Clear,
}

#[derive(Clone, Copy, ValueEnum)]
enum PresetAction {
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
enum FirmwareAction {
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
enum Hear {
    OwnMix,
    MicEverywhere,
    OnlyComputer,
}

#[derive(Subcommand)]
enum UdevCmd {
    /// Write the rule to /etc/udev/rules.d (run as root), or print it.
    Install {
        #[arg(long)]
        print: bool,
    },
}

const UDEV_RULE: &str = include_str!("../assets/udev/70-audient-desk.rules");

#[derive(Subcommand)]
enum LabCmd {
    /// Read every register of the safe list once.
    Probe,
    /// Read one register.
    Read { unit: String, cs: String, cn: String },
    /// Write one register; an unverified code is confirmed in the terminal.
    Write {
        unit: String,
        cs: String,
        cn: String,
        /// Bytes in hex (`1b`, `00fa`) or a level with `dB` (`-6dB`).
        value: String,
    },
    /// Read the event flags until none is left.
    Events,
    /// Closed loop: route record channel 11 to CODE and measure the tone.
    Loop {
        code: String,
        /// Playback channel of the tone, 1-based (5 is Computer 5).
        #[arg(long, default_value_t = 5)]
        channel: usize,
        #[arg(long, default_value_t = -40.0, allow_negative_numbers = true)]
        level: f32,
    },
}

fn num(s: &str) -> Result<u8> {
    Ok(match s.strip_prefix("0x") {
        Some(h) => u8::from_str_radix(h, 16)?,
        None => s.parse()?,
    })
}

fn value_bytes(s: &str) -> Result<Vec<u8>> {
    if let Some(db) = s.strip_suffix("dB").or_else(|| s.strip_suffix("db")) {
        return Ok(db_bytes(db.parse()?));
    }
    let h = s.trim_start_matches("0x");
    if !h.is_ascii() || !h.len().is_multiple_of(2) {
        bail!("hex value needs whole bytes");
    }
    (0..h.len()).step_by(2).map(|i| Ok(u8::from_str_radix(&h[i..i + 2], 16)?)).collect()
}

fn main() -> Result<()> {
    // Colors only for a terminal; under systemd the journal stamps the time
    // itself, so a second stamp only pushes the message right.
    use std::io::IsTerminal;
    let log = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_writer(std::io::stderr)
        .with_ansi(std::io::stderr().is_terminal());
    if std::env::var_os("JOURNAL_STREAM").is_some() {
        log.without_time().init()
    } else {
        log.init()
    }
    let cli = Cli::parse();
    match cli.cmd {
        Cmd::Lab(cmd) => run_lab(cmd),
        Cmd::Daemon => daemon::main(),
        Cmd::Mixer => audient_desk::ui::run().map_err(|e| anyhow!("{e}")),
        Cmd::Udev(UdevCmd::Install { print }) => udev_install(print),
        other => run_client(other, cli.device),
    }
}

fn connect(json: bool) -> Result<Client> {
    Ok(daemon::connect(if json { Encoding::Json } else { Encoding::Binary })?)
}

fn firmware(
    action: FirmwareAction,
    version: Option<String>,
    file: Option<std::path::PathBuf>,
    untested: bool,
    yes: bool,
    device: Option<String>,
) -> Result<()> {
    let mut c = connect(false)?;
    if action == FirmwareAction::Check {
        let r = c.request(Req::FirmwareCheck { device })?;
        let Reply::Firmware(f) = r else { bail!("unexpected reply {r:?}") };
        print!("{}", cli::render_firmware(&f));
        return Ok(());
    }
    if !yes {
        println!(
            "{}\nThe interface plays no sound while this runs; do not unplug it. Add --yes to go ahead.",
            match action {
                FirmwareAction::Update => "This writes new firmware to the interface.",
                FirmwareAction::Revert => "This deletes the firmware update and runs the factory firmware, which may be older.",
                _ => "This restarts the interface in its normal mode.",
            }
        );
        return Ok(());
    }
    let Reply::Status(_) = c.request(Req::Subscribe { meters: false })? else { bail!("unexpected reply") };
    let file = file.map(|f| std::path::absolute(&f).map(|p| p.display().to_string())).transpose()?;
    c.request(match action {
        FirmwareAction::Update => Req::FirmwareUpdate { device, version, file, untested },
        FirmwareAction::Revert => Req::FirmwareRevert { device },
        _ => Req::FirmwareRestart { device },
    })?;
    let mut last = String::new();
    // An outcome left from an earlier job is not this run's result.
    let mut seen_running = false;
    loop {
        let Event::Status(s) = c.next_event()? else { continue };
        let Some(job) = s.firmware else { continue };
        seen_running |= job.running;
        if let Some(out) = &job.outcome
            && seen_running
        {
            match out {
                Ok(v) => println!("Done: the interface runs firmware {v}."),
                Err(e) => bail!("{e}"),
            }
            let _ = c.request(Req::FirmwareDismiss);
            return Ok(());
        }
        let line = cli::render_stage(job.stage.as_ref());
        if line != last {
            println!("{line}");
            last = line;
        }
    }
}

fn status(c: &mut Client) -> Result<Status> {
    match c.request(Req::Status)? {
        Reply::Status(s) => Ok(s),
        r => bail!("unexpected reply {r:?}"),
    }
}

fn desk_of(c: &mut Client, device: &Option<String>) -> Result<audient_desk::desk::Desk> {
    let s = status(c)?;
    let d = match device {
        Some(id) => s.devices.into_iter().find(|d| &d.id == id),
        None if s.devices.len() > 1 => bail!("more than one interface; name one with --device"),
        None => s.devices.into_iter().next(),
    };
    Ok(d.ok_or_else(|| anyhow!("no interface connected"))?.desk)
}

fn apply(c: &mut Client, device: Option<String>, op: audient_desk::desk::ops::Op) -> Result<()> {
    c.request(Req::Apply { device, op })?;
    Ok(())
}

fn run_client(cmd: Cmd, device: Option<String>) -> Result<()> {
    match cmd {
        Cmd::Status { json } => {
            let mut c = connect(json)?;
            let mut s = status(&mut c)?;
            if let Some(id) = device {
                s.devices.retain(|d| d.id == id);
            }
            if json {
                println!("{}", serde_json::to_string_pretty(&s)?);
            } else {
                print!("{}", cli::render_status(&s));
            }
        }
        Cmd::Watch { json } => {
            use std::io::Write;
            let mut c = connect(json)?;
            let mut out = std::io::stdout().lock();
            // A closed pipe (`watch | head`, a widget that went away) ends
            // the watch quietly.
            let mut show = |e: &Event| -> Result<bool> {
                let line = match e {
                    _ if json => serde_json::to_string(e)?,
                    Event::Status(s) => cli::render_status(s),
                    Event::Panel { device, what } => format!("{device}: {what} changed on the interface"),
                    Event::Meters { .. } => return Ok(true),
                };
                Ok(writeln!(out, "{line}").and_then(|_| out.flush()).is_ok())
            };
            // The state as it is now, then every change.
            if let Reply::Status(s) = c.request(Req::Subscribe { meters: false })?
                && !show(&Event::Status(s))?
            {
                return Ok(());
            }
            while show(&c.next_event()?)? {}
        }
        Cmd::Set { path, value, yes } => {
            let mut c = connect(false)?;
            apply(&mut c, device, cli::parse_set(&path, &value, yes)?)?;
        }
        Cmd::Volume { args } => {
            let (t, change) = match &args[..] {
                [change] => (VolumeTarget::Speakers, change),
                [target, change] => (
                    match Target::from_str(target, true).map_err(|_| anyhow!("{target}: say speakers or phones"))? {
                        Target::Speakers => VolumeTarget::Speakers,
                        Target::Phones => VolumeTarget::Phones,
                    },
                    change,
                ),
                _ => unreachable!("clap takes one or two"),
            };
            let mut c = connect(false)?;
            apply(&mut c, device, cli::volume(t, change)?)?;
        }
        Cmd::Cut { action } => switch(action, "cut", device)?,
        Cmd::Dim { action } => switch(action, "dim", device)?,
        Cmd::Alt { action } => switch(action, "alt", device)?,
        Cmd::Talkback { action } => switch(action, "talkback", device)?,
        Cmd::Clips { action: ClipsAction::Clear } => drop(connect(false)?.request(Req::ClearClips { device })?),
        Cmd::Preset { action, name, yes, keep_muted, json } => {
            let mut c = connect(false)?;
            let need = || name.clone().ok_or_else(|| anyhow!("name the preset"));
            match action {
                PresetAction::List => {
                    let Reply::Presets(list) = c.request(Req::Presets { device })? else { bail!("unexpected reply") };
                    if json {
                        println!("{}", serde_json::to_string(&list)?);
                    } else {
                        for p in list {
                            let holds = if p.holds.is_empty() { String::new() } else { format!(" — also {}", p.holds.join(", ")) };
                            println!("{}{}{holds}", p.name, if p.builtin { " (built in)" } else { "" });
                        }
                    }
                }
                PresetAction::Load => drop(c.request(Req::PresetLoad {
                    device,
                    name: need()?,
                    confirmed: yes,
                    unmute: if keep_muted { Some(false) } else { yes.then_some(true) },
                })?),
                PresetAction::Save => drop(c.request(Req::PresetSave { device, name: need()? })?),
                PresetAction::Delete => drop(c.request(Req::PresetDelete { device, name: need()? })?),
                PresetAction::Export => {
                    if let Reply::Text(t) = c.request(Req::PresetExport { device, name: need()? })? {
                        print!("{t}");
                    }
                }
                PresetAction::Import => {
                    let toml = std::fs::read_to_string(need()?)?;
                    c.request(Req::PresetImport { device, toml })?;
                }
            }
        }
        Cmd::Undo => drop(connect(false)?.request(Req::Undo { device })?),
        Cmd::Redo => drop(connect(false)?.request(Req::Redo { device })?),
        Cmd::Restore => drop(connect(false)?.request(Req::Restore { device })?),
        Cmd::Reset => drop(connect(false)?.request(Req::Reset { device })?),
        Cmd::Firmware { action, version, file, untested, yes } => firmware(action, version, file, untested, yes, device)?,
        Cmd::Accept => drop(connect(false)?.request(Req::Accept { device })?),
        Cmd::Quit => match Client::connect(&audient_desk::runtime::socket_path(), Encoding::Binary) {
            Ok(mut c) => drop(c.request(Req::Quit)?),
            Err(_) => println!("the driver is not running"),
        },
        Cmd::Setup { speakers, second_speakers, headphones, mics, hear } => {
            let mut c = connect(false)?;
            let s = status(&mut c)?;
            let d = match &device {
                Some(id) => s.devices.iter().find(|d| &d.id == id).ok_or_else(|| anyhow!("unknown interface {id}"))?,
                None if s.devices.len() > 1 => bail!("more than one interface; name one with --device"),
                None => s.devices.first().ok_or_else(|| anyhow!("no interface connected"))?,
            };
            let p = profile::by_model(&d.model).ok_or_else(|| anyhow!("unknown model {}", d.model))?;
            let mics = mics
                .iter()
                .map(|m| {
                    let (k, n) = m.split_once('=').unwrap_or((m, ""));
                    let name = if n.is_empty() { p.input(k).map(|i| i.label.clone()).unwrap_or_default() } else { n.to_string() };
                    p.input(k).map(|_| (k.to_string(), name)).ok_or_else(|| anyhow!("no input {k}"))
                })
                .collect::<Result<Vec<_>>>()?;
            let conn = Connected { speakers, second_speakers, headphones, mics };
            let hear = match hear {
                Some(Hear::OwnMix) => HearSelf::OwnMix,
                Some(Hear::MicEverywhere) => HearSelf::MicEverywhere,
                Some(Hear::OnlyComputer) => HearSelf::OnlyComputer,
                None => firstrun::suggest(&conn),
            };
            let desk = firstrun::desk(&p, &conn, hear);
            c.request(Req::FirstRun { device: Some(d.id.clone()), desk })?;
            println!("{}: written ({})", d.name, hear.label());
        }
        Cmd::Daemon | Cmd::Mixer | Cmd::Lab(_) | Cmd::Udev(_) => unreachable!(),
    }
    Ok(())
}

fn switch(action: Switch, what: &str, device: Option<String>) -> Result<()> {
    use audient_desk::desk::ops::Op;
    let mut c = connect(false)?;
    let op = match (action, what) {
        (Switch::Toggle, _) => cli::toggle(&desk_of(&mut c, &device)?, what)?,
        (a, "cut") => Op::Cut { on: matches!(a, Switch::On) },
        (a, "dim") => Op::Dim { on: matches!(a, Switch::On) },
        (a, "talkback") => Op::Talkback { on: matches!(a, Switch::On) },
        (a, _) => Op::Alt { on: matches!(a, Switch::On) },
    };
    apply(&mut c, device, op)
}

fn udev_install(print: bool) -> Result<()> {
    let path = std::path::Path::new("/etc/udev/rules.d/70-audient-desk.rules");
    if print || !rustix::process::geteuid().is_root() {
        print!("{UDEV_RULE}");
        if !print {
            eprintln!("Run as root to install it in {}, or add it to your system configuration.", path.display());
        }
        return Ok(());
    }
    std::fs::write(path, UDEV_RULE)?;
    let ok = std::process::Command::new("udevadm").args(["control", "--reload"]).status()?.success();
    println!("installed {}{}; replug the interface or log in again", path.display(), if ok { "" } else { " (udevadm reload failed)" });
    Ok(())
}

fn run_lab(cmd: LabCmd) -> Result<()> {
    let mut bench = lab::open()?;
    let link = &mut bench.link;
    match cmd {
        LabCmd::Probe => lab::print_probe(&lab::probe(link)),
        LabCmd::Read { unit, cs, cn } => {
            let (unit, cs, cn) = (num(&unit)?, num(&cs)?, num(&cn)?);
            let len = link
                .profile()
                .safe
                .rows()
                .iter()
                .find(|r| r.dir == audient_desk::protocol::Dir::Get && r.unit == unit && r.cs.contains(&cs))
                .map(|r| r.len)
                .ok_or_else(|| anyhow::anyhow!("not in the safe list"))?;
            println!("{}", hex(&link.send(&Request::get(unit, cs, cn, len))?));
        }
        LabCmd::Write { unit, cs, cn, value } => {
            let req = Request::set(num(&unit)?, num(&cs)?, num(&cn)?, value_bytes(&value)?);
            let confirmed = matches!(link.check(&req), Err(audient_desk::profile::Refusal::NotVerified))
                && lab::confirm(&format!("{req} is not verified."));
            lab::write(link, req, confirmed)?;
        }
        LabCmd::Events => {
            for ev in lab::drain_events(link, 64)? {
                println!("unit 0x{:02x} CS 0x{:02x} index {}", ev[3], ev[0], ev[1]);
            }
        }
        LabCmd::Loop { code, channel, level } => {
            let code = num(&code)?;
            // Computer 5–6 only, and quiet: nobody may hear the tone.
            if !(5..=6).contains(&channel) {
                bail!("the tone goes to Computer 5 or 6 only");
            }
            if level > -30.0 {
                bail!("the tone level is −30 dBFS or lower");
            }
            let cfg = lab::LoopConfig { tone_channel: channel.saturating_sub(1), level_dbfs: level, ..Default::default() };
            let req = Request::set(0x34, 6, lab::PROBE_CN, vec![code]);
            let confirmed = matches!(link.check(&req), Err(audient_desk::profile::Refusal::NotVerified))
                && lab::confirm(&format!("Code 0x{code:02x} is not verified."));
            let m = lab::measure_code(link, code, &cfg, confirmed)?;
            println!("code 0x{code:02x}: tone {:.1} dBFS, rms {:.1} dBFS, peak {:.4}", m.tone_db, m.rms_db, m.peak);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    /// clap checks a command's definition only when it is parsed; this
    /// parses every one of them.
    #[test]
    fn the_command_line_is_well_formed() {
        Cli::command().debug_assert();
        for args in [&["volume", "-1"][..], &["volume", "phones", "-30dB"], &["volume", "speakers", "+2"]] {
            let cli = Cli::try_parse_from(std::iter::once("audient-desk").chain(args.iter().copied())).unwrap();
            assert!(matches!(cli.cmd, Cmd::Volume { .. }), "{args:?}");
        }
        // --device goes before or after any command.
        for args in [&["cut", "toggle", "--device", "port-9-12"][..], &["--device", "port-9-12", "undo"]] {
            let cli = Cli::try_parse_from(std::iter::once("audient-desk").chain(args.iter().copied())).unwrap();
            assert_eq!(cli.device.as_deref(), Some("port-9-12"), "{args:?}");
        }
    }
}
