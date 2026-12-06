use super::*;
use crate::protocol::{Request, db_bytes};

fn get(t: &mut SimTransport, r: Request) -> Vec<u8> {
    t.control_in(r.setup(4)).unwrap()
}

fn set(t: &mut SimTransport, r: Request) {
    t.control_out(r.setup(4), &r.data).unwrap()
}

#[test]
fn power_on_pattern() {
    let card = SimCard::new();
    let mut t = card.transport();
    let out: Vec<u8> = (0..6).map(|cn| get(&mut t, Request::get(0x33, 6, cn, 1))[0]).collect();
    assert_eq!(out, [1, 2, 3, 4, 5, 6]);
    let rec: Vec<u8> = (0..12).map(|cn| get(&mut t, Request::get(0x34, 6, cn, 1))[0]).collect();
    assert_eq!(rec, [7, 8, 9, 10, 11, 12, 13, 14, 15, 0x12, 0x13, 0x12]);
    assert_eq!(get(&mut t, Request::get(0x0c, 2, 3, 2)), [0x00, 0x80]);
    assert_eq!(get(&mut t, Request::get(0x3c, 1, 1, 2)), [0x01, 0x80]);
    assert_eq!(get(&mut t, Request::get(0x3c, 1, 0, 2)), [0, 0]);
}

#[test]
fn shadows_read_the_last_write_and_survive_replug_not_power_loss() {
    let card = SimCard::new();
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
fn event_flags_are_destructive_collapsed_and_carry_no_value() {
    let card = SimCard::new();
    let mut t = card.transport();
    let ev = |t: &mut SimTransport| get(t, Request::get(0x3e, 6, 0, 4));
    assert_eq!(ev(&mut t), [0, 0, 0, 0xff]);
    // Three writes of alt trim: one event.
    for db in [-1.0, -2.0, -3.0] {
        set(&mut t, Request::set(0x36, 0x17, 1, db_bytes(db)));
    }
    assert_eq!(ev(&mut t), [0x17, 0, 0, 0x36]);
    assert_eq!(ev(&mut t), [0, 0, 0, 0xff]);
    // The same value again: no flag, as on the card.
    set(&mut t, Request::set(0x36, 0x17, 1, db_bytes(-3.0)));
    assert_eq!(ev(&mut t), [0, 0, 0, 0xff]);
    // Phones knob: event with output index 4, value only by reading.
    card.select_knob(KnobRole::Phones);
    card.turn_knob(-10.0);
    assert_eq!(ev(&mut t), [2, 4, 0, 0x0a]);
    // The GET reads the shadow: still the power-on value.
    assert_eq!(get(&mut t, Request::get(0x0a, 2, 5, 2)), [0x00, 0x80]);
    // Monitor knob: truthful read.
    card.select_knob(KnobRole::Monitor);
    card.turn_knob(20.0);
    assert_eq!(ev(&mut t), [0x12, 0, 0, 0x36]);
    assert_eq!(get(&mut t, Request::get(0x36, 0x12, 0, 2)), db_bytes(-108.0));
}

#[test]
fn zero_length_answer_hangs() {
    let card = SimCard::new();
    let mut t = card.transport();
    assert_eq!(t.control_in(Request::get_mem(0x3c, 4, 32).setup(4)), Err(UsbError::Timeout));
    assert!(card.is_hung());
}

#[test]
fn unknown_request_stalls_without_harm() {
    let card = SimCard::new();
    let mut t = card.transport();
    assert_eq!(t.control_in(Request::get(0x36, 0x19, 0, 1).setup(4)), Err(UsbError::Stall));
    assert!(!card.is_hung());
}

#[test]
fn signal_path_follows_routing_and_monitor() {
    let card = SimCard::new();
    let mut t = card.transport();
    // Computer 1 into Main at 0 dB, speakers on the monitor feed.
    set(&mut t, Request::set(0x3c, 1, 60, db_bytes(0.0)));
    set(&mut t, Request::set(0x33, 6, 0, vec![0x1b]));
    assert_eq!(card.gain(0, 10), 0.0, "monitor level −128 dB after power-on");
    set(&mut t, Request::set(0x36, 0x12, 0, db_bytes(-20.0)));
    assert!((card.gain(0, 10) - 0.1).abs() < 1e-3);
    set(&mut t, Request::set(0x36, 4, 0, vec![1]));
    assert_eq!(card.gain(0, 10), 0.0, "cut");
    // Phones feed ignores the monitor level and cut, obeys FU 10.
    set(&mut t, Request::set(0x33, 6, 4, vec![0x1f]));
    assert_eq!(card.gain(4, 10), 0.0, "phones at −128 dB");
    set(&mut t, Request::set(0x0a, 2, 5, db_bytes(-6.0)));
    assert!((card.gain(4, 10) - 0.501).abs() < 1e-2);
    assert!((card.gain(5, 10) - 0.0).abs() < 1e-6, "right side gets Computer 2, not 1");
}
