//! Render the mixer window to a PNG without a display: the daemon runs on
//! a simulated card in-process.
//! `cargo run --example shot -- out.png [mixer|matrix|inputs|device|presets|firmware|two|firstrun1..4]`.

use std::time::Duration;

use audient_desk::daemon::{self, Config, bus::SimBus};
use audient_desk::desk::firstrun::{self, Connected, HearSelf};
use audient_desk::desk::ops::Op;
use audient_desk::ipc::{Client, Encoding, Event, Reply, Req};
use audient_desk::profile;
use audient_desk::sim::SimCard;
use audient_desk::store::Store;
use audient_desk::ui::app::App;

fn main() -> anyhow::Result<()> {
    let out = std::env::args().nth(1).unwrap_or_else(|| "shot.png".into());
    let page = std::env::args().nth(2).unwrap_or_else(|| "mixer".into());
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
        Box::new({
            let bus = SimBus::with(card);
            // Two cards: the header becomes a switch.
            if page == "two" {
                bus.cards.lock().unwrap().push(SimCard::new().on_bus(3));
            }
            bus
        }),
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
    let fresh = page.starts_with("firstrun");
    // With two cards every request names the one shown.
    let mut first: Option<String> = None;
    if !fresh {
        let Reply::Status(st) = c.request(Req::Status)? else { anyhow::bail!("no status") };
        first = st.devices.first().map(|d| d.id.clone());
        for d in st.devices {
            c.request(Req::FirstRun { device: Some(d.id), desk: firstrun::desk(&p, &conn, HearSelf::OwnMix) })?;
        }
    }
    for op in [
        Op::MonitorLevel { db: -24.0 },
        Op::PhonesLevel { db: -18.0 },
        Op::SendLevel { input: "mic1".into(), mix: "a".into(), db: -8.0 },
        Op::SendLevel { input: "computer3".into(), mix: "a".into(), db: -4.0 },
        Op::SendLevel { input: "computer5".into(), mix: "a".into(), db: -12.0 },
        Op::RenamePair { pair: "computer12".into(), name: "System".into() },
        Op::RenamePair { pair: "computer34".into(), name: "Game".into() },
        Op::RenamePair { pair: "computer56".into(), name: "Chat".into() },
    ] {
        if !fresh {
            c.request(Req::Apply { device: first.clone(), op })?;
        }
    }
    c.request(Req::PresetSave { device: first.clone(), name: "Streaming".into() })?;
    if std::env::var("AUDIENT_DESK_FIRMWARE_INDEX").is_ok() {
        c.request(Req::FirmwareCheck { device: first.clone() })?;
    }
    let Reply::Presets(presets) = c.request(Req::Presets { device: first.clone() })? else { anyhow::bail!("no presets") };
    let mut w = Client::connect(&dir.join("sock"), Encoding::Binary)?;
    let Reply::Status(mut status) = w.request(Req::Subscribe { meters: true })? else { anyhow::bail!("no status") };
    // The sheet while an update writes.
    if page == "firmware" {
        status.firmware = Some(audient_desk::ipc::FirmwareJob {
            name: "iD14 MKII".into(),
            task: audient_desk::ipc::FirmwareTask::Update { version: Some("1.1.2".into()) },
            stage: Some(audient_desk::firmware::dfu::Stage::Writing { done: 30000, total: 80640 }),
            running: true,
            outcome: None,
            hung: false,
            file: None,
        });
    }
    let meters = loop {
        if let Event::Meters { meters, .. } = w.next_event()? {
            break meters;
        }
    };
    let mut app = App::preview(status, Some(meters));
    app.select_mix(1);
    app.set_presets(presets);
    app.show(&page);
    let mut sim = iced_test::simulator::Simulator::with_size(iced::Settings::default(), (1200.0, 760.0), app.view());
    let shot = sim.snapshot(&App::theme())?;
    // The snapshot is written as <stem>-<renderer>.png and never overwritten.
    let path = std::path::Path::new(&out);
    let stem = path.file_stem().unwrap().to_string_lossy().into_owned();
    let dir_of = path.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(std::path::Path::new("."));
    for e in std::fs::read_dir(dir_of)?.flatten() {
        if e.file_name().to_string_lossy().starts_with(&format!("{stem}-")) {
            let _ = std::fs::remove_file(e.path());
        }
    }
    shot.matches_image(&out)?;
    drop(sim);
    h.stop()?;
    let _ = std::fs::remove_dir_all(dir);
    println!("{out}");
    Ok(())
}
