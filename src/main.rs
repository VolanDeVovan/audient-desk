use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Result, anyhow};
use clap::Parser;

use audient_desk::cli::{self, Cli, Cmd};
use audient_desk::daemon::bus::{Bus, SimBus, UsbBus};
use audient_desk::daemon::{self, Config};
use audient_desk::store::Store;
use audient_desk::{lab, runtime, sim, tray};

fn main() -> ExitCode {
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
    let r = match cli.cmd {
        Some(Cmd::Lab(cmd)) => lab::run(cmd),
        Some(Cmd::Daemon) => run_daemon(),
        Some(Cmd::Mixer) => audient_desk::ui::run().map_err(|e| anyhow!("{e}")),
        other => cli::run(other),
    };
    // 2 is clap's, for a wrong command line; 3 asks for --yes (spec §8.10).
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("Error: {e:#}");
            ExitCode::from(if e.is::<cli::NeedsConfirm>() { 3 } else { 1 })
        }
    }
}

/// Run the driver in this process until it is told to quit: on the card, or
/// on a simulated one with a little signal on its inputs.
fn run_daemon() -> Result<()> {
    let (lock, cfg, bus): (_, _, Box<dyn Bus>) = if runtime::simulated() {
        let card = sim::SimCard::new();
        for (ch, db) in [(0, -18.0), (1, -40.0), (10, -12.0), (11, -14.0), (12, -20.0), (13, -22.0)] {
            card.set_input_level(ch, db);
        }
        let store = Store::new(std::env::temp_dir().join(format!("audient-desk-sim-{}", rustix::process::getuid().as_raw())));
        (None, Config::new(store, false), Box::new(SimBus::with(card)))
    } else {
        let lock = runtime::Lock::try_acquire()?.ok_or_else(|| anyhow!("another audient-desk daemon or lab run is active"))?;
        (Some(lock), Config::new(Store::default_location(), true), Box::new(UsbBus))
    };
    let socket = cfg.socket.clone();
    let h = daemon::spawn(cfg, bus)?;
    if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some() {
        std::thread::Builder::new().name("audient-tray".into()).spawn(move || tray::run(socket))?;
    }
    let stop = Arc::new(AtomicBool::new(false));
    for sig in [signal_hook::consts::SIGINT, signal_hook::consts::SIGTERM] {
        signal_hook::flag::register(sig, stop.clone())?;
    }
    while !stop.load(Ordering::Relaxed) && !h.finished() {
        std::thread::sleep(Duration::from_millis(200));
    }
    let r = h.stop();
    drop(lock);
    r
}
