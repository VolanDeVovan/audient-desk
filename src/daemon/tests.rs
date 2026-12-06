use super::bus::SimBus;
use super::*;
use crate::desk::OutSource;
use crate::desk::firstrun::{self, Connected, HearSelf};
use crate::desk::ops::Op;
use crate::ipc::{Client, ClientError};
use crate::sim::SimCard;

struct Rig {
    dir: PathBuf,
    card: SimCard,
    handle: Option<Handle>,
    index: Option<String>,
}

impl Rig {
    fn new(name: &str, card: SimCard) -> Rig {
        Rig::with_index(name, card, |_| None)
    }

    /// A rig whose daemon reads the firmware index `index(dir)` returns.
    fn with_index(name: &str, card: SimCard, index: impl FnOnce(&std::path::Path) -> Option<String>) -> Rig {
        let dir = std::env::temp_dir().join(format!("audient-desk-daemon-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let index = index(&dir);
        let mut r = Rig { dir, card, handle: None, index };
        r.start();
        r
    }

    fn start(&mut self) {
        let cfg = Config {
            socket: self.dir.join("sock"),
            store: Store::new(self.dir.join("config")),
            neighbours: false,
            firmware_index: self.index.clone(),
        };
        self.handle = Some(spawn(cfg, Box::new(SimBus::with(self.card.clone()))).unwrap());
    }

    fn restart(&mut self) {
        self.handle.take().unwrap().stop().unwrap();
        self.start();
    }

    fn client(&self, enc: Encoding) -> Client {
        Client::connect(&self.dir.join("sock"), enc).unwrap()
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        if let Some(h) = self.handle.take() {
            let _ = h.stop();
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn wait(mut f: impl FnMut() -> bool) {
    let start = Instant::now();
    while !f() {
        assert!(start.elapsed() < Duration::from_secs(5), "timed out");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn status(c: &mut Client) -> Status {
    match c.request(Req::Status).unwrap() {
        Reply::Status(s) => s,
        r => panic!("{r:?}"),
    }
}

fn first_run(c: &mut Client) {
    let p = profile::by_model("id14mk2").unwrap();
    let conn = Connected { speakers: true, second_speakers: false, headphones: true, mics: vec![("mic1".into(), "Voice".into())] };
    let desk = firstrun::desk(&p, &conn, HearSelf::OwnMix);
    c.request(Req::FirstRun { device: None, desk }).unwrap();
}

/// Headphones on Mix A, and mic 1's send to Mix A as the card holds it.
fn phones_on_a(card: &SimCard) -> bool {
    card.state().out_shadow[5] == 0x14
}

fn mic1_in_a(card: &SimCard) -> bool {
    card.state().matrix[2] > i16::MIN
}

fn db(g: f32) -> f32 {
    20.0 * g.log10()
}

#[test]
fn nothing_is_written_before_the_first_run() {
    let rig = Rig::new("first", SimCard::new());
    let mut c = rig.client(Encoding::Binary);
    wait(|| status(&mut c).devices.len() == 1);
    let s = status(&mut c);
    assert!(!s.devices[0].first_run_done);
    let e = c.request(Req::Apply { device: None, op: Op::Mute { input: "mic1".into(), on: true } });
    assert!(matches!(e, Err(ClientError::Daemon(DaemonError::FirstRunPending))));
    // A reading that differs from the model (a knob turn) must not start
    // the power check and its rewrite either.
    rig.card.select_knob(crate::sim::KnobRole::Monitor);
    rig.card.turn_knob(10.0);
    std::thread::sleep(POWER_CHECK + Duration::from_millis(1500));
    assert!(rig.card.received().iter().all(|r| r.request_type == 0xa1), "only reads before the first run");
    first_run(&mut c);
    // Own mix: Mix A on the headphones carries mic 1 and Computer 1–2.
    wait(|| phones_on_a(&rig.card) && mic1_in_a(&rig.card));
    assert!(rig.card.gain(0, 0) == 0.0, "the mic stays out of the speakers");
    assert!(status(&mut c).devices[0].first_run_done);
}

#[test]
fn a_change_reaches_the_card_and_undo_takes_it_back() {
    let rig = Rig::new("apply", SimCard::new());
    let mut c = rig.client(Encoding::Json);
    wait(|| status(&mut c).devices.len() == 1);
    first_run(&mut c);
    c.request(Req::Apply { device: None, op: Op::MonitorLevel { db: -20.0 } }).unwrap();
    wait(|| (db(rig.card.gain(0, 10)) + 20.0).abs() < 0.1);
    c.request(Req::Apply { device: None, op: Op::SendLevel { input: "computer1".into(), mix: "main".into(), db: -10.0 } }).unwrap();
    wait(|| (db(rig.card.gain(0, 10)) + 30.0).abs() < 0.1);
    let s = status(&mut c);
    assert!(s.devices[0].undo.as_deref().unwrap().contains("computer1"));
    c.request(Req::Undo { device: None }).unwrap();
    wait(|| (db(rig.card.gain(0, 10)) + 20.0).abs() < 0.1);
    // The volume was not an undo record and stays.
    assert_eq!(status(&mut c).devices[0].desk.monitor.level, -20.0);
    assert!(matches!(c.request(Req::Undo { device: None }), Err(ClientError::Daemon(DaemonError::Nothing(_)))));
    c.request(Req::Redo { device: None }).unwrap();
    wait(|| (db(rig.card.gain(0, 10)) + 30.0).abs() < 0.1);
}

#[test]
fn bypassing_the_knob_asks_first() {
    let rig = Rig::new("confirm", SimCard::new());
    let mut c = rig.client(Encoding::Binary);
    wait(|| status(&mut c).devices.len() == 1);
    first_run(&mut c);
    let op = |confirmed| Op::OutputSource { output: "speakers".into(), source: OutSource::Mix("a".into()), confirmed };
    let e = c.request(Req::Apply { device: None, op: op(false) });
    assert!(matches!(e, Err(ClientError::Daemon(DaemonError::Op(ops::OpError::NeedsConfirm { .. })))), "{e:?}");
    c.request(Req::Apply { device: None, op: op(true) }).unwrap();
}

#[test]
fn power_loss_is_noticed_and_the_state_written_again() {
    let rig = Rig::new("power", SimCard::new());
    let mut c = rig.client(Encoding::Binary);
    wait(|| status(&mut c).devices.len() == 1);
    first_run(&mut c);
    wait(|| phones_on_a(&rig.card));
    c.request(Req::Apply { device: None, op: Op::PhonesLevel { db: -20.0 } }).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    // Losing power without a new USB address: only the pattern tells. The
    // simulated card starts a new request log then.
    rig.card.lose_power_keep_address();
    let sent_before = 0;
    assert!(!phones_on_a(&rig.card));
    wait(|| phones_on_a(&rig.card) && mic1_in_a(&rig.card));
    // The rewrite leaves both volumes where the power-on put them.
    let volume = |r: &crate::protocol::Setup| {
        let (unit, cs) = ((r.index >> 8) as u8, (r.value >> 8) as u8);
        r.request_type == 0x21 && ((unit == 0x36 && cs == 0x12) || (unit == 0x0a && cs == 2))
    };
    assert!(!rig.card.received()[sent_before..].iter().any(volume), "a volume was written after the power loss");
    let m = status(&mut c).devices.remove(0).desk.monitor;
    assert_eq!(m.phones, crate::desk::OFF_DB);
}

#[test]
fn replug_writes_the_saved_state_and_restart_keeps_it() {
    let mut rig = Rig::new("replug", SimCard::new());
    let mut c = rig.client(Encoding::Binary);
    wait(|| status(&mut c).devices.len() == 1);
    first_run(&mut c);
    c.request(Req::Apply { device: None, op: Op::Mute { input: "mic1".into(), on: true } }).unwrap();
    wait(|| !mic1_in_a(&rig.card));
    rig.card.unplug();
    wait(|| status(&mut c).devices.is_empty());
    assert_eq!(status(&mut c).problems, vec![Problem::NotFound]);
    rig.card.power_cycle();
    rig.card.plug();
    wait(|| status(&mut c).devices.len() == 1);
    // Written again from the saved state: mic still muted, Mix A on phones.
    wait(|| phones_on_a(&rig.card));
    assert!(!mic1_in_a(&rig.card));
    drop(c);
    rig.restart();
    let mut c = rig.client(Encoding::Binary);
    wait(|| status(&mut c).devices.len() == 1);
    let d = &status(&mut c).devices[0];
    assert!(d.first_run_done && d.desk.inputs[0].mute);
}

#[test]
fn a_hang_stops_the_card_and_says_so() {
    let rig = Rig::new("hang", SimCard::new());
    let mut c = rig.client(Encoding::Binary);
    wait(|| status(&mut c).devices.len() == 1);
    first_run(&mut c);
    rig.card.state().hung = Some("test".into());
    wait(|| matches!(status(&mut c).devices[0].state, CardState::Halted { .. }));
    let n = rig.card.received().len();
    let e = c.request(Req::Apply { device: None, op: Op::Mute { input: "mic1".into(), on: true } });
    assert!(matches!(e, Err(ClientError::Daemon(DaemonError::ReadOnly(_)))));
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(rig.card.received().len(), n, "nothing more is sent");
}

#[test]
fn untested_firmware_is_left_alone() {
    let rig = Rig::new("fw", SimCard::with_firmware(0x0110));
    let mut c = rig.client(Encoding::Binary);
    wait(|| status(&mut c).devices.len() == 1);
    assert!(matches!(status(&mut c).devices[0].state, CardState::ReadOnly { .. }));
    std::thread::sleep(Duration::from_millis(300));
    assert!(rig.card.received().is_empty());
}

#[test]
fn subscribers_get_status_and_panel_events() {
    let rig = Rig::new("sub", SimCard::new());
    let mut c = rig.client(Encoding::Binary);
    wait(|| status(&mut c).devices.len() == 1);
    first_run(&mut c);
    let mut w = rig.client(Encoding::Binary);
    w.request(Req::Subscribe { meters: true }).unwrap();
    rig.card.set_input_level(0, -20.0);
    rig.card.select_knob(crate::sim::KnobRole::Monitor);
    rig.card.turn_knob(10.0);
    let (mut meters, mut panel, mut level) = (false, false, false);
    let start = Instant::now();
    while !(meters && panel && level) && start.elapsed() < Duration::from_secs(5) {
        match w.next_event().unwrap() {
            Event::Meters { meters: m, .. } => meters |= (m.inputs[0] + 20.0).abs() < 0.1,
            Event::Panel { what, .. } => panel |= what == "speakers volume",
            Event::Status(s) => level |= s.devices.first().is_some_and(|d| d.desk.monitor.level_origin == Origin::Knob),
        }
    }
    assert!(meters && panel && level, "{meters} {panel} {level}");
}

#[test]
fn presets_load_save_and_mark_changes() {
    let rig = Rig::new("presets", SimCard::new());
    let mut c = rig.client(Encoding::Binary);
    wait(|| status(&mut c).devices.len() == 1);
    first_run(&mut c);
    c.request(Req::PresetLoad { device: None, name: "Everyday".into(), confirmed: false }).unwrap();
    wait(|| !phones_on_a(&rig.card));
    assert!(!status(&mut c).devices[0].preset_changed);
    c.request(Req::Apply { device: None, op: Op::Mute { input: "computer1".into(), on: true } }).unwrap();
    assert!(status(&mut c).devices[0].preset_changed);
    c.request(Req::PresetSave { device: None, name: "Quiet".into() }).unwrap();
    let Reply::Presets(list) = c.request(Req::Presets { device: None }).unwrap() else { panic!() };
    assert!(list.iter().any(|p| p.name == "Quiet" && !p.builtin));
    assert!(c.request(Req::PresetSave { device: None, name: "Call".into() }).is_err());
    let s = status(&mut c);
    assert_eq!(s.devices[0].preset.as_deref(), Some("Quiet"));
    assert!(!s.devices[0].preset_changed);
}

#[test]
fn another_client_protocol_is_refused() {
    let rig = Rig::new("proto", SimCard::new());
    let mut s = UnixStream::connect(rig.dir.join("sock")).unwrap();
    let hello = Hello { protocol: ipc::PROTOCOL + 1, version: "9".into(), encoding: Encoding::Json };
    ipc::write_frame(&mut s, &serde_json::to_vec(&hello).unwrap()).unwrap();
    let w: Welcome = serde_json::from_slice(&ipc::read_frame(&mut s).unwrap().unwrap()).unwrap();
    assert!(w.refused.is_some());
    assert!(ipc::read_frame(&mut s).unwrap().is_none(), "the daemon hangs up");
}

#[test]
fn accept_takes_the_kernels_masters_and_puts_main_back_to_0_db() {
    let rig = Rig::new("accept", SimCard::new());
    let mut c = rig.client(Encoding::Binary);
    wait(|| status(&mut c).devices.len() == 1);
    first_run(&mut c);
    wait(|| rig.card.state().bus_master[1] == 0 && rig.card.state().bus_master[3] == 0);
    // What `alsactl restore` would do: Main and Mix A masters at −20 dB.
    for cn in 1..=4 {
        rig.card.state().bus_master[cn] = -20 * 256;
    }
    c.request(Req::Accept { device: None }).unwrap();
    wait(|| rig.card.state().bus_master[1] == 0 && rig.card.state().bus_master[2] == 0);
    let d = status(&mut c).devices.remove(0);
    assert_eq!(d.desk.mixes[1].master, -20.0, "Mix A takes the kernel's value");
    assert_eq!(rig.card.state().bus_master[3], -20 * 256);
}

#[test]
fn reset_returns_to_the_first_run_and_presets_travel_as_toml() {
    let rig = Rig::new("reset", SimCard::new());
    let mut c = rig.client(Encoding::Binary);
    wait(|| status(&mut c).devices.len() == 1);
    first_run(&mut c);
    let first = status(&mut c).devices.remove(0).desk;
    c.request(Req::Apply { device: None, op: Op::RenameMix { mix: "a".into(), name: "Band".into() } }).unwrap();
    c.request(Req::Apply { device: None, op: Op::MonitorLevel { db: -33.0 } }).unwrap();
    c.request(Req::PresetSave { device: None, name: "Mine".into() }).unwrap();
    let Reply::Text(toml) = c.request(Req::PresetExport { device: None, name: "Mine".into() }).unwrap() else { panic!() };
    c.request(Req::Reset { device: None }).unwrap();
    let d = status(&mut c).devices.remove(0);
    assert_eq!(d.desk.mixes[1].name, first.mixes[1].name);
    assert_eq!(d.desk.monitor.level, -33.0, "volume stays");
    c.request(Req::PresetDelete { device: None, name: "Mine".into() }).unwrap();
    c.request(Req::PresetImport { device: None, toml: toml.clone() }).unwrap();
    let Reply::Presets(list) = c.request(Req::Presets { device: None }).unwrap() else { panic!() };
    assert!(list.iter().any(|p| p.name == "Mine" && !p.builtin));
    let bad = toml.replace("id14mk2", "id44mk2");
    assert!(c.request(Req::PresetImport { device: None, toml: bad }).is_err());
}

#[test]
fn undo_into_a_bypass_plays_no_louder_than_the_knob() {
    let rig = Rig::new("undo-bypass", SimCard::new());
    let mut c = rig.client(Encoding::Binary);
    wait(|| status(&mut c).devices.len() == 1);
    first_run(&mut c);
    let apply = |c: &mut Client, op| c.request(Req::Apply { device: None, op }).unwrap();
    apply(&mut c, Op::MonitorLevel { db: -10.0 });
    apply(&mut c, Op::OutputSource { output: "speakers".into(), source: OutSource::Mix("a".into()), confirmed: true });
    apply(&mut c, Op::OutputSource { output: "speakers".into(), source: OutSource::Mix("main".into()), confirmed: false });
    apply(&mut c, Op::MonitorLevel { db: -50.0 });
    c.request(Req::Undo { device: None }).unwrap();
    let d = status(&mut c).devices.remove(0).desk;
    assert_eq!(d.output("speakers").unwrap().source, OutSource::Mix("a".into()));
    assert!(d.mixes[1].master <= -50.0, "master A {}", d.mixes[1].master);
}

#[test]
fn a_headphone_level_after_a_knob_turn_is_sent_even_if_the_model_had_it() {
    let rig = Rig::new("phones-again", SimCard::new());
    let mut c = rig.client(Encoding::Binary);
    wait(|| status(&mut c).devices.len() == 1);
    first_run(&mut c);
    let raw = |card: &SimCard| f32::from(card.state().out_vol[4]) / 256.0;
    c.request(Req::Apply { device: None, op: Op::PhonesLevel { db: -20.0 } }).unwrap();
    wait(|| (raw(&rig.card) + 20.0).abs() < 0.1);
    // A turn right after our own write folds into its flag (protocol §11).
    std::thread::sleep(crate::device::OWN_WINDOW);
    rig.card.select_knob(crate::sim::KnobRole::Phones);
    rig.card.turn_knob(-30.0);
    wait(|| status(&mut c).devices[0].desk.monitor.phones_origin != crate::desk::Origin::App);
    c.request(Req::Apply { device: None, op: Op::PhonesLevel { db: -20.0 } }).unwrap();
    wait(|| (raw(&rig.card) + 20.0).abs() < 0.1);
}

/// An index with 1.1.2 (tested) and 1.1.3 (not), and their files.
fn firmware_index(dir: &std::path::Path) -> Option<String> {
    use crate::firmware::container::{sample_container, sample_payload};
    use md5::Digest;
    let mut rel = Vec::new();
    for (v, n) in [("1.1.3", 3u8), ("1.1.2", 2u8)] {
        let file = sample_container((0x2708, 0x0008), (1, 1, n), &sample_payload((1, 1, n), 3000 + usize::from(n)));
        let path = dir.join(format!("fw-{v}.img"));
        std::fs::write(&path, &file).unwrap();
        let md5: String = md5::Md5::digest(&file).iter().map(|b| format!("{b:02x}")).collect();
        rel.push((v, 0x0110 + u16::from(n), path.display().to_string(), md5));
    }
    let rel: Vec<(&str, u16, &str, &str)> = rel.iter().map(|(v, b, p, m)| (*v, *b, p.as_str(), m.as_str())).collect();
    let index = dir.join("products.json");
    std::fs::write(&index, crate::firmware::index::sample_index("id14-mkii", &rel)).unwrap();
    Some(index.display().to_string())
}

fn job_done(c: &mut Client) -> Option<Result<String, String>> {
    status(c).firmware.and_then(|j| j.outcome)
}

fn wait_long(mut f: impl FnMut() -> bool) {
    let start = Instant::now();
    while !f() {
        assert!(start.elapsed() < Duration::from_secs(20), "timed out");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn firmware_is_offered_installed_and_reverted() {
    let rig = Rig::with_index("firmware", SimCard::with_firmware(0x0110), firmware_index);
    let mut c = rig.client(Encoding::Binary);
    wait(|| !status(&mut c).devices.is_empty());
    let Reply::Firmware(f) = c.request(Req::FirmwareCheck { device: None }).unwrap() else { panic!() };
    assert_eq!(f.update.as_ref().map(|u| u.version.as_str()), Some("1.1.2"));
    assert_eq!(f.untested.as_ref().map(|u| u.version.as_str()), Some("1.1.3"));
    // A version audient-desk has not tested needs the user's yes.
    let untested = c.request(Req::FirmwareUpdate { device: None, version: Some("1.1.3".into()), file: None, untested: false });
    assert!(matches!(untested, Err(ClientError::Daemon(DaemonError::UntestedFirmware(v))) if v == "1.1.3"));

    c.request(Req::FirmwareUpdate { device: None, version: None, file: None, untested: false }).unwrap();
    wait_long(|| job_done(&mut c).is_some());
    assert_eq!(job_done(&mut c), Some(Ok("1.1.2".into())));
    wait_long(|| status(&mut c).devices.first().is_some_and(|d| d.firmware == "1.1.2"));
    let d = status(&mut c).devices.remove(0);
    assert_eq!(d.state, CardState::Ok, "the driver took the card back and nothing hung");
    assert!(d.firmware_update.update.is_none());
    assert!(rig.card.state().hung.is_none());

    c.request(Req::FirmwareDismiss).unwrap();
    c.request(Req::FirmwareRevert { device: None }).unwrap();
    wait_long(|| job_done(&mut c).is_some());
    assert_eq!(job_done(&mut c), Some(Ok("1.0.0".into())));
}

#[test]
fn a_file_for_another_device_is_refused_before_the_card_is_touched() {
    let rig = Rig::new("firmware-file", SimCard::with_firmware(0x0112));
    let mut c = rig.client(Encoding::Binary);
    wait(|| !status(&mut c).devices.is_empty());
    let path = rig.dir.join("other.img");
    let payload = crate::firmware::container::sample_payload((1, 0, 0), 500);
    std::fs::write(&path, crate::firmware::container::sample_container((0x2708, 0x0009), (1, 0, 0), &payload)).unwrap();
    let sent = rig.card.state().received.len();
    let r = c.request(Req::FirmwareUpdate { device: None, version: None, file: Some(path.display().to_string()), untested: true });
    assert!(matches!(r, Err(ClientError::Daemon(DaemonError::Other(e))) if e.contains("another device")));
    assert!(status(&mut c).firmware.is_none());
    assert!(rig.card.state().received[sent..].iter().all(|s| s.request_type != 0x21 || s.request < 0xf0));
}

#[test]
fn a_card_left_in_update_mode_is_reported_and_restarted() {
    let card = SimCard::with_firmware(0x0112);
    crate::firmware::dfu::DfuLink::new(Box::new(card.transport()), 4).send(crate::firmware::dfu::Op::Enter).unwrap();
    let rig = Rig::new("firmware-dfu", card);
    let mut c = rig.client(Encoding::Binary);
    wait(|| status(&mut c).problems.iter().any(|p| matches!(p, Problem::UpdateMode { .. })));
    assert!(status(&mut c).devices.is_empty());
    c.request(Req::FirmwareRestart { device: None }).unwrap();
    wait_long(|| job_done(&mut c).is_some());
    assert_eq!(job_done(&mut c), Some(Ok("1.1.2".into())));
    wait_long(|| !status(&mut c).devices.is_empty());
}

#[test]
fn a_card_that_hangs_in_an_update_gets_nothing_more_until_replugged() {
    let card = SimCard::with_firmware(0x0112);
    let rig = Rig::with_index("firmware-hang", card, firmware_index);
    let mut c = rig.client(Encoding::Binary);
    wait(|| !status(&mut c).devices.is_empty());
    c.request(Req::FirmwareCheck { device: None }).unwrap();
    rig.card.state().hang_in_dfu = true;
    c.request(Req::FirmwareRevert { device: None }).unwrap();
    wait_long(|| job_done(&mut c).is_some());
    let job = status(&mut c).firmware.unwrap();
    assert!(job.hung, "{job:?}");
    let sent = rig.card.state().received.len();
    // Closing the result forgets nothing.
    c.request(Req::FirmwareDismiss).unwrap();
    let s = status(&mut c);
    assert!(s.problems.iter().any(|p| matches!(p, Problem::Stopped { .. })), "{:?}", s.problems);
    assert!(c.request(Req::FirmwareRestart { device: None }).is_err());
    assert!(c.request(Req::FirmwareRevert { device: None }).is_err());
    c.request(Req::Rescan).unwrap();
    assert_eq!(rig.card.state().received.len(), sent, "not one more request");
}

#[test]
fn two_cards_are_told_apart() {
    let a = SimCard::new();
    let b = SimCard::new().on_bus(3);
    let bus = SimBus::with(a.clone());
    bus.cards.lock().unwrap().push(b.clone());
    let dir = std::env::temp_dir().join(format!("audient-desk-daemon-{}-two", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let cfg = Config { socket: dir.join("sock"), store: Store::new(dir.join("config")), neighbours: false, firmware_index: None };
    let h = spawn(cfg, Box::new(bus)).unwrap();
    let mut c = Client::connect(&dir.join("sock"), Encoding::Binary).unwrap();
    wait(|| status(&mut c).devices.len() == 2);
    let ids: Vec<String> = status(&mut c).devices.iter().map(|d| d.id.clone()).collect();
    assert_ne!(ids[0], ids[1], "two state files");
    assert!(matches!(c.request(Req::Undo { device: None }), Err(ClientError::Daemon(DaemonError::Ambiguous))));
    let p = profile::by_model("id14mk2").unwrap();
    let conn = Connected { speakers: true, second_speakers: false, headphones: true, mics: vec![] };
    let desk = firstrun::desk(&p, &conn, HearSelf::OwnMix);
    for id in &ids {
        c.request(Req::FirstRun { device: Some(id.clone()), desk: desk.clone() }).unwrap();
    }
    let second = ids.iter().find(|id| id.starts_with("port-")).cloned().unwrap_or_else(|| ids[1].clone());
    c.request(Req::Apply { device: Some(second.clone()), op: Op::Mute { input: "mic2".into(), on: true } }).unwrap();
    let s = status(&mut c);
    let muted: Vec<bool> = s.devices.iter().map(|d| d.desk.inputs[1].mute).collect();
    assert_eq!(muted.iter().filter(|m| **m).count(), 1, "only the named card: {muted:?}");
    assert!(s.devices.iter().find(|d| d.id == second).unwrap().desk.inputs[1].mute);
    drop(c);
    h.stop().unwrap();
    // Only the second card at the next start: it keeps its own state and
    // does not take the first card's, which belongs to another port.
    let cfg = Config { socket: dir.join("sock"), store: Store::new(dir.join("config")), neighbours: false, firmware_index: None };
    let h = spawn(cfg, Box::new(SimBus::with(b.clone()))).unwrap();
    let mut c = Client::connect(&dir.join("sock"), Encoding::Binary).unwrap();
    wait(|| status(&mut c).devices.len() == 1);
    let d = status(&mut c).devices.remove(0);
    assert_eq!(d.id, second);
    assert!(d.first_run_done && d.desk.inputs[1].mute);
    h.stop().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn reset_and_a_second_first_run_leave_mute_speakers_on() {
    let rig = Rig::new("reset-cut", SimCard::new());
    let mut c = rig.client(Encoding::Binary);
    wait(|| !status(&mut c).devices.is_empty());
    first_run(&mut c);
    c.request(Req::Apply { device: None, op: Op::Cut { on: true } }).unwrap();
    c.request(Req::Apply { device: None, op: Op::Dim { on: true } }).unwrap();
    c.request(Req::Reset { device: None }).unwrap();
    let m = status(&mut c).devices[0].desk.monitor.clone();
    assert!(m.cut && m.dim, "Reset keeps the monitor section");
    first_run(&mut c);
    let d = status(&mut c).devices.remove(0);
    assert!(d.desk.monitor.cut, "a second first run keeps it too");
    assert_eq!(d.undo.as_deref(), Some("First run"), "and can be undone");
}

#[test]
fn the_first_run_keeps_mute_speakers_pressed_on_the_panel() {
    let rig = Rig::new("first-run-cut", SimCard::new());
    let mut c = rig.client(Encoding::Binary);
    wait(|| !status(&mut c).devices.is_empty());
    rig.card.select_knob(crate::sim::KnobRole::Monitor);
    rig.card.press_knob();
    wait(|| status(&mut c).devices[0].desk.monitor.cut);
    first_run(&mut c);
    assert!(status(&mut c).devices[0].desk.monitor.cut);
    wait(|| rig.card.state().received.len() > 50);
    std::thread::sleep(Duration::from_millis(300));
    assert!(rig.card.state().monitor_flag(0x04), "the card stays muted");
}

#[test]
fn the_first_run_keeps_mute_speakers_whose_flag_was_spent() {
    // Muted by another program or before the daemon started: no flag.
    let card = SimCard::new();
    card.state().monitor[2] = 1;
    let rig = Rig::new("first-run-spent", card);
    let mut c = rig.client(Encoding::Binary);
    wait(|| status(&mut c).devices.first().is_some_and(|d| d.desk.monitor.cut));
    first_run(&mut c);
    wait(|| rig.card.state().received.len() > 50);
    std::thread::sleep(Duration::from_millis(300));
    assert!(rig.card.state().monitor_flag(0x04), "the card stays muted");
}
