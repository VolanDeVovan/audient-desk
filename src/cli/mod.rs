//! Command-line client of the daemon (spec §8.10).

/// Print to stdout. A closed pipe (`get | head`) ends the command quietly:
/// the reader has what it wanted.
macro_rules! out {
    ($($t:tt)*) => { $crate::cli::emit(&format!($($t)*)) };
}
macro_rules! outln {
    ($($t:tt)*) => { $crate::cli::emit(&format!("{}\n", format_args!($($t)*))) };
}

mod args;
pub mod paths;
mod render;

use std::io::{BufRead, IsTerminal, Write};

use anyhow::{Result, anyhow, bail};

pub use args::{Cli, Cmd};
use args::{DriverCmd, FirmwareCmd, Hear, OutsideCmd, PresetCmd, UdevCmd};
pub use render::{headline, render_firmware, render_stage, render_status};

use crate::desk::firstrun::{self, Connected, HearSelf};
use crate::desk::ops::{Op, OpError};
use crate::ipc::{self, Client, ClientError, DaemonError, DeviceStatus, Encoding, Event, Reply, Req, Status};
use crate::profile::{self, Profile};

const UDEV_RULE: &str = include_str!("../../assets/udev/70-audient-desk.rules");

fn emit(s: &str) {
    let mut o = std::io::stdout().lock();
    if o.write_all(s.as_bytes()).and_then(|_| o.flush()).is_err() {
        std::process::exit(0);
    }
}

/// A change that waits for the user's yes: exit status 3 (spec §8.10).
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct NeedsConfirm(pub String);

/// Run one command of a client of the driver; `None` is `status`.
pub fn run(cmd: Option<Cmd>) -> Result<()> {
    let Some(cmd) = cmd else { return status(false) };
    match cmd {
        Cmd::Status { json } => status(json.json)?,
        Cmd::Get { path, json } => get(&path, json.json)?,
        Cmd::Set { path, value, yes } => set(&path, &value, yes.yes)?,
        Cmd::Watch { json } => watch(json.json)?,
        Cmd::Undo => history(Req::Undo, "Undid")?,
        Cmd::Redo => history(Req::Redo, "Redid")?,
        Cmd::CopyMix { from, to } => drop(connect(false)?.request(Req::Apply { op: Op::CopyMix { from, to } })?),
        Cmd::Preset(cmd) => preset(cmd)?,
        Cmd::Setup { speakers, second_speakers, headphones, mics, hear } => setup(speakers, second_speakers, headphones, &mics, hear)?,
        Cmd::Reset { yes } => {
            let mut c = connect(false)?;
            confirm("This puts sends, routing and names back to what the first run set", yes.yes)?;
            c.request(Req::Reset)?;
        }
        Cmd::Outside(OutsideCmd::Restore) => drop(connect(false)?.request(Req::Restore)?),
        Cmd::Outside(OutsideCmd::Accept) => drop(connect(false)?.request(Req::Accept)?),
        Cmd::Firmware(cmd) => firmware(cmd)?,
        Cmd::Driver(cmd) => driver(cmd)?,
        Cmd::Udev(UdevCmd::Install) => udev_install()?,
        Cmd::Udev(UdevCmd::Print) => out!("{UDEV_RULE}"),
        Cmd::Daemon | Cmd::Mixer | Cmd::Lab(_) => unreachable!("main runs these itself"),
    }
    Ok(())
}

fn connect(json: bool) -> Result<Client> {
    Ok(ipc::connect(if json { Encoding::Json } else { Encoding::Binary })?)
}

fn fetch(c: &mut Client) -> Result<Status> {
    match c.request(Req::Status)? {
        Reply::Status(s) => Ok(s),
        r => bail!("unexpected reply {r:?}"),
    }
}

/// The card in use and its profile, or why there is none.
fn device(s: &Status) -> Result<(&DeviceStatus, std::sync::Arc<Profile>)> {
    let d = s.device.as_deref().ok_or_else(|| anyhow!("{}", headline(s)))?;
    let p = profile::by_model(&d.model).ok_or_else(|| anyhow!("unknown model {}", d.model))?;
    Ok((d, p))
}

