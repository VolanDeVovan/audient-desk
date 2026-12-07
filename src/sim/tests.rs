use super::*;
use crate::protocol::{Request, db_bytes};

fn get(t: &mut SimTransport, r: Request) -> Vec<u8> {
    t.control_in(r.setup(4)).unwrap()
}

fn set(t: &mut SimTransport, r: Request) {
    t.control_out(r.setup(4), r.data()).unwrap()
}

fn ev(t: &mut SimTransport) -> [u8; 4] {
    get(t, Request::get(0x3e, 6, 0, 4)).try_into().unwrap()
}

/// Every flag up to the empty reply.
fn drain(t: &mut SimTransport) -> Vec<[u8; 4]> {
    let mut v = Vec::new();
    loop {
        let e = ev(t);
        if e == [0, 0, 0, 0xff] {
            return v;
        }
        v.push(e);
    }
}

fn mon(t: &mut SimTransport, cs: u8) -> u8 {
    get(t, Request::get(0x36, cs, 0, 1))[0]
}

fn db(g: f32) -> f32 {
    20.0 * g.log10()
}

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() < 0.1
}

const COMP1: usize = 10;
const COMP2: usize = 11;

#[test]
fn power_on_shadows_hold_the_pattern_and_the_live_state_differs() {
    let card = SimCard::manual();
    let mut t = card.transport();
    let out: Vec<u8> = (0..6).map(|cn| get(&mut t, Request::get(0x33, 6, cn, 1))[0]).collect();
    assert_eq!(out, [1, 2, 3, 4, 5, 6]);
    let rec: Vec<u8> = (0..12).map(|cn| get(&mut t, Request::get(0x34, 6, cn, 1))[0]).collect();
    assert_eq!(rec, [7, 8, 9, 10, 11, 12, 13, 14, 15, 0x12, 0x13, 0x12]);
    assert_eq!(get(&mut t, Request::get(0x0c, 2, 3, 2)), [0x00, 0x80]);
    assert_eq!(get(&mut t, Request::get(0x3c, 1, 1, 2)), [0x01, 0x80]);
    assert_eq!(get(&mut t, Request::get(0x3c, 1, 0, 2)), [0, 0]);
    // What plays is the factory patch: DAW 1/2 on Main, the speakers and
    // the headphones on the monitor feeds, the masters at 0 dB, and nothing
    // audible until a level rises.
    let s = card.state();
    assert_eq!(s.out_live, [0x1b, 0x1c, 0x1d, 0x1e, 0x1f, 0x20]);
    assert_eq!(s.master_live, [0; 6]);
    assert_eq!((s.m.talkback_source, s.stored(mon_key(0x08))), (0xff, 0));
    drop(s);
    assert_eq!(card.gain(0, COMP1), 0.0, "monitor level −128 dB");
    assert_eq!(card.gain(4, COMP1), 0.0, "headphone DAC at −127.5 dB");
    // The headphone feed itself carries Main.
    set(&mut t, Request::set(0x0a, 2, 5, db_bytes(0.0)));
    card.tick();
    assert!(near(db(card.gain(4, COMP1)), 0.0));
}

#[test]
fn shadows_read_the_last_write_and_survive_replug_not_power_loss() {
    let card = SimCard::manual();
    let mut t = card.transport();
    set(&mut t, Request::set(0x33, 6, 4, vec![0x1f]));
    card.unplug();
    assert_eq!(t.control_in(Request::get(0x33, 6, 4, 1).setup(4)), Err(UsbError::Disconnected));
    card.plug();
    let mut t = card.transport();
    assert_eq!(get(&mut t, Request::get(0x33, 6, 4, 1)), [0x1f]);
    card.power_cycle();
    let mut t = card.transport();
    assert_eq!(get(&mut t, Request::get(0x33, 6, 4, 1)), [5]);
}

#[test]
fn a_set_takes_effect_and_raises_its_flag_at_the_next_tick() {
    let card = SimCard::manual();
    let mut t = card.transport();
    set(&mut t, Request::set(0x36, 4, 0, vec![1]));
    // Storage changed; tile 1 and the flags not yet.
    assert_eq!(mon(&mut t, 4), 0);
    assert_eq!(ev(&mut t), [0, 0, 0, 0xff]);
    card.tick();
    assert_eq!(mon(&mut t, 4), 1);
    assert_eq!(drain(&mut t), [[4, 0, 0, 0x36]]);
    // The value storage holds: nothing.
    set(&mut t, Request::set(0x36, 4, 0, vec![1]));
    card.tick();
    assert!(drain(&mut t).is_empty());
    // Two writes inside a tick that end on the old value: nothing.
    set(&mut t, Request::set(0x36, 4, 0, vec![0]));
    set(&mut t, Request::set(0x36, 4, 0, vec![1]));
    card.tick();
    assert!(drain(&mut t).is_empty());
    // The levels read storage: true at once.
    set(&mut t, Request::set(0x36, 0x12, 0, db_bytes(-20.0)));
    assert_eq!(get(&mut t, Request::get(0x36, 0x12, 0, 2)), db_bytes(-20.0));
}

