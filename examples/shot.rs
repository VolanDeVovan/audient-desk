//! Render the mixer window to PNGs without a display: the daemon runs on a
//! simulated card in-process. The pages are those of the mockup (the
//! claude.ai artifact named in `docs/spec.md` §8).
//!
//! `cargo run --example shot -- out.png [page] [width]` renders one page;
//! `cargo run --example shot -- --all DIR` renders every page at 1200 and
//! 900 px as `DIR/<page>-<width>.png`.

use std::path::{Path, PathBuf};
use std::time::Duration;

use audient_desk::access::Standing;
use audient_desk::daemon::{self, Config, bus::SimBus};
use audient_desk::desk::firstrun::{self, Connected, HearSelf};
use audient_desk::desk::ops::Op;
use audient_desk::device::Meters;
use audient_desk::ipc::{Client, Encoding, Event, PresetInfo, Problem, Reply, Req, Status};
use audient_desk::profile;
use audient_desk::sim::SimCard;
use audient_desk::store::Store;
use audient_desk::ui::app::{App, Incoming};
use audient_desk::ui::theme;

/// Every page: the mockup's pages, the error states one by one, and the
/// sheets and menus the mockup shows on its Menus and OutputSource pages.
const PAGES: &[&str] = &[
    "mixer",
    "matrix",
    "inputs",
    "device",
    "names",
    "menus",
    "source",
    "talk",
    "changed",
    "notfound",
    "access",
    "bid",
    "vm",
    "stopped",
    "notverified",
    "mismatch",
    "update",
    "older",
    "firmware",
    "log",
    "firstrun1",
    "firstrun2",
    "firstrun3",
    "firstrun4",
];

struct Base {
    status: Status,
    meters: Meters,
    presets: Vec<PresetInfo>,
}

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let base = run_daemon()?;
    if args.first().map(String::as_str) == Some("--all") {
        let dir = PathBuf::from(args.get(1).cloned().unwrap_or_else(|| "shots".into()));
        std::fs::create_dir_all(&dir)?;
        for page in PAGES {
            for width in [1200.0, 900.0] {
                let out = dir.join(format!("{page}-{width}.png"));
                render(&base, page, width, &out)?;
                println!("{}", out.display());
            }
        }
        return Ok(());
    }
    let out = PathBuf::from(args.first().cloned().unwrap_or_else(|| "shot.png".into()));
    let page = args.get(1).cloned().unwrap_or_else(|| "mixer".into());
    let width = args.get(2).and_then(|w| w.parse().ok()).unwrap_or(1200.0);
    render(&base, &page, width, &out)?;
    println!("{}", out.display());
    Ok(())
}