/// Ask in a terminal; in a script, stop with status 3 and say how to go
/// ahead.
fn confirm(what: &str, yes: bool) -> Result<()> {
    if yes {
        return Ok(());
    }
    if !(std::io::stdin().is_terminal() && std::io::stderr().is_terminal()) {
        return Err(NeedsConfirm(format!("{what}: add --yes to go ahead")).into());
    }
    match prompt(&format!("{what}. Go ahead? [y/N] "))?.as_str() {
        "y" | "yes" => Ok(()),
        _ => bail!("cancelled"),
    }
}

fn prompt(q: &str) -> Result<String> {
    eprint!("{q}");
    std::io::stderr().flush()?;
    let mut a = String::new();
    std::io::stdin().lock().read_line(&mut a)?;
    Ok(a.trim().to_ascii_lowercase())
}

fn bypass_question(output: &str, lowered: Option<f32>) -> String {
    let lowered = lowered.map(|db| format!(", and its mix's master goes down to {}", crate::desk::fmt::db(db))).unwrap_or_default();
    format!("{output} will bypass the volume knob: Mute speakers and Quieter no longer act on it{lowered}")
}

fn status(json: bool) -> Result<()> {
    let s = fetch(&mut connect(json)?)?;
    if json {
        outln!("{}", serde_json::to_string_pretty(&s)?);
    } else {
        out!("{}", render_status(&s));
    }
    Ok(())
}

fn get(wanted: &[String], json: bool) -> Result<()> {
    let s = fetch(&mut connect(false)?)?;
    let (d, p) = device(&s)?;
    let all = paths::entries(&p, &d.desk);
    let picked = paths::select(&all, wanted)?;
    if json {
        let map: serde_json::Map<String, serde_json::Value> = picked.iter().map(|e| (e.path.clone(), e.value.clone().into())).collect();
        outln!("{}", serde_json::Value::Object(map));
    } else if let [one] = &picked[..]
        && wanted.len() == 1
        && wanted[0] == one.path
    {
        // One whole path: the value alone, for `$(audient-desk get …)`.
        outln!("{}", one.value);
    } else {
        let w = picked.iter().map(|e| e.path.len()).max().unwrap_or(0);
        for e in picked {
            outln!("{:<w$}  {}", e.path, e.value);
        }
    }
    Ok(())
}

fn set(path: &str, value: &str, yes: bool) -> Result<()> {
    let mut c = connect(false)?;
    let s = fetch(&mut c)?;
    let (d, p) = device(&s)?;
    let op = paths::write(&p, &d.desk, path, value, yes)?;
    paths::check_volume(&op)?;
    match c.request(Req::Apply { op: op.clone() }) {
        Err(ClientError::Daemon(DaemonError::Op(OpError::NeedsConfirm { output, lowers_master_to }))) => {
            confirm(&bypass_question(&output, lowers_master_to), false)?;
            let Op::OutputSource { output, source, .. } = op else { unreachable!("only a source asks") };
            c.request(Req::Apply { op: Op::OutputSource { output, source, confirmed: true } })?;
        }
        r => drop(r?),
    }
    Ok(())
}

fn watch(json: bool) -> Result<()> {
    let mut c = connect(json)?;
    let mut out = std::io::stdout().lock();
    // A closed pipe (`watch | head`, a widget that went away) ends the
    // watch quietly.
    let mut line = |l: String| writeln!(out, "{l}").and_then(|_| out.flush()).is_ok();
    let Reply::Status(first) = c.request(Req::Subscribe { meters: false })? else { bail!("unexpected reply") };
    if json {
        if !line(serde_json::to_string(&Event::Status(first))?) {
            return Ok(());
        }
        while line(serde_json::to_string(&c.next_event()?)?) {}
        return Ok(());
    }
    // The headline now, then each setting that changes and each headline.
    let entries = |s: &Status| device(s).map(|(d, p)| paths::entries(&p, &d.desk)).unwrap_or_default();
    let mut head = headline(&first);
    let mut before = entries(&first);
    if !line(head.clone()) {
        return Ok(());
    }
    loop {
        let Event::Status(s) = c.next_event()? else { continue };
        let now = headline(&s);
        if now != head && !line(now.clone()) {
            return Ok(());
        }
        head = now;
        let after = entries(&s);
        for e in &after {
            if !before.iter().any(|b| b.path == e.path && b.value == e.value) && !line(format!("{} {}", e.path, e.value)) {
                return Ok(());
            }
        }
        before = after;
    }
}