#[test]
fn ticks_come_by_themselves_every_40_ms() {
    let card = SimCard::new();
    let mut t = card.transport();
    set(&mut t, Request::set(0x36, 5, 0, vec![1]));
    std::thread::sleep(TICK + Duration::from_millis(5));
    assert_eq!(mon(&mut t, 5), 1);
    assert_eq!(drain(&mut t), [[5, 0, 0, 0x36]]);
}

#[test]
fn event_flags_are_destructive_collapsed_and_ordered_by_parameter() {
    let card = SimCard::manual();
    let mut t = card.transport();
    for db in [-1.0, -2.0, -3.0] {
        set(&mut t, Request::set(0x36, 0x17, 1, db_bytes(db)));
    }
    set(&mut t, Request::set(0x36, 0x04, 0, vec![1]));
    card.tick();
    // Cut (parameter 2) before alt trim (parameter 9), one flag each.
    assert_eq!(drain(&mut t), [[4, 0, 0, 0x36], [0x17, 0, 0, 0x36]]);
    // Mono mode and cue solo bypass storage: no flag.
    set(&mut t, Request::set(0x36, 0x01, 0, vec![1]));
    set(&mut t, Request::set(0x36, 0x15, 0, vec![2]));
    card.tick();
    assert!(drain(&mut t).is_empty());
    assert_eq!((mon(&mut t, 1), mon(&mut t, 0x15)), (1, 2));
}

#[test]
fn main_r_takes_master_cn_2_main_l_none() {
    let card = SimCard::manual();
    let mut t = card.transport();
    // Computer 1 hard left into Main L, Computer 2 into Main R.
    set(&mut t, Request::set(0x33, 6, 0, vec![0x12]));
    set(&mut t, Request::set(0x33, 6, 1, vec![0x13]));
    set(&mut t, Request::set(0x0c, 2, 1, db_bytes(-20.0)));
    assert!(near(db(card.gain(0, COMP1)), 0.0), "CN 1 does nothing");
    set(&mut t, Request::set(0x0c, 2, 2, db_bytes(-20.0)));
    assert!(near(db(card.gain(1, COMP2)), -20.0), "CN 2 scales Main R");
    // And its meter; Main L's meter has no master.
    card.set_input_level(COMP1, -6.0);
    card.set_input_level(COMP2, -6.0);
    let m = get(&mut t, Request::get_mem(0x3c, 1, 12));
    let word = |i: usize| u16::from_le_bytes([m[2 * i], m[2 * i + 1]]);
    assert!(near(db(f32::from(word(0)) / 65535.0), -6.0));
    assert!(near(db(f32::from(word(1)) / 65535.0), -26.0));
}

#[test]
fn fu_10_splits_by_channel() {
    let card = SimCard::manual();
    let mut t = card.transport();
    // CN 1 sets the monitor level past storage: CS 0x12 still reads −128.
    set(&mut t, Request::set(0x0a, 2, 1, db_bytes(-10.0)));
    card.tick();
    assert_eq!(card.state().m.level, -10 * 256);
    assert_eq!(get(&mut t, Request::get(0x36, 0x12, 0, 2)), [0x00, 0x80]);
    // CN 3/4 are the Line 3/4 DAC, CN 5/6 the headphone DAC in 0.5 dB
    // steps, linked as a pair.
    set(&mut t, Request::set(0x0a, 2, 5, db_bytes(-20.3)));
    card.tick();
    let s = card.state();
    assert_eq!((s.dac_att[4], s.dac_att[5]), (40, 40));
    assert_eq!(s.dac_att[2], 0);
    drop(s);
    set(&mut t, Request::set(0x0a, 1, 3, vec![1]));
    card.tick();
    assert!(card.state().dac_mute[2] && card.state().dac_mute[3] && !card.state().dac_mute[4]);
}