/// The daemon on a simulated card, set up as the mockup shows it.
fn run_daemon() -> anyhow::Result<Base> {
    let dir = std::env::temp_dir().join(format!("audient-desk-shot-{}", std::process::id()));
    let card = SimCard::new();
    for (ch, db) in [(0, -18.0), (1, -40.0), (10, -9.0), (11, -11.0), (12, -20.0), (13, -22.0)] {
        card.set_input_level(ch, db);
    }
    let h = daemon::spawn(
        Config {
            socket: dir.join("sock"),
            store: Store::new(dir.join("cfg")),
            neighbours: false,
            firmware_index: std::env::var("AUDIENT_DESK_FIRMWARE_INDEX").ok(),
        },
        Box::new(SimBus::with(card)),
    )?;
    let mut c = loop {
        if let Ok(c) = Client::connect(&dir.join("sock"), Encoding::Binary) {
            break c;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    std::thread::sleep(Duration::from_millis(1200));
    let p = profile::by_model("id14mk2").unwrap();
    let conn = Connected {
        speakers: true,
        second_speakers: true,
        headphones: true,
        mics: vec![("mic1".into(), "MV7".into()), ("mic2".into(), "Mic 2".into())],
    };
    c.request(Req::FirstRun { device: None, desk: firstrun::desk(&p, &conn, HearSelf::OwnMix) })?;
    c.request(Req::PresetLoad { device: None, name: "Own headphone mix".into(), confirmed: true, unmute: Some(false) })?;
    for op in [
        Op::MonitorLevel { db: -24.0 },
        Op::SendLevel { input: "mic1".into(), mix: "a".into(), db: -8.0 },
        Op::SendLevel { input: "mic2".into(), mix: "a".into(), db: 0.0 },
        Op::SendLevel { input: "computer1".into(), mix: "a".into(), db: 0.0 },
        Op::SendLevel { input: "computer3".into(), mix: "a".into(), db: -4.0 },
        Op::SendLevel { input: "computer5".into(), mix: "a".into(), db: -12.0 },
        Op::TalkbackSource { input: Some("mic2".into()) },
        Op::RenamePair { pair: "computer12".into(), name: "System".into() },
        Op::RenamePair { pair: "computer34".into(), name: "Game".into() },
        Op::RenamePair { pair: "computer56".into(), name: "Chat".into() },
    ] {
        c.request(Req::Apply { device: None, op })?;
    }
    c.request(Req::PresetSave { device: None, name: "Streaming".into() })?;
    c.request(Req::PresetLoad { device: None, name: "Own headphone mix".into(), confirmed: true, unmute: Some(false) })?;
    for op in [
        Op::SendLevel { input: "mic1".into(), mix: "a".into(), db: -8.0 },
        Op::SendLevel { input: "mic2".into(), mix: "a".into(), db: 0.0 },
        Op::AltTrim { db: -2.0 },
        Op::SendLevel { input: "computer3".into(), mix: "a".into(), db: -4.0 },
        Op::SendLevel { input: "computer5".into(), mix: "a".into(), db: -12.0 },
        Op::TalkbackSource { input: Some("mic2".into()) },
    ] {
        c.request(Req::Apply { device: None, op })?;
    }
    if std::env::var("AUDIENT_DESK_FIRMWARE_INDEX").is_ok() {
        c.request(Req::FirmwareCheck { device: None })?;
    }
    let Reply::Presets(presets) = c.request(Req::Presets { device: None })? else { anyhow::bail!("no presets") };
    let mut w = Client::connect(&dir.join("sock"), Encoding::Binary)?;
    let Reply::Status(status) = w.request(Req::Subscribe { meters: true })? else { anyhow::bail!("no status") };
    let meters = loop {
        if let Event::Meters { meters, .. } = w.next_event()? {
            break meters;
        }
    };
    drop(w);
    h.stop()?;
    let _ = std::fs::remove_dir_all(dir);
    Ok(Base { status, meters, presets })
}

/// The window on one page at one width.
fn app_for(base: &Base, page: &str, width: f32) -> App {
    let mut status = base.status.clone();
    let device = status.devices.first().map(|d| d.name.clone()).unwrap_or_default();
    if let Some(d) = status.devices.first_mut() {
        match page {
            "changed" => d.changed_outside = Some("Mix A master, by alsamixer".into()),
            "notverified" => d.standing = Standing::ProfileNotVerified,
            "mismatch" => {
                d.standing = Standing::ProfileMismatch { problems: vec![format!("{device} reports 12 outputs; its profile expects 6")] }
            }
            "update" => d.standing = Standing::FirmwareUntested { version: "1.0.9".into() },
            // Names in the system, with Computer 3–4 renamed and PipeWire
            // still running the old name.
            "names" => {
                let profile = audient_desk::profile::by_model("id14mk2").expect("the iD14 MKII profile");
                let nodes = audient_desk::pwnodes::nodes(&profile, &d.desk)
                    .into_iter()
                    .map(|n| {
                        let renamed = n.name.ends_with("computer34");
                        audient_desk::ipc::PipeWireNode {
                            running: Some(if renamed { "Computer 3–4".into() } else { n.description.clone() }),
                            wanted: n.description,
                            apps: if renamed { vec!["Factorio".into()] } else { vec![] },
                            name: n.name,
                        }
                    })
                    .collect();
                d.pipewire = Some(audient_desk::ipc::PipeWireStatus { profile: Some("pro-audio".into()), config_current: true, nodes });
            }
            p if p.starts_with("firstrun") => d.first_run_done = false,
            _ => {}
        }
    }
    if page == "firmware" {
        status.firmware = Some(audient_desk::ipc::FirmwareJob {
            name: device.clone(),
            task: audient_desk::ipc::FirmwareTask::Update { version: Some("1.1.2".into()) },
            stage: Some(audient_desk::firmware::dfu::Stage::Writing { done: 30000, total: 80640 }),
            running: true,
            outcome: None,
            hung: false,
            file: None,
        });
    }
    let mut app = App::preview(status.clone(), Some(base.meters.clone()));
    app.set_width(width);
    app.select_mix(1);
    app.set_presets(base.presets.clone());
    // The error states: the card is gone, its last state under the sheet.
    let problem = match page {
        "notfound" => Some(Problem::NotFound),
        "access" => Some(Problem::NoAccess { device: device.clone() }),
        "bid" => Some(Problem::UsedBy { device: device.clone(), process: "bid".into(), pid: 4812 }),
        "vm" => Some(Problem::InVirtualMachine { device: device.clone() }),
        "stopped" => Some(Problem::Stopped { device: device.clone() }),
        _ => None,
    };
    if let Some(pr) = problem {
        app.feed(Incoming::Status(Status { devices: vec![], problems: vec![pr], ..status }));
    }
    if page == "older" {
        app.feed(Incoming::Older("0.1.0".into()));
    }
    match page {
        "menus" => {
            app.show("menus");
            app.show("unmute");
        }
        "source" => {
            app.show("source");
            app.show("confirm");
        }
        p => app.show(p),
    }
    app
}

fn render(base: &Base, page: &str, width: f32, out: &Path) -> anyhow::Result<()> {
    let app = app_for(base, page, width);
    let height = if page.starts_with("firstrun") { 540.0 } else { 760.0 };
    let mut sim = iced_test::simulator::Simulator::with_size(theme::settings(), (width, height), app.view());
    let shot = sim.snapshot(&theme::theme())?;
    // The snapshot is written as <stem>-<renderer>.png and never
    // overwritten: it goes to an empty folder and then to the asked name.
    let tmp = std::env::temp_dir().join(format!("audient-desk-shot-out-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp)?;
    shot.matches_image(tmp.join("shot.png"))?;
    for e in std::fs::read_dir(&tmp)?.flatten() {
        std::fs::copy(e.path(), out)?;
    }
    std::fs::remove_dir_all(&tmp)?;
    Ok(())
}