/// Undo or redo, and say what it was.
fn history(req: Req, done: &str) -> Result<()> {
    let mut c = connect(false)?;
    let s = fetch(&mut c)?;
    let (d, _) = device(&s)?;
    let what = if req == Req::Undo { d.undo.clone() } else { d.redo.clone() };
    c.request(req)?;
    if let Some(w) = what {
        outln!("{done}: {w}");
    }
    Ok(())
}

fn preset(cmd: PresetCmd) -> Result<()> {
    let mut c = connect(false)?;
    match cmd {
        PresetCmd::List { json } => {
            let Reply::Presets(list) = c.request(Req::Presets)? else { bail!("unexpected reply") };
            if json.json {
                outln!("{}", serde_json::to_string(&list)?);
            } else {
                for p in list {
                    let holds = if p.holds.is_empty() { String::new() } else { format!(" — also {}", p.holds.join(", ")) };
                    outln!("{}{}{holds}", p.name, if p.builtin { " (built in)" } else { "" });
                }
            }
        }
        PresetCmd::Load { name, yes, keep_muted } => load(&mut c, name, yes.yes, keep_muted)?,
        PresetCmd::Revert => {
            let s = fetch(&mut c)?;
            let name = device(&s)?.0.preset.clone().ok_or_else(|| anyhow!("no preset is loaded"))?;
            load(&mut c, name, false, false)?;
        }
        PresetCmd::Save { name } => drop(c.request(Req::PresetSave { name })?),
        PresetCmd::Delete { name } => drop(c.request(Req::PresetDelete { name })?),
        PresetCmd::Export { name } => {
            if let Reply::Text(t) = c.request(Req::PresetExport { name })? {
                out!("{t}");
            }
        }
        PresetCmd::Import { file } => {
            let toml = std::fs::read_to_string(&file).map_err(|e| anyhow!("{}: {e}", file.display()))?;
            c.request(Req::PresetImport { toml })?;
        }
    }
    Ok(())
}

/// Load a preset, asking the two questions of spec §6.2 as they come.
fn load(c: &mut Client, name: String, yes: bool, keep_muted: bool) -> Result<()> {
    let mut confirmed = yes || keep_muted;
    let mut unmute = if keep_muted { Some(false) } else { yes.then_some(true) };
    loop {
        match c.request(Req::PresetLoad { name: name.clone(), confirmed, unmute }) {
            Err(ClientError::Daemon(DaemonError::Op(OpError::NeedsConfirm { output, .. }))) if !confirmed => {
                confirm(&format!("{name} makes {output} bypass the volume knob"), false)?;
                confirmed = true;
            }
            Err(ClientError::Daemon(DaemonError::PresetUnmutes(_))) if unmute.is_none() => {
                let what = format!("{name} turns Mute speakers off");
                if !(std::io::stdin().is_terminal() && std::io::stderr().is_terminal()) {
                    return Err(NeedsConfirm(format!("{what}: add --yes to un-mute, or --keep-muted")).into());
                }
                unmute = Some(match prompt(&format!("{what}. Un-mute them? [y = un-mute, k = keep muted, N = cancel] "))?.as_str() {
                    "y" | "yes" => true,
                    "k" => false,
                    _ => bail!("cancelled"),
                });
            }
            r => {
                r?;
                return Ok(());
            }
        }
    }
}