#[test]
fn the_monitor_section_does_cue_solo_polarity_and_mono_modes() {
    let card = SimCard::manual();
    let mut t = card.transport();
    // Computer 1 into Main L only; the headphone feed on outputs 4/5.
    set(&mut t, Request::set(0x0a, 2, 5, db_bytes(0.0)));
    card.tick();
    let lr = |c: &SimCard| (c.gain(4, COMP1), c.gain(5, COMP1));
    assert_eq!(lr(&card), (1.0, 0.0));
    // Mono mode 1: the sum on the left only; 2: on the right only.
    set(&mut t, Request::set(0x36, 0x00, 0, vec![1]));
    card.tick();
    let (l, r) = lr(&card);
    assert!(near(db(l), -6.0) && near(db(r), -6.0));
    set(&mut t, Request::set(0x36, 0x01, 0, vec![1]));
    let (l, r) = lr(&card);
    assert!(near(db(l), -6.0) && r == 0.0);
    set(&mut t, Request::set(0x36, 0x01, 0, vec![2]));
    let (l, r) = lr(&card);
    assert!(l == 0.0 && near(db(r), -6.0));
    // Polarity saves mono and forces it; off puts it back.
    set(&mut t, Request::set(0x36, 0x01, 0, vec![0]));
    set(&mut t, Request::set(0x36, 0x00, 0, vec![0]));
    card.tick();
    drain(&mut t);
    set(&mut t, Request::set(0x36, 0x03, 0, vec![1]));
    card.tick();
    assert_eq!((mon(&mut t, 3), mon(&mut t, 0)), (1, 1));
    assert_eq!(drain(&mut t), [[0, 0, 0, 0x36], [3, 0, 0, 0x36]]);
    // A tone in L only: −6 dB on both sides; in L and R alike: silence.
    let (l, r) = lr(&card);
    assert!(near(db(l), -6.0) && near(db(r), -6.0));
    set(&mut t, Request::set(0x3c, 1, 61, db_bytes(0.0)));
    assert!(card.gain(4, COMP1) < 0.01);
    // A mono write is ignored while polarity is on.
    set(&mut t, Request::set(0x36, 0x00, 0, vec![0]));
    card.tick();
    assert_eq!(mon(&mut t, 0), 1);
    set(&mut t, Request::set(0x36, 0x03, 0, vec![0]));
    card.tick();
    assert_eq!((mon(&mut t, 3), mon(&mut t, 0)), (0, 0));
    // Cue solo: the feed plays Cue B instead of Main.
    set(&mut t, Request::set(0x3c, 1, 64, db_bytes(-12.0)));
    set(&mut t, Request::set(0x36, 0x15, 0, vec![2]));
    assert!(near(db(card.gain(4, COMP1)), -12.0));
}

#[test]
fn talkback_gates_its_source_and_turns_dim_on_and_back() {
    let card = SimCard::manual();
    let mut t = card.transport();
    set(&mut t, Request::set(0x0a, 2, 5, db_bytes(0.0)));
    card.tick();
    // The power-on mismatch: storage holds source 0, tile 1 none, so a
    // first write of 0 (Computer 1) is not applied.
    set(&mut t, Request::set(0x36, 0x08, 0, vec![0]));
    card.tick();
    assert_eq!(card.state().m.talkback_source, 0xff);
    assert_eq!(card.gain(4, COMP1), 1.0);
    // Through none first, then the source: applied, and the source is cut
    // from every mix while Talk is off.
    set(&mut t, Request::set(0x36, 0x08, 0, vec![0xff]));
    card.tick();
    set(&mut t, Request::set(0x36, 0x08, 0, vec![0]));
    card.tick();
    assert_eq!(card.state().m.talkback_source, 0);
    assert_eq!(card.gain(4, COMP1), 0.0);
    assert_eq!(mon(&mut t, 8), 0, "CS 8 always reads 0");
    drain(&mut t);
    // Talk on: the gate opens, DIM goes on with its flag; off puts it back.
    set(&mut t, Request::set(0x36, 0x07, 0, vec![1]));
    card.tick();
    assert_eq!(card.gain(4, COMP1), 1.0);
    assert_eq!((mon(&mut t, 7), mon(&mut t, 5)), (1, 1));
    assert_eq!(drain(&mut t), [[5, 0, 0, 0x36], [7, 0, 0, 0x36]]);
    set(&mut t, Request::set(0x36, 0x07, 0, vec![0]));
    card.tick();
    assert_eq!((mon(&mut t, 7), mon(&mut t, 5)), (0, 0));
    // The input meter is taken before the gate.
    card.set_input_level(COMP1, -10.0);
    let m = get(&mut t, Request::get_mem(0x3c, 0, 32));
    assert!(u16::from_le_bytes([m[20], m[21]]) > 0);
}

