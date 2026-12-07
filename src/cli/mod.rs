//! Command-line client of the daemon (spec §8.10).

mod args;
mod render;
mod set;

use anyhow::{Result, anyhow, bail};
use clap::ValueEnum;

pub use args::{Cli, Cmd};
use args::{ClipsAction, FirmwareAction, Hear, PresetAction, Switch, Target, UdevCmd};
pub use render::{render_firmware, render_stage, render_status};
pub use set::{Toggle, VolumeTarget, parse_set, volume};

use crate::desk::firstrun::{self, Connected, HearSelf};
use crate::ipc::{self, Client, Encoding, Event, Reply, Req, Status};
use crate::profile;

const UDEV_RULE: &str = include_str!("../../assets/udev/70-audient-desk.rules");

fn connect(json: bool) -> Result<Client> {
    Ok(ipc::connect(if json { Encoding::Json } else { Encoding::Binary })?)
}

fn firmware(action: FirmwareAction, version: Option<String>, file: Option<std::path::PathBuf>, untested: bool, yes: bool) -> Result<()> {
    let mut c = connect(false)?;
    if action == FirmwareAction::Check {
        let r = c.request(Req::FirmwareCheck)?;
        let Reply::Firmware(f) = r else { bail!("unexpected reply {r:?}") };
        print!("{}", render_firmware(&f));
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
        FirmwareAction::Update => Req::FirmwareUpdate { version, file, untested },
        FirmwareAction::Revert => Req::FirmwareRevert,
        _ => Req::FirmwareRestart,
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
        let line = render_stage(job.stage.as_ref());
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

fn desk_of(c: &mut Client) -> Result<crate::desk::Desk> {
    Ok(status(c)?.device.ok_or_else(|| anyhow!("no interface connected"))?.desk)
}

fn apply(c: &mut Client, op: crate::desk::ops::Op) -> Result<()> {
    c.request(Req::Apply { op })?;
    Ok(())
}

/// Run one command of a client of the driver.
pub fn run(cmd: Cmd) -> Result<()> {
    match cmd {
        Cmd::Status { json } => {
            let mut c = connect(json)?;
            let s = status(&mut c)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&s)?);
            } else {
                print!("{}", render_status(&s));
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
                    Event::Status(s) => render_status(s),
                    Event::Panel { control } => format!("{control} changed on the interface"),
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
            apply(&mut c, parse_set(&path, &value, yes)?)?;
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
            apply(&mut c, volume(t, change)?)?;
        }
        Cmd::Cut { action } => switch(action, Toggle::Cut)?,
        Cmd::Dim { action } => switch(action, Toggle::Dim)?,
        Cmd::Alt { action } => switch(action, Toggle::Alt)?,
        Cmd::Talkback { action } => switch(action, Toggle::Talkback)?,
        Cmd::Clips { action: ClipsAction::Clear } => drop(connect(false)?.request(Req::ClearClips)?),
        Cmd::Preset { action, name, yes, keep_muted, json } => {
            let mut c = connect(false)?;
            let need = || name.clone().ok_or_else(|| anyhow!("name the preset"));
            match action {
                PresetAction::List => {
                    let Reply::Presets(list) = c.request(Req::Presets)? else { bail!("unexpected reply") };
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
                    name: need()?,
                    confirmed: yes,
                    unmute: if keep_muted { Some(false) } else { yes.then_some(true) },
                })?),
                PresetAction::Save => drop(c.request(Req::PresetSave { name: need()? })?),
                PresetAction::Delete => drop(c.request(Req::PresetDelete { name: need()? })?),
                PresetAction::Export => {
                    if let Reply::Text(t) = c.request(Req::PresetExport { name: need()? })? {
                        print!("{t}");
                    }
                }
                PresetAction::Import => {
                    let toml = std::fs::read_to_string(need()?)?;
                    c.request(Req::PresetImport { toml })?;
                }
            }
        }
        Cmd::Undo => drop(connect(false)?.request(Req::Undo)?),
        Cmd::Redo => drop(connect(false)?.request(Req::Redo)?),
        Cmd::Restore => drop(connect(false)?.request(Req::Restore)?),
        Cmd::Reset => drop(connect(false)?.request(Req::Reset)?),
        Cmd::Firmware { action, version, file, untested, yes } => firmware(action, version, file, untested, yes)?,
        Cmd::Accept => drop(connect(false)?.request(Req::Accept)?),
        Cmd::Quit => match Client::connect(&crate::runtime::socket_path(), Encoding::Binary) {
            Ok(mut c) => drop(c.request(Req::Quit)?),
            Err(_) => println!("the driver is not running"),
        },
        Cmd::Setup { speakers, second_speakers, headphones, mics, hear } => {
            let mut c = connect(false)?;
            let s = status(&mut c)?;
            let d = s.device.as_ref().ok_or_else(|| anyhow!("no interface connected"))?;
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
            c.request(Req::FirstRun { desk })?;
            println!("{}: written ({})", d.name, hear.label());
        }
        Cmd::Udev(UdevCmd::Install { print }) => udev_install(print)?,
        Cmd::Daemon | Cmd::Mixer | Cmd::Lab(_) => unreachable!("main runs these itself"),
    }
    Ok(())
}

fn switch(action: Switch, what: Toggle) -> Result<()> {
    let mut c = connect(false)?;
    let op = match action {
        Switch::Toggle => what.flip(&desk_of(&mut c)?),
        Switch::On => what.set(true),
        Switch::Off => what.set(false),
    };
    apply(&mut c, op)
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
    // The rule is applied to a card already plugged in by a change event
    // for it: no replug is needed.
    let vendor = format!("--attr-match=idVendor={:04x}", crate::profile::AUDIENT_VENDOR);
    let udevadm = |args: &[&str]| std::process::Command::new("udevadm").args(args).status().is_ok_and(|s| s.success());
    if udevadm(&["control", "--reload"]) && udevadm(&["trigger", "--subsystem-match=usb", &vendor]) {
        println!("installed {}", path.display());
    } else {
        println!("installed {}; udevadm did not apply it: replug the interface or log in again", path.display());
    }
    Ok(())
}