fn setup(speakers: bool, second_speakers: bool, headphones: bool, mics: &[String], hear: Option<Hear>) -> Result<()> {
    let mut c = connect(false)?;
    let s = fetch(&mut c)?;
    let (d, p) = device(&s)?;
    let mics = mics
        .iter()
        .map(|m| {
            let (k, n) = m.split_once('=').unwrap_or((m, ""));
            let def = p.input(k).ok_or_else(|| anyhow!("no input {k}"))?;
            Ok((k.to_string(), if n.is_empty() { def.label.clone() } else { n.to_string() }))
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
    c.request(Req::FirstRun { desk })?;
    outln!("{}: written ({})", d.name, hear.label());
    Ok(())
}

fn firmware(cmd: FirmwareCmd) -> Result<()> {
    let mut c = connect(false)?;
    let req = match cmd {
        FirmwareCmd::Check => {
            let Reply::Firmware(f) = c.request(Req::FirmwareCheck)? else { bail!("unexpected reply") };
            out!("{}", render_firmware(&f));
            return Ok(());
        }
        FirmwareCmd::Update { version, file, untested, yes } => {
            let file = file.map(|f| std::path::absolute(&f).map(|p| p.display().to_string())).transpose()?;
            confirm("This writes new firmware to the interface. It plays no sound while this runs; do not unplug it", yes.yes)?;
            Req::FirmwareUpdate { version, file, untested }
        }
        FirmwareCmd::Revert { yes } => {
            confirm("This deletes the firmware update and runs the factory firmware, which may be older", yes.yes)?;
            Req::FirmwareRevert
        }
        FirmwareCmd::Restart { yes } => {
            confirm("This restarts the interface in its normal mode", yes.yes)?;
            Req::FirmwareRestart
        }
    };
    let Reply::Status(_) = c.request(Req::Subscribe { meters: false })? else { bail!("unexpected reply") };
    match c.request(req) {
        Err(ClientError::Daemon(e @ DaemonError::UntestedFirmware(_))) => {
            return Err(NeedsConfirm(format!("{e}: add --untested to install it")).into());
        }
        r => drop(r?),
    }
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
            let _ = c.request(Req::FirmwareDismiss);
            return match out {
                Ok(v) => {
                    outln!("Done: the interface runs firmware {v}.");
                    Ok(())
                }
                Err(e) => Err(anyhow!("{e}")),
            };
        }
        let line = render_stage(job.stage.as_ref());
        if line != last {
            outln!("{line}");
            last = line;
        }
    }
}

fn driver(cmd: DriverCmd) -> Result<()> {
    match cmd {
        DriverCmd::Stop => {
            if !ipc::stop_driver().map_err(|e| anyhow!(e))? {
                outln!("the driver is not running");
            }
        }
        DriverCmd::Restart => ipc::restart_driver().map_err(|e| anyhow!(e))?,
        DriverCmd::Scan => {
            let Reply::Status(s) = connect(false)?.request(Req::Rescan)? else { bail!("unexpected reply") };
            out!("{}", render_status(&s));
        }
        DriverCmd::Log => outln!("{}", crate::systemd::log(&crate::systemd::unit())),
    }
    Ok(())
}

fn udev_install() -> Result<()> {
    let path = std::path::Path::new("/etc/udev/rules.d/70-audient-desk.rules");
    if !rustix::process::geteuid().is_root() {
        bail!("run as root to install {}, or put `audient-desk udev print` into your system configuration", path.display());
    }
    std::fs::write(path, UDEV_RULE)?;
    // The rule is applied to a card already plugged in by a change event
    // for it: no replug is needed.
    let vendor = format!("--attr-match=idVendor={:04x}", crate::profile::AUDIENT_VENDOR);
    let udevadm = |args: &[&str]| std::process::Command::new("udevadm").args(args).status().is_ok_and(|s| s.success());
    if udevadm(&["control", "--reload"]) && udevadm(&["trigger", "--subsystem-match=usb", &vendor]) {
        outln!("installed {}", path.display());
    } else {
        outln!("installed {}; udevadm did not apply it: replug the interface or log in again", path.display());
    }
    Ok(())
}