#[test]
fn the_function_key_toggles_its_target_and_raises_its_flags() {
    let card = SimCard::manual();
    let mut t = card.transport();
    // Scroll: the knob becomes a wheel, no flag.
    card.press_fkey();
    card.tick();
    assert_eq!(card.state().knob_role, KnobRole::Scroll);
    assert!(drain(&mut t).is_empty());
    // A host write of a mode: its flag, and the knob back to monitor.
    set(&mut t, Request::set(0x36, 0x10, 0, 5i16.to_le_bytes().to_vec()));
    card.tick();
    assert_eq!(card.state().knob_role, KnobRole::Monitor);
    assert_eq!(drain(&mut t), [[0x10, 0, 0, 0x36]]);
    // Quieter mode: a press toggles DIM; the key's state flag reads
    // ff 00 00 ff, ahead of the target's.
    card.press_fkey();
    card.tick();
    assert_eq!(mon(&mut t, 5), 1);
    assert_eq!(drain(&mut t), [[0xff, 0, 0, 0xff], [5, 0, 0, 0x36]]);
    // The key toggles relative to the real state: DIM off by the host, the
    // next press turns it on again.
    set(&mut t, Request::set(0x36, 0x05, 0, vec![0]));
    card.tick();
    card.press_fkey();
    card.tick();
    assert_eq!(mon(&mut t, 5), 1);
    // Talkback mode adds the DIM flag.
    drain(&mut t);
    set(&mut t, Request::set(0x36, 0x05, 0, vec![0]));
    set(&mut t, Request::set(0x36, 0x10, 0, 7i16.to_le_bytes().to_vec()));
    card.tick();
    drain(&mut t);
    card.press_fkey();
    card.tick();
    let flags = drain(&mut t);
    assert!(flags.contains(&[7, 0, 0, 0x36]) && flags.contains(&[5, 0, 0, 0x36]), "{flags:?}");
    // The mode cannot be read: the read stops the card.
    assert_eq!(t.control_in(Request::get(0x36, 0x10, 0, 2).setup(4)), Err(UsbError::Timeout));
    assert!(card.is_hung());
}

#[test]
fn the_knob_writes_storage_and_the_headphone_shadow_does_not_follow() {
    let card = SimCard::manual();
    let mut t = card.transport();
    card.select_knob(KnobRole::Phones);
    card.turn_knob(10.0);
    card.tick();
    // Both sides through the pair link; the value only by reading, and the
    // GET reads the shadow: still the power-on value.
    assert_eq!(drain(&mut t), [[2, 4, 0, 0x0a], [2, 5, 0, 0x0a]]);
    assert_eq!(get(&mut t, Request::get(0x0a, 2, 5, 2)), [0x00, 0x80]);
    card.press_knob();
    card.tick();
    assert_eq!(get(&mut t, Request::get(0x0a, 1, 5, 1)), [1]);
    drain(&mut t);
    card.select_knob(KnobRole::Monitor);
    card.turn_knob(20.0);
    card.tick();
    assert_eq!(drain(&mut t), [[0x12, 0, 0, 0x36]]);
    assert_eq!(get(&mut t, Request::get(0x36, 0x12, 0, 2)), db_bytes(-108.0));
    // Scroll role: no flag.
    card.select_knob(KnobRole::Scroll);
    card.turn_knob(5.0);
    card.tick();
    assert!(drain(&mut t).is_empty());
}

#[test]
fn meter_reads_clear_peaks_and_clips() {
    let card = SimCard::manual();
    let mut t = card.transport();
    card.burst(0, -3.0);
    card.clip_input(0);
    let peak = |t: &mut SimTransport| {
        let m = get(t, Request::get_mem(0x3c, 0, 32));
        u16::from_le_bytes([m[0], m[1]])
    };
    assert!(peak(&mut t) > 40000);
    assert_eq!(peak(&mut t), 0, "the read took the peak");
    assert_eq!(get(&mut t, Request::get_mem(0x3c, 2, 16))[0], 1);
    assert_eq!(get(&mut t, Request::get_mem(0x3c, 2, 16))[0], 0);
}

