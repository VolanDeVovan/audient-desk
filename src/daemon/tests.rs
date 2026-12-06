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
        // Only a bound for a hang: a test that passes waits as long as it
        // must. 5 s ran out in a Nix build beside a system build, where the
        // slowest wait takes half of that on an idle machine.
        assert!(start.elapsed() < Duration::from_secs(30), "timed out");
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
    first_run_desk(c, None, desk);
}

/// A first run as the window sends it, again while the daemon still reads
/// the panel registers of a card that has just appeared.
fn first_run_desk(c: &mut Client, device: Option<String>, desk: crate::desk::Desk) {
    let start = Instant::now();
    loop {
        match c.request(Req::FirstRun { device: device.clone(), desk: desk.clone() }) {
            Ok(_) => return,
            Err(e) if start.elapsed() < Duration::from_secs(3) && e.to_string().contains("still being read") => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(e) => panic!("first run: {e}"),
        }
    }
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
fn stopping_waits_for_the_write_that_is_under_way() {
    let mut rig = Rig::new("stop-mid-write", SimCard::new());
    let mut c = rig.client(Encoding::Binary);
    wait(|| status(&mut c).devices.len() == 1);
    first_run(&mut c);
    // The full write starts with Mute speakers on and every master down:
    // cut there, the next start would keep the mute.
    rig.handle.take().unwrap().stop().unwrap();
    assert!(phones_on_a(&rig.card) && mic1_in_a(&rig.card), "the whole batch is on the card");
    assert!(!rig.card.state().m.cut, "the last register of the batch");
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
    assert!(!phones_on_a(&rig.card));
    wait(|| phones_on_a(&rig.card) && mic1_in_a(&rig.card));
    // The rewrite leaves both volumes where the power-on put them.
    let volume = |r: &crate::protocol::Setup| {
        let (unit, cs) = ((r.index >> 8) as u8, (r.value >> 8) as u8);
        r.request_type == 0x21 && ((unit == 0x36 && cs == 0x12) || (unit == 0x0a && cs == 2))
    };
    assert!(!rig.card.received().iter().any(volume), "a volume was written after the power loss");
    let m = status(&mut c).devices.remove(0).desk.monitor;
    assert_eq!(m.phones, crate::desk::OFF_DB);
}

#[test]
fn talk_and_difference_are_read_on_connect_and_off_after_a_power_loss() {
    let rig = Rig::new("momentary", SimCard::new());
    let mut c = rig.client(Encoding::Binary);
    wait(|| status(&mut c).devices.len() == 1);
    first_run(&mut c);
    wait(|| phones_on_a(&rig.card));
    std::thread::sleep(Duration::from_millis(300));
    rig.card.unplug();
    wait(|| status(&mut c).devices.is_empty());
    // Another program turned Talk and polarity on meanwhile.
    rig.card.state().put(crate::sim::mon_key(0x07), 1);
    rig.card.state().put(crate::sim::mon_key(0x03), 1);
    rig.card.settle();
    rig.card.plug();
    wait(|| {
        let m = status(&mut c).devices.first().map(|d| d.desk.monitor.clone());
        m.is_some_and(|m| m.talkback && m.listen == crate::desk::Listen::Difference && !m.dim)
    });
    std::thread::sleep(Duration::from_millis(300));
    rig.card.lose_power_keep_address();
    wait(|| phones_on_a(&rig.card));
    wait(|| {
        let m = status(&mut c).devices.remove(0).desk.monitor;
        !m.talkback && m.listen == crate::desk::Listen::Stereo
    });
    assert!(!rig.card.state().monitor_flag(7) && !rig.card.state().monitor_flag(3));
}

#[test]
fn the_preferred_clock_follows_the_optical_input() {
    use crate::desk::{Clock, Optical};
    use crate::ipc::ClockMessage;
    use crate::sim::{CLOCK_SELECT, OpticalSignal};
    let rig = Rig::new("clock", SimCard::new());
    let mut c = rig.client(Encoding::Binary);
    wait(|| status(&mut c).devices.len() == 1);
    first_run(&mut c);
    let sel = |card: &SimCard| card.state().stored(CLOCK_SELECT);
    let msg = |c: &mut Client| status(c).devices.remove(0).clock.and_then(|k| k.message);
    let apply = |c: &mut Client, op: Op| c.request(Req::Apply { device: None, op }).unwrap();
    // Optical preferred, no input: Internal stays, and the message says why.
    apply(&mut c, Op::PreferredClock { clock: Clock::Optical });
    wait(|| msg(&mut c) == Some(ClockMessage::Invalid));
    assert_eq!(sel(&rig.card), 1);
    // A valid input at the interface's rate: Optical.
    rig.card.set_optical_signal(Some(OpticalSignal { format: 0, rate: 44100 }));
    wait(|| sel(&rig.card) == 2 && msg(&mut c).is_none());
    assert_eq!(status(&mut c).devices[0].clock.as_ref().unwrap().in_use, Clock::Optical);
    // The input goes: Internal at once.
    rig.card.set_optical_signal(None);
    wait(|| sel(&rig.card) == 1 && msg(&mut c) == Some(ClockMessage::Invalid));
    // Back at another rate: Internal, with the rates in the message.
    rig.card.set_optical_signal(Some(OpticalSignal { format: 0, rate: 48000 }));
    wait(|| msg(&mut c) == Some(ClockMessage::Mismatch { optical: 48000, interface: 44100 }));
    assert_eq!(sel(&rig.card), 1);
    // At the right rate again: back to Optical by itself.
    rig.card.set_optical_signal(Some(OpticalSignal { format: 0, rate: 44100 }));
    wait(|| sel(&rig.card) == 2);
    // The optical mode is written with the selector on Internal; the S/PDIF
    // mode cannot decode the ADAT signal, so Internal stays.
    apply(&mut c, Op::OpticalMode { mode: Optical::Spdif });
    wait(|| rig.card.state().stored(crate::sim::OPTICAL_MODE) == 1 && sel(&rig.card) == 1);
    std::thread::sleep(Duration::from_millis(300));
    let log = rig.card.received();
    let reg = |r: &crate::protocol::Setup| ((r.index >> 8) as u8, (r.value >> 8) as u8);
    let mode_at = log.iter().rposition(|r| r.request_type == 0x21 && reg(r) == (0x01, 0)).unwrap();
    let sel_at = log.iter().rposition(|r| r.request_type == 0x21 && reg(r) == (0x28, 1)).unwrap();
    assert!(sel_at < mode_at, "the selector goes to Internal before the mode, and stays there");
    // Preference Internal: Internal, no message; a write of Optical from
    // outside while it is not wanted is undone.
    apply(&mut c, Op::OpticalMode { mode: Optical::Adat });
    apply(&mut c, Op::PreferredClock { clock: Clock::Internal });
    wait(|| msg(&mut c).is_none());
    rig.card.state().put(CLOCK_SELECT, 2);
    wait(|| sel(&rig.card) == 1);
}

#[test]
fn the_function_key_on_talk_and_difference_is_read_whole() {
    use crate::desk::{FKey, Listen};
    let rig = Rig::new("fkey-pairs", SimCard::new());
    let mut c = rig.client(Encoding::Binary);
    wait(|| status(&mut c).devices.len() == 1);
    first_run(&mut c);
    let mon = |c: &mut Client| status(c).devices.remove(0).desk.monitor;
    // Well inside the 5 s re-read: the flags alone must give the truth.
    let soon = Duration::from_millis(600);
    c.request(Req::Apply { device: None, op: Op::FunctionKey { key: 0, mode: FKey::Talkback } }).unwrap();
    wait(|| rig.card.state().stored(crate::sim::FKEY_MODE) == 7);
    std::thread::sleep(Duration::from_millis(300));
    rig.card.press_fkey();
    std::thread::sleep(soon);
    let m = mon(&mut c);
    assert!(m.talkback && !m.dim, "Talk on, Quieter as the user left it");
    rig.card.press_fkey();
    std::thread::sleep(soon);
    let m = mon(&mut c);
    assert!(!m.talkback && !m.dim);
    c.request(Req::Apply { device: None, op: Op::FunctionKey { key: 0, mode: FKey::Difference } }).unwrap();
    wait(|| rig.card.state().stored(crate::sim::FKEY_MODE) == 3);
    std::thread::sleep(Duration::from_millis(300));
    rig.card.press_fkey();
    std::thread::sleep(soon);
    assert_eq!(mon(&mut c).listen, Listen::Difference);
    rig.card.press_fkey();
    std::thread::sleep(soon);
    assert_eq!(mon(&mut c).listen, Listen::Stereo);
}

#[test]
fn a_full_write_keeps_a_running_optical_clock() {
    use crate::desk::Clock;
    use crate::sim::{CLOCK_SELECT, OpticalSignal};
    let rig = Rig::new("clock-full", SimCard::new());
    rig.card.set_optical_signal(Some(OpticalSignal { format: 0, rate: 44100 }));
    let mut c = rig.client(Encoding::Binary);
    wait(|| status(&mut c).devices.len() == 1);
    first_run(&mut c);
    c.request(Req::Apply { device: None, op: Op::PreferredClock { clock: Clock::Optical } }).unwrap();
    wait(|| rig.card.state().stored(CLOCK_SELECT) == 2);
    let n = rig.card.received().len();
    c.request(Req::Restore { device: None }).unwrap();
    wait(|| rig.card.received().len() > n + 20);
    std::thread::sleep(Duration::from_millis(300));
    // The optical mode is written again unchanged: the selector stays.
    let reg = |r: &crate::protocol::Setup| ((r.index >> 8) as u8, (r.value >> 8) as u8);
    assert!(!rig.card.received()[n..].iter().any(|r| r.request_type == 0x21 && reg(r) == (0x28, 1)));
    assert_eq!(rig.card.state().stored(CLOCK_SELECT), 2);
}

#[test]
fn a_digital_talkback_source_the_mode_takes_away_goes_to_none() {
    let rig = Rig::new("talkback-drop", SimCard::new());
    let mut c = rig.client(Encoding::Binary);
    wait(|| status(&mut c).devices.len() == 1);
    first_run(&mut c);
    let apply = |c: &mut Client, op: Op| c.request(Req::Apply { device: None, op }).unwrap();
    apply(&mut c, Op::TalkbackSource { input: Some("digi5".into()) });
    apply(&mut c, Op::OpticalMode { mode: crate::desk::Optical::Spdif });
    wait(|| {
        let d = status(&mut c).devices.remove(0);
        d.desk.monitor.talkback_source.is_none() && d.talkback_dropped.as_deref() == Some("digi5")
    });
    wait(|| rig.card.state().m.talkback_source == 0xff);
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
fn a_mute_set_while_another_program_had_the_card_is_kept() {
    let rig = Rig::new("handover", SimCard::new());
    let mut c = rig.client(Encoding::Binary);
    wait(|| status(&mut c).devices.len() == 1);
    first_run(&mut c);
    // The first run's write is out to its last request, the mute restore.
    wait(|| phones_on_a(&rig.card) && !rig.card.state().monitor_flag(4));
    std::thread::sleep(Duration::from_millis(100));
    rig.card.unplug();
    wait(|| status(&mut c).devices.is_empty());
    // Pressed while another program had the card; that program took the
    // flags, so only a read shows the presses.
    rig.card.select_knob(crate::sim::KnobRole::Monitor);
    rig.card.press_knob();
    rig.card.select_knob(crate::sim::KnobRole::Phones);
    rig.card.press_knob();
    rig.card.settle();
    rig.card.state().received.clear();
    rig.card.plug();
    wait(|| status(&mut c).devices.len() == 1);
    wait(|| {
        let m = status(&mut c).devices.remove(0).desk.monitor;
        m.cut && m.phones_mute
    });
    std::thread::sleep(Duration::from_millis(300));
    let st = rig.card.state();
    assert!(st.monitor_flag(4) && st.stored((1, 4, 1)) != 0, "the card stays muted after the state is written again");
    // The state is written only after the panel is read: never unmuted
    // in between.
    let log = &st.received;
    let reg = |r: &crate::protocol::Setup| ((r.index >> 8) as u8, (r.value >> 8) as u8);
    // One full write with the mutes kept: Mute speakers set on and back on,
    // the headphone mute once; not lifted and set again after.
    let sets = |u, c| log.iter().filter(|r| r.request_type == 0x21 && reg(r) == (u, c)).count();
    assert_eq!((sets(0x36, 4), sets(0x0a, 1)), (2, 1));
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
    c.request(Req::PresetLoad { device: None, name: "Everyday".into(), confirmed: false, unmute: None }).unwrap();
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
    // Mix A's channels apart: the quieter one is taken for both.
    rig.card.state().bus_master[3] = -30 * 256;
    c.request(Req::Accept { device: None }).unwrap();
    wait(|| rig.card.state().bus_master[1] == 0 && rig.card.state().bus_master[2] == 0);
    let d = status(&mut c).devices.remove(0);
    assert_eq!(d.desk.mixes[1].master, -30.0, "Mix A takes the kernel's quieter channel");
    wait(|| rig.card.state().bus_master[4] == -30 * 256);
    assert_eq!(rig.card.state().bus_master[3], -30 * 256);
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
    // The name is saved as it is checked: without the spaces around it.
    let spaced = toml.replace("name = \"Mine\"", "name = \" Other \"");
    assert_ne!(spaced, toml);
    c.request(Req::PresetImport { device: None, toml: spaced }).unwrap();
    let Reply::Presets(list) = c.request(Req::Presets { device: None }).unwrap() else { panic!() };
    assert!(list.iter().any(|p| p.name == "Other"));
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
    let raw = |card: &SimCard| f32::from(card.state().stored((1, 4, 0)) as i16) / 256.0;
    c.request(Req::Apply { device: None, op: Op::PhonesLevel { db: -20.0 } }).unwrap();
    wait(|| (raw(&rig.card) + 20.0).abs() < 0.1);
    // A turn right after our own write folds into its flag (protocol §11).
    std::thread::sleep(crate::device::SETTLE * 2);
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
fn a_download_that_fails_leaves_the_card_with_the_mixer() {
    let rig = Rig::with_index("firmware-download", SimCard::with_firmware(0x0112), |dir| {
        let index = firmware_index(dir);
        // The file changes after the index took its checksum.
        std::fs::write(dir.join("fw-1.1.2.img"), b"cut short").unwrap();
        index
    });
    let mut c = rig.client(Encoding::Binary);
    wait(|| !status(&mut c).devices.is_empty());
    first_run(&mut c);
    wait(|| phones_on_a(&rig.card));
    c.request(Req::FirmwareCheck { device: None }).unwrap();
    let sets = |card: &SimCard| card.received().iter().filter(|s| s.request_type == 0x21).count();
    // The first run's write is out when no more of it arrives.
    let mut before = sets(&rig.card);
    wait(|| {
        std::thread::sleep(Duration::from_millis(200));
        std::mem::replace(&mut before, sets(&rig.card)) == before
    });
    c.request(Req::FirmwareUpdate { device: None, version: Some("1.1.2".into()), file: None, untested: false }).unwrap();
    wait_long(|| job_done(&mut c).is_some());
    assert!(matches!(job_done(&mut c), Some(Err(e)) if e.contains("damaged")));
    let s = status(&mut c);
    assert_eq!(s.devices.len(), 1, "the card was never closed");
    std::thread::sleep(SCAN + Duration::from_millis(200));
    assert_eq!(sets(&rig.card), before, "no update request and no full write after a reopen");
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
        first_run_desk(&mut c, Some(id.clone()), desk.clone());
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
    card.state().put(crate::sim::mon_key(4), 1);
    card.settle();
    let rig = Rig::new("first-run-spent", card);
    let mut c = rig.client(Encoding::Binary);
    wait(|| status(&mut c).devices.first().is_some_and(|d| d.desk.monitor.cut));
    first_run(&mut c);
    wait(|| rig.card.state().received.len() > 50);
    std::thread::sleep(Duration::from_millis(300));
    assert!(rig.card.state().monitor_flag(0x04), "the card stays muted");
}

/// A hub driven by the test, its worker replaced by a channel the test
/// reads, so that reports come in exactly the order a case needs.
struct Bench {
    hub: Hub,
    inst: String,
    cmds: Receiver<Cmd>,
    dir: PathBuf,
    level: f32,
}

const CUT: Flag = Flag { unit: 0x36, cs: 4, index: 0 };

impl Bench {
    fn new(name: &str) -> Bench {
        let dir = std::env::temp_dir().join(format!("audient-desk-bench-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = Config { socket: dir.join("sock"), store: Store::new(dir.join("config")), neighbours: false, firmware_index: None };
        let (tx, rx) = channel();
        let mut hub = Hub::new(cfg, Box::new(SimBus::with(SimCard::new())), tx);
        hub.scan();
        let inst = hub.sessions.keys().next().unwrap().clone();
        // The worker's connect read is not awaited here.
        hub.sessions.get_mut(&inst).unwrap().panel_read_pending = false;
        let p = profile::by_model("id14mk2").unwrap();
        let conn = Connected { speakers: true, second_speakers: false, headphones: true, mics: vec![] };
        hub.handle(0, Req::FirstRun { device: None, desk: firstrun::desk(&p, &conn, HearSelf::OwnMix) }).unwrap();
        let s = hub.sessions.get_mut(&inst).unwrap();
        let _ = s.cmd.take().unwrap().send(Cmd::Stop);
        s.worker.take().unwrap().join().unwrap();
        s.writes_pending = 0;
        s.inflight.clear();
        let (ctx, cmds) = channel();
        s.cmd = Some(ctx);
        drop(rx);
        Bench { hub, inst, cmds, dir, level: -10.0 }
    }

    fn report(&mut self, r: Report) {
        let inst = self.inst.clone();
        self.hub.report(&inst, r);
    }

    fn sent(&self) -> Vec<Cmd> {
        self.cmds.try_iter().collect()
    }

    fn cut(&self) -> bool {
        self.hub.sessions[&self.inst].file.desk.monitor.cut
    }

    fn drag(&mut self) {
        self.level -= 1.0;
        let op = Op::MonitorLevel { db: self.level };
        self.hub.handle(0, Req::Apply { device: None, op }).unwrap();
        assert!(self.sent().iter().any(|c| matches!(c, Cmd::Write(_))));
    }

    fn wrote(&mut self) {
        self.report(Report::Wrote { sent: 1, refused: vec![] });
    }
}

impl Drop for Bench {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn panel_reread(cmds: &[Cmd]) -> Option<Vec<Flag>> {
    cmds.iter().find_map(|c| match c {
        Cmd::ReadPanel { flags: Some(f), .. } => Some(f.clone()),
        _ => None,
    })
}

#[test]
fn a_panel_press_behind_a_write_is_read_again() {
    // Second speakers: a press that is neither quieter nor louder, so it
    // waits for its re-read (Mute speakers is written at once instead).
    const ALT: Flag = Flag { unit: 0x36, cs: 0x0c, index: 0 };
    let alt = |b: &Bench| b.hub.sessions[&b.inst].file.desk.monitor.alt;
    let mut b = Bench::new("press-behind");
    b.drag();
    // The worker reads the flag's register, then reports the flag.
    b.report(Report::Read { readings: vec![Reading::Alt(true)], flags: vec![ALT] });
    b.report(Report::Panel(ALT));
    b.wrote();
    assert_eq!(panel_reread(&b.sent()), Some(vec![ALT]));
    // That reading comes in behind the next write too: asked once more.
    b.drag();
    b.report(Report::Read { readings: vec![Reading::Alt(true)], flags: vec![ALT] });
    b.wrote();
    assert_eq!(panel_reread(&b.sent()), Some(vec![ALT]));
    b.report(Report::Read { readings: vec![Reading::Alt(true)], flags: vec![ALT] });
    assert!(alt(&b));
}

#[test]
fn a_periodic_reading_behind_a_write_reads_no_panel_register() {
    let mut b = Bench::new("periodic-behind");
    b.report(Report::Read { readings: vec![Reading::Cut(true)], flags: vec![CUT] });
    b.report(Report::Panel(CUT));
    assert!(b.cut());
    b.hub.handle(0, Req::Apply { device: None, op: Op::Cut { on: false } }).unwrap();
    b.report(Report::Read { readings: vec![Reading::MonitorLevel(-30.0)], flags: vec![] });
    b.wrote();
    let sent = b.sent();
    assert!(panel_reread(&sent).is_none(), "{sent:?}");
    assert!(sent.iter().any(|c| matches!(c, Cmd::Reread)));
}

#[test]
fn a_flag_whose_register_we_wrote_since_is_not_read_again() {
    let mut b = Bench::new("written-since");
    b.drag();
    b.report(Report::Read { readings: vec![Reading::Cut(true)], flags: vec![CUT] });
    b.report(Report::Panel(CUT));
    // Mute speakers from the window: that write runs after the reading
    // above, so the card holds it and the model knows it.
    b.hub.handle(0, Req::Apply { device: None, op: Op::Cut { on: true } }).unwrap();
    b.wrote();
    b.wrote();
    let sent = b.sent();
    assert!(panel_reread(&sent).is_none(), "{sent:?}");
}

#[test]
fn a_press_read_on_the_power_on_pattern_survives_the_rewrite() {
    let mut b = Bench::new("press-power");
    assert!(!b.cut());
    // The worker's order: the periodic check finds the pattern first and
    // the hub queues the rewrite; the panel re-read comes after it.
    b.report(Report::PowerLoss(true));
    assert!(b.sent().iter().any(|c| matches!(c, Cmd::Write(_))));
    b.report(Report::PowerLossRead { readings: vec![Reading::Cut(true), Reading::Dim(false)], flags: vec![CUT] });
    assert!(b.cut(), "the press is taken");
    assert!(
        b.sent().iter().any(|c| matches!(c, Cmd::Write(w) if w.iter().any(|r| r.unit == 0x36 && r.cs == 4 && r.data == [1]))),
        "and written after the rewrite"
    );
}

#[test]
fn mute_speakers_seen_on_behind_a_write_is_written_at_once() {
    let mut b = Bench::new("quieter-wins");
    b.drag();
    b.report(Report::Read { readings: vec![Reading::Cut(true)], flags: vec![CUT] });
    assert!(b.cut());
    assert!(b.sent().iter().any(|c| matches!(c, Cmd::Write(w) if w.iter().any(|r| r.unit == 0x36 && r.cs == 4 && r.data == [1]))));
}

#[test]
fn a_refused_write_does_not_answer_a_flag() {
    let mut b = Bench::new("refused");
    const TALKBACK: Flag = Flag { unit: 0x36, cs: 7, index: 0 };
    b.drag();
    b.report(Report::Read { readings: vec![Reading::Talkback(true)], flags: vec![TALKBACK] });
    // The full write lists talkback; the worker refuses the unverified code.
    b.hub.handle(0, Req::Restore { device: None }).unwrap();
    let full = b.sent().into_iter().find_map(|c| match c {
        Cmd::Write(w) => Some(w),
        _ => None,
    });
    let talkback =
        full.unwrap().into_iter().filter(|r| r.unit == 0x36 && r.cs == 7).map(|r| (r, crate::profile::Refusal::NotVerified)).collect();
    b.wrote();
    b.report(Report::Wrote { sent: 1, refused: talkback });
    assert_eq!(panel_reread(&b.sent()), Some(vec![TALKBACK]));
}

#[test]
fn a_first_run_waits_for_the_panel_read_at_connect() {
    let dir = std::env::temp_dir().join(format!("audient-desk-bench-{}-early", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let cfg = Config { socket: dir.join("sock"), store: Store::new(dir.join("config")), neighbours: false, firmware_index: None };
    let (tx, _rx) = channel();
    let mut hub = Hub::new(cfg, Box::new(SimBus::with(SimCard::new())), tx);
    hub.scan();
    let p = profile::by_model("id14mk2").unwrap();
    let conn = Connected { speakers: true, second_speakers: false, headphones: true, mics: vec![] };
    let r = hub.handle(0, Req::FirstRun { device: None, desk: firstrun::desk(&p, &conn, HearSelf::OwnMix) });
    assert!(r.is_err(), "{r:?}");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_headphone_mute_press_behind_a_write_is_kept() {
    const PHONES_MUTE: Flag = Flag { unit: 0x0a, cs: 1, index: 4 };
    let mut b = Bench::new("phones-mute");
    b.drag();
    b.report(Report::Read { readings: vec![Reading::PhonesMute(true)], flags: vec![PHONES_MUTE] });
    assert!(b.hub.sessions[&b.inst].file.desk.monitor.phones_mute);
    // A periodic reading does not: it would undo an unmute in the window.
    b.hub.handle(0, Req::Apply { device: None, op: Op::PhonesMute { on: false } }).unwrap();
    b.report(Report::Read { readings: vec![Reading::PhonesMute(true)], flags: vec![] });
    assert!(!b.hub.sessions[&b.inst].file.desk.monitor.phones_mute);
}

#[test]
fn a_pattern_the_kernels_mixer_made_is_an_ordinary_reading() {
    const ALT: Flag = Flag { unit: 0x36, cs: 0x0c, index: 0 };
    let mut b = Bench::new("pattern-outside");
    b.hub.sessions.get_mut(&b.inst).unwrap().changed_outside = Some("Monitor Mix Playback Volume".into());
    b.report(Report::PowerLossRead { readings: vec![Reading::Alt(true)], flags: vec![ALT] });
    assert!(b.hub.sessions[&b.inst].file.desk.monitor.alt, "Second speakers from the panel are taken");
    assert!(!b.sent().iter().any(|c| matches!(c, Cmd::Write(_))), "and nothing is rewritten");
}

#[test]
fn before_the_deferred_full_write_nothing_is_taken_or_dropped() {
    let mut b = Bench::new("deferred");
    let s = b.hub.sessions.get_mut(&b.inst).unwrap();
    s.write_when_ready = true;
    let depth = s.file.desk.monitor.dim_depth;
    // A change would be lost: the full write carries no volumes.
    let e = b.hub.handle(0, Req::Apply { device: None, op: Op::PhonesLevel { db: -40.0 } });
    assert!(e.unwrap_err().to_string().contains("still being read"));
    assert!(b.hub.handle(0, Req::Restore { device: None }).is_err());
    // A reading now may be the power-on defaults: not adopted, but for the
    // speaker level, which reads truthfully and is what plays.
    b.report(Report::Read { readings: vec![Reading::DimDepth(depth + 10.0), Reading::MonitorLevel(-60.0)], flags: vec![] });
    let m = &b.hub.sessions[&b.inst].file.desk.monitor;
    assert_eq!((m.dim_depth, m.level), (depth, -60.0));
    // Quieter is taken meanwhile, to ride the full write.
    b.hub.handle(0, Req::Apply { device: None, op: Op::Cut { on: true } }).unwrap();
    assert!(b.cut());
    // The connect read keeps a deeper Quieter, not a shallower one.
    b.report(Report::Handover { readings: vec![Reading::DimDepth(depth - 10.0), Reading::AltTrim(5.0)], power_on: false });
    let m = &b.hub.sessions[&b.inst].file.desk.monitor;
    assert_eq!(m.dim_depth, depth - 10.0);
    assert!(m.alt_trim <= 0.0);
}

#[test]
fn the_connect_read_of_a_card_that_lost_power_keeps_the_saved_depth() {
    let mut b = Bench::new("handover-power");
    let s = b.hub.sessions.get_mut(&b.inst).unwrap();
    s.write_when_ready = true;
    s.file.desk.monitor.dim_depth = -6.0;
    s.file.desk.monitor.alt_trim = 3.0;
    b.report(Report::Handover {
        readings: vec![Reading::DimDepth(-15.0), Reading::AltTrim(0.0), Reading::MonitorLevel(-128.0)],
        power_on: true,
    });
    let m = &b.hub.sessions[&b.inst].file.desk.monitor;
    assert_eq!((m.dim_depth, m.alt_trim, m.level), (-6.0, 3.0, -128.0));
}

#[test]
fn a_step_is_resolved_from_what_the_daemon_knows_when_it_applies_it() {
    let mut b = Bench::new("step");
    // A client's status said -20; the knob was at -60 when the step came.
    b.report(Report::Read { readings: vec![Reading::MonitorLevel(-60.0)], flags: vec![] });
    b.hub.handle(0, Req::Apply { device: None, op: crate::cli::volume(crate::cli::VolumeTarget::Speakers, "-1").unwrap() }).unwrap();
    assert_eq!(b.hub.sessions[&b.inst].file.desk.monitor.level, -61.0);
}

#[test]
fn a_first_run_again_waits_for_the_deferred_write() {
    let mut b = Bench::new("firstrun-wait");
    b.hub.sessions.get_mut(&b.inst).unwrap().write_when_ready = true;
    let desk = b.hub.sessions[&b.inst].file.desk.clone();
    let e = b.hub.handle(0, Req::FirstRun { device: None, desk });
    assert!(e.unwrap_err().to_string().contains("still being read"));
}

#[test]
fn a_knob_turn_down_behind_a_step_is_written_back() {
    let mut b = Bench::new("knob-behind-step");
    b.report(Report::Read { readings: vec![Reading::MonitorLevel(-20.0)], flags: vec![] });
    b.hub.handle(0, Req::Apply { device: None, op: Op::MonitorStep { by: -1.0 } }).unwrap();
    // The worker's poll before that write read the knob at -60.
    const LEVEL: Flag = Flag { unit: 0x36, cs: 0x12, index: 0 };
    b.report(Report::Read { readings: vec![Reading::MonitorLevel(-60.0)], flags: vec![LEVEL] });
    assert_eq!(b.hub.sessions[&b.inst].file.desk.monitor.level, -60.0);
    let wrote_back = b.sent().into_iter().any(
        |c| matches!(c, Cmd::Write(w) if w.iter().any(|r| r.unit == 0x36 && r.cs == 0x12 && r.data == crate::protocol::db_bytes(-60.0))),
    );
    assert!(wrote_back);
}

/// Every function of spec §4 that writes the card, through the daemon to
/// what the simulated card plays or holds. Each wait turns true only by the
/// operation before it: a value it sets, not a state that was already there.
#[test]
fn every_function_reaches_the_card() {
    use crate::desk::{FKey, Listen, Optical};
    fn ap(c: &mut Client, op: Op) {
        let start = Instant::now();
        loop {
            match c.request(Req::Apply { device: None, op: op.clone() }) {
                Ok(_) => return,
                Err(e) if start.elapsed() < Duration::from_secs(3) && e.to_string().contains("still being read") => {
                    std::thread::sleep(Duration::from_millis(20))
                }
                Err(e) => panic!("{op:?}: {e}"),
            }
        }
    }
    let rig = Rig::new("every-function", SimCard::new());
    let mut c = rig.client(Encoding::Binary);
    wait(|| status(&mut c).devices.len() == 1);
    first_run(&mut c);
    let card = &rig.card;
    let s = |x: &str| x.to_string();
    let db = |g: f32| 20.0 * g.log10();
    let near = |g: f32, want: f32| (db(g) - want).abs() < 0.2;
    // Rows: Mic 1 is 0, Computer 1..6 are 10..15. Outputs: speakers 0/1,
    // Line 3/4 2/3, headphones 4/5. Computer 1 sits hard left in its pair.
    let (mic1, comp1, comp2, comp3) = (0, 10, 11, 12);
    let centre = crate::desk::image::pan_law(0.5).0;

    // Speaker level, and a send into Main.
    ap(&mut c, Op::MonitorLevel { db: -20.0 });
    ap(&mut c, Op::SendLevel { input: s("computer1"), mix: s("main"), db: -6.0 });
    wait(|| near(card.gain(0, comp1), -26.0));
    ap(&mut c, Op::SendLevel { input: s("computer1"), mix: s("main"), db: 0.0 });
    wait(|| near(card.gain(0, comp1), -20.0));

    // Headphones: from Main mix, then Mix A, their level and Mix A's master.
    ap(&mut c, Op::OutputSource { output: s("phones"), source: OutSource::Mix(s("main")), confirmed: true });
    wait(|| card.state().out_routing(4) == 0x1f);
    ap(&mut c, Op::OutputSource { output: s("phones"), source: OutSource::Mix(s("a")), confirmed: true });
    wait(|| card.state().out_routing(4) == 0x14);
    ap(&mut c, Op::PhonesLevel { db: 0.0 });
    wait(|| card.state().stored((1, 4, 0)) == 0);
    ap(&mut c, Op::Master { mix: s("a"), db: -6.0 });
    ap(&mut c, Op::SendLevel { input: s("mic1"), mix: s("a"), db: -10.0 });
    wait(|| near(card.gain(4, mic1), -16.0 + centre));
    ap(&mut c, Op::Master { mix: s("a"), db: -18.0 });
    wait(|| near(card.gain(4, mic1), -28.0 + centre));
    ap(&mut c, Op::SendPan { input: s("mic1"), mix: s("a"), pan: -1.0 });
    wait(|| card.gain(5, mic1) == 0.0 && near(card.gain(4, mic1), -28.0));
    ap(&mut c, Op::SendOn { input: s("mic1"), mix: s("a"), on: false });
    wait(|| card.gain(4, mic1) == 0.0);
    ap(&mut c, Op::SendOn { input: s("mic1"), mix: s("a"), on: true });
    wait(|| near(card.gain(4, mic1), -28.0));
    ap(&mut c, Op::Mute { input: s("mic1"), on: true });
    wait(|| card.gain(4, mic1) == 0.0);
    ap(&mut c, Op::Mute { input: s("mic1"), on: false });
    wait(|| near(card.gain(4, mic1), -28.0));
    ap(&mut c, Op::PhonesLevel { db: -10.0 });
    wait(|| near(card.gain(4, mic1), -38.0));

    // Solo in Main: Computer 1 drops out while Mic 1 is soloed.
    ap(&mut c, Op::SendLevel { input: s("mic1"), mix: s("main"), db: 0.0 });
    wait(|| near(card.gain(0, mic1), -20.0 + centre));
    ap(&mut c, Op::Solo { input: s("mic1"), on: true });
    wait(|| card.gain(0, comp1) == 0.0 && card.gain(0, mic1) > 0.0);
    ap(&mut c, Op::Solo { input: s("mic1"), on: false });
    wait(|| near(card.gain(0, comp1), -20.0));

    // A pair unlinked has sends of its own; linked again, the right one
    // follows the left.
    ap(&mut c, Op::Stereo { pair: s("computer12"), on: false });
    ap(&mut c, Op::SendLevel { input: s("computer2"), mix: s("main"), db: -128.0 });
    wait(|| card.gain(1, comp2) == 0.0);
    ap(&mut c, Op::Stereo { pair: s("computer12"), on: true });
    wait(|| near(card.gain(1, comp2), -20.0));
    // Sum to mono puts Computer 1 on the right speaker too.
    ap(&mut c, Op::SumToMono { pair: s("computer12"), on: true });
    wait(|| card.gain(1, comp1) > 0.0);
    ap(&mut c, Op::SumToMono { pair: s("computer12"), on: false });
    wait(|| card.gain(1, comp1) == 0.0);

    // Quieter, its depth, Mute speakers, second speakers and their trim.
    ap(&mut c, Op::DimDepth { db: -20.0 });
    ap(&mut c, Op::Dim { on: true });
    wait(|| near(card.gain(0, comp1), -40.0));
    ap(&mut c, Op::Dim { on: false });
    wait(|| near(card.gain(0, comp1), -20.0));
    ap(&mut c, Op::Cut { on: true });
    wait(|| card.gain(0, comp1) == 0.0);
    ap(&mut c, Op::Cut { on: false });
    wait(|| near(card.gain(0, comp1), -20.0));
    ap(&mut c, Op::Alt { on: true });
    ap(&mut c, Op::AltTrim { db: -6.0 });
    wait(|| card.gain(0, comp1) == 0.0 && near(card.gain(2, comp1), -26.0));
    ap(&mut c, Op::Alt { on: false });
    wait(|| near(card.gain(0, comp1), -20.0));

    // Headphone mute.
    ap(&mut c, Op::PhonesMute { on: true });
    wait(|| card.gain(4, mic1) == 0.0);
    ap(&mut c, Op::PhonesMute { on: false });
    wait(|| near(card.gain(4, mic1), -38.0));

    // Speakers play: the mono sum on one side, both sides, the difference,
    // from Computer 1 on the left (protocol §9).
    ap(&mut c, Op::Listen { mode: Listen::Right });
    wait(|| card.gain(0, comp1) == 0.0 && near(card.gain(1, comp1), -26.0));
    ap(&mut c, Op::Listen { mode: Listen::Left });
    wait(|| near(card.gain(0, comp1), -26.0) && card.gain(1, comp1) == 0.0);
    ap(&mut c, Op::Listen { mode: Listen::Mono });
    wait(|| near(card.gain(0, comp1), -26.0) && near(card.gain(1, comp1), -26.0));
    ap(&mut c, Op::Listen { mode: Listen::Difference });
    wait(|| card.state().monitor_flag(3) && near(card.gain(1, comp1), -26.0));
    ap(&mut c, Op::Listen { mode: Listen::Stereo });
    wait(|| !card.state().monitor_flag(3) && !card.state().monitor_flag(0) && card.gain(1, comp1) == 0.0);
    // A cue mix soloed on the speakers and back.
    ap(&mut c, Op::MixSolo { mix: Some(s("a")) });
    wait(|| card.state().m.cue_solo == 1);
    ap(&mut c, Op::MixSolo { mix: None });
    wait(|| card.state().m.cue_solo == 0);

    // An output straight from a computer pair, past the knob, and back.
    ap(&mut c, Op::OutputSource { output: s("speakers"), source: OutSource::Direct(s("computer34")), confirmed: true });
    wait(|| near(card.gain(0, comp3), 0.0) && card.gain(0, comp1) == 0.0);
    ap(&mut c, Op::OutputSource { output: s("speakers"), source: OutSource::Mix(s("main")), confirmed: true });
    wait(|| near(card.gain(0, comp1), -20.0));
    // The headphones split: Mix A in the left ear, Mix B in the right.
    ap(
        &mut c,
        Op::OutputSource {
            output: s("phones"),
            source: OutSource::Sides(crate::desk::Side::Mono(s("a")), crate::desk::Side::Mono(s("b"))),
            confirmed: true,
        },
    );
    wait(|| card.state().out_routing(4) == 0x19 && card.state().out_routing(5) == 0x1a);
    ap(&mut c, Op::OutputSource { output: s("phones"), source: OutSource::Mix(s("a")), confirmed: true });
    wait(|| card.state().out_routing(4) == 0x14 && card.state().out_routing(5) == 0x15);
    // Mix B's master, on both of its channels.
    ap(&mut c, Op::Master { mix: s("b"), db: -9.0 });
    wait(|| card.state().bus_master[5] == -9 * 256 && card.state().bus_master[6] == -9 * 256);

    // What the computer records: Mix A, then the mics only, where PipeWire
    // mutes the node and channels 11–12 keep Mix A (spec §7), then Main.
    ap(&mut c, Op::Loopback { mix: Some(s("a")) });
    wait(|| card.state().rec_routing(10) == 0x14 && card.state().rec_routing(11) == 0x15 && card.rec_gain(10, mic1) > 0.0);
    ap(&mut c, Op::Loopback { mix: None });
    assert_eq!(status(&mut c).devices[0].desk.loopback, None);
    ap(&mut c, Op::Loopback { mix: Some(s("main")) });
    wait(|| card.state().rec_routing(10) == 0x12 && card.state().rec_routing(11) == 0x13);

    // Input switches, talkback, the iD key and the optical mode.
    ap(&mut c, Op::Boost { input: s("mic1"), on: true });
    ap(&mut c, Op::Polarity { input: s("mic1"), on: true });
    wait(|| card.state().input_fu[1][2] == 10 * 256 && card.state().input_fu[1][3] != 0);
    ap(&mut c, Op::TalkbackSource { input: Some(s("mic1")) });
    ap(&mut c, Op::Talkback { on: true });
    wait(|| card.state().monitor_flag(7) && card.state().stored(crate::sim::mon_key(8)) == 0x06);
    // Talk off: the source is cut from every mix (protocol §9).
    ap(&mut c, Op::Talkback { on: false });
    wait(|| !card.state().monitor_flag(7) && card.gain(4, mic1) == 0.0);
    ap(&mut c, Op::TalkbackSource { input: None });
    wait(|| card.state().m.talkback_source == 0xff && card.gain(4, mic1) > 0.0);
    ap(&mut c, Op::FunctionKey { key: 0, mode: FKey::Quieter });
    wait(|| card.state().stored(crate::sim::FKEY_MODE) == 5);
    ap(&mut c, Op::OpticalMode { mode: Optical::Spdif });
    wait(|| card.state().stored(crate::sim::OPTICAL_MODE) == 1);

    // Copy a mix: Mic 1 enters Mix B on the card.
    let b_l = 4;
    assert_eq!(card.state().matrix[mic1 * 6 + b_l], i16::MIN, "Mic 1 starts outside Mix B");
    ap(&mut c, Op::CopyMix { from: s("a"), to: s("b") });
    wait(|| card.state().matrix[mic1 * 6 + b_l] > i16::MIN);

    // Names and hidden outputs: the model.
    ap(&mut c, Op::RenameInput { input: s("mic1"), name: s("Vox") });
    ap(&mut c, Op::RenamePair { pair: s("computer34"), name: s("Game") });
    ap(&mut c, Op::RenameMix { mix: s("b"), name: s("Stream") });
    ap(&mut c, Op::Visible { output: s("speakers"), on: false });
    let d = status(&mut c).devices.remove(0).desk;
    assert_eq!(d.inputs[d.input_idx("mic1").unwrap()].name, "Vox");
    assert_eq!(d.pair("computer34").unwrap().name, "Game");
    assert_eq!(d.mixes[2].name, "Stream");
    assert!(!d.outputs.iter().find(|o| o.key == "speakers").unwrap().visible);
    ap(&mut c, Op::Visible { output: s("speakers"), on: true });
    assert!(status(&mut c).devices[0].desk.outputs.iter().find(|o| o.key == "speakers").unwrap().visible);

    // Volume steps, resolved by the daemon.
    ap(&mut c, Op::MonitorStep { by: 2.0 });
    wait(|| near(card.gain(0, comp1), -18.0));
    ap(&mut c, Op::PhonesStep { by: -2.0 });
    wait(|| card.state().stored((1, 4, 0)) == -12 * 256);

    // Undo and redo reach the card.
    ap(&mut c, Op::Master { mix: s("a"), db: -30.0 });
    wait(|| near(card.gain(4, mic1), -52.0));
    c.request(Req::Undo { device: None }).unwrap();
    wait(|| near(card.gain(4, mic1), -40.0));
    c.request(Req::Redo { device: None }).unwrap();
    wait(|| near(card.gain(4, mic1), -52.0));

    // A preset round trip.
    c.request(Req::PresetSave { device: None, name: s("Walk") }).unwrap();
    ap(&mut c, Op::Master { mix: s("a"), db: -40.0 });
    wait(|| near(card.gain(4, mic1), -62.0));
    c.request(Req::PresetLoad { device: None, name: s("Walk"), confirmed: true, unmute: Some(true) }).unwrap();
    wait(|| near(card.gain(4, mic1), -52.0));

    // The panel shows in the model.
    card.select_knob(crate::sim::KnobRole::Monitor);
    card.turn_knob(-5.0);
    wait(|| (status(&mut c).devices[0].desk.monitor.level + 23.0).abs() < 0.2);
}