#[test]
fn the_clock_selector_echoes_and_the_optical_input_has_validity_and_rate() {
    let card = SimCard::manual();
    let mut t = card.transport();
    set(&mut t, Request::set(0x28, 1, 0, vec![2]));
    card.tick();
    assert_eq!(drain(&mut t), [[1, 0, 0, 0x28]]);
    // Selected, with no signal: the selector still reads 2.
    assert_eq!(get(&mut t, Request::get(0x28, 1, 0, 1)), [2]);
    assert_eq!(get(&mut t, Request::get(0x2c, 2, 0, 1)), [0]);
    // An ADAT source at 48 kHz in ADAT mode: valid, with its events.
    card.set_optical_signal(Some(OpticalSignal { format: 0, rate: 48000 }));
    card.tick();
    assert_eq!(drain(&mut t), [[1, 0, 0, 0x2c], [2, 0, 0, 0x2c]]);
    assert_eq!(get(&mut t, Request::get(0x2c, 2, 0, 1)), [1]);
    assert_eq!(get(&mut t, Request::get(0x2c, 1, 0, 4)), 48000u32.to_le_bytes());
    // The mode decides which digital rows carry signal.
    let alive = |c: &SimCard| (2..10).filter(|&r| row_alive(&c.state(), r)).count();
    assert_eq!(alive(&card), 8);
    set(&mut t, Request::set(0x01, 0, 0, vec![1, 0, 0, 0]));
    card.tick();
    assert_eq!(alive(&card), 0, "an ADAT signal in S/PDIF mode is not valid");
    card.set_optical_signal(Some(OpticalSignal { format: 1, rate: 44100 }));
    card.tick();
    assert_eq!(alive(&card), 2);
}

#[test]
fn zero_length_answer_hangs() {
    let card = SimCard::manual();
    let mut t = card.transport();
    assert_eq!(t.control_in(Request::get_mem(0x3c, 4, 32).setup(4)), Err(UsbError::Timeout));
    assert!(card.is_hung());
}

/// Protocol §3: no handler knows `0x36` CS `0x19`, so Endpoint 0 goes by
/// the interface. On the DFU interface the GET CUR is a DNLOAD to the DFU
/// machine: an empty data stage and an error state, and the card works on.
#[test]
fn an_unknown_request_on_the_dfu_interface_reaches_the_dfu_machine() {
    let card = SimCard::manual();
    let mut t = card.transport();
    assert_eq!(t.control_in(Request::get(0x36, 0x19, 0, 1).setup(4)), Ok(vec![]));
    assert!(!card.is_hung());
    assert_eq!(card.state().dfu.state, dfu::ERROR);
    assert_eq!(get(&mut t, Request::get(0x36, 0x04, 0, 1)), [0]);
}

/// MEM on a unit without memory is GETSTATUS there: six bytes, harmless.
#[test]
fn an_unknown_mem_read_on_the_dfu_interface_is_a_status_read() {
    let card = SimCard::manual();
    let mut t = card.transport();
    assert_eq!(t.control_in(Request::get_mem(0x36, 0, 6).setup(4)), Ok(vec![0, 0, 0, 0, dfu::APP_IDLE, 0]));
    assert!(!card.is_hung());
}

#[test]
fn an_unknown_request_on_another_interface_stalls_without_harm() {
    let card = SimCard::manual();
    let mut t = card.transport();
    assert_eq!(t.control_in(Request::get(0x36, 0x19, 0, 1).setup(0)), Err(UsbError::Stall));
    assert_eq!(t.control_out(Request::set(0x36, 0x19, 0, vec![1]).setup(0), &[1]), Err(UsbError::Stall));
    assert!(!card.is_hung());
}

#[test]
fn signal_path_follows_routing_and_monitor() {
    let card = SimCard::manual();
    let mut t = card.transport();
    // Computer 1 into Main at 0 dB, speakers on the monitor feed.
    set(&mut t, Request::set(0x3c, 1, 60, db_bytes(0.0)));
    set(&mut t, Request::set(0x33, 6, 0, vec![0x1b]));
    assert_eq!(card.gain(0, COMP1), 0.0, "monitor level −128 dB after power-on");
    set(&mut t, Request::set(0x36, 0x12, 0, db_bytes(-20.0)));
    card.tick();
    assert!((card.gain(0, COMP1) - 0.1).abs() < 1e-3);
    set(&mut t, Request::set(0x36, 4, 0, vec![1]));
    card.tick();
    assert_eq!(card.gain(0, COMP1), 0.0, "cut");
    // The phones feed ignores the monitor level and cut, obeys the DAC.
    set(&mut t, Request::set(0x33, 6, 4, vec![0x1f]));
    assert_eq!(card.gain(4, COMP1), 0.0, "phones at −127.5 dB");
    set(&mut t, Request::set(0x0a, 2, 5, db_bytes(-6.0)));
    card.tick();
    assert!((card.gain(4, COMP1) - 0.501).abs() < 1e-2);
    assert!((card.gain(5, COMP1) - 0.0).abs() < 1e-6, "right side gets Computer 2, not 1");
}
