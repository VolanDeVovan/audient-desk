use std::sync::{Arc, Mutex};

use super::*;
use crate::profile::by_model;
use crate::protocol::{Request, db_bytes};
use crate::sim::SimCard;

fn profile() -> Arc<Profile> {
    Arc::new(by_model("id14mk2").unwrap())
}

fn link(card: &SimCard, gate: WriteGate) -> Link {
    if gate == WriteGate::Simulated {
        Link::simulated(card.transport(), profile(), Policy::Full)
    } else {
        Link::new(Box::new(card.transport()), profile(), Policy::Full)
    }
    .unwrap()
}

#[test]
fn refused_requests_never_reach_the_wire() {
    let card = SimCard::new();
    let mut l = link(&card, WriteGate::Simulated);
    let bad = [
        Request::get(0x33, 6, 6, 1),
        Request::set(0x33, 6, 6, vec![0x1b]),
        Request::get(0x34, 6, 12, 1),
        Request::get(0x3c, 1, 96, 2),
        Request::set(0x3c, 1, 200, db_bytes(0.0)),
        Request::get_mem(0x3c, 4, 32),
        Request::get(0x36, 0x10, 0, 2),
        Request::get(0x36, 0x10, 1, 4),
        Request::get(0, 0, 0, 6),
        Request::set(0, 0, 0, vec![0]),
        Request::set(0x3e, 0xff, 0, vec![0]),
        Request::set(0x36, 0x18, 0, vec![0; 4]),
        Request::get(0x33, 6, 0, 64),
    ];
    for r in &bad {
        assert!(matches!(l.send(r), Err(LinkError::Refused(_))), "{r}");
    }
    assert!(card.received().is_empty());
    assert!(!card.is_hung());
}

#[test]
fn the_simulator_hangs_where_the_card_hangs() {
    // Without the link the same request stops the simulated card for good,
    // so the refusal above is what keeps the real one alive.
    let card = SimCard::new();
    let mut raw = card.transport();
    assert_eq!(raw.control_in(Request::get(0x33, 6, 6, 1).setup(4)), Err(UsbError::Timeout));
    assert!(card.is_hung());
    assert_eq!(raw.control_in(Request::get_mem(0x3c, 0, 32).setup(4)), Err(UsbError::Fault));
}

#[test]
fn no_out_of_range_level_reaches_the_transport() {
    let card = SimCard::new();
    let mut l = link(&card, WriteGate::Simulated);
    for db in [0.5f32, 6.0, 12.0, 80.0, 127.99] {
        for (unit, cs, cn) in [(0x36u8, 0x12u8, 0u8), (0x36, 6, 0), (0x0a, 2, 5), (0x0c, 2, 3)] {
            assert!(l.send(&Request::set(unit, cs, cn, db_bytes(db))).is_err());
        }
    }
    assert!(l.send(&Request::set(0x3c, 1, 0, db_bytes(6.5))).is_err());
    assert!(l.send(&Request::set(0x36, 0x17, 1, db_bytes(12.5))).is_err());
    assert!(card.received().is_empty());
    assert_eq!(card.state().monitor_db(0x12), -128.0);
}

#[test]
fn unverified_codes_are_not_written_to_a_real_card() {
    let card = SimCard::new();
    let mut l = link(&card, WriteGate::VerifiedOnly);
    // Verified on the card or by the firmware code: monitor level, matrix,
    // a routing code, talkback, input polarity, a digital input code, the
    // function key, the clock selector and the optical mode.
    let ok = [
        Request::set(0x36, 0x12, 0, db_bytes(-40.0)),
        Request::set(0x3c, 1, 60, db_bytes(0.0)),
        Request::set(0x34, 6, 10, vec![0x12]),
        Request::set(0x36, 7, 0, vec![1]),
        Request::set(0x0b, 0x0d, 3, vec![1]),
        Request::set(0x34, 6, 10, vec![0x08]),
        Request::set(0x36, 0x10, 0, (-1i16).to_le_bytes().to_vec()),
        Request::set(0x28, 1, 0, vec![1]),
        Request::set(0x01, 0, 0, vec![1, 0, 0, 0]),
    ];
    for r in &ok {
        assert!(l.send(r).is_ok(), "{r}");
    }
    // Not verified: the codes that are not inputs and "no source".
    for r in [Request::set(0x34, 6, 10, vec![0x10]), Request::set(0x33, 6, 0, vec![0x11]), Request::set(0x34, 6, 10, vec![0xff])] {
        assert_eq!(l.send(&r), Err(LinkError::Refused(Refusal::NotVerified)), "{r}");
    }
    assert_eq!(card.received().len(), ok.len());
    // The lab can let one confirmed request through, once.
    let r = Request::set(0x34, 6, 10, vec![0x10]);
    l.allow_unverified_once(r.clone());
    assert!(l.send(&r).is_ok());
    assert!(l.send(&r).is_err());
}

#[test]
fn the_simulator_gate_still_holds_the_safe_list() {
    let card = SimCard::new();
    let mut l = link(&card, WriteGate::Simulated);
    assert!(l.send(&Request::set(0x36, 0x15, 0, vec![1])).is_ok());
    assert!(l.send(&Request::set(0x36, 7, 0, vec![2])).is_err());
}

type Script = Arc<Mutex<Vec<Result<Vec<u8>, UsbError>>>>;

struct Scripted(Script, Arc<Mutex<u32>>);

impl RawTransport for Scripted {
    fn control_in(&mut self, _: Setup) -> Result<Vec<u8>, UsbError> {
        *self.1.lock().unwrap() += 1;
        self.0.lock().unwrap().remove(0)
    }
    fn control_out(&mut self, _: Setup, _: &[u8]) -> Result<(), UsbError> {
        *self.1.lock().unwrap() += 1;
        self.0.lock().unwrap().remove(0).map(|_| ())
    }
}

#[test]
fn first_timeout_stops_everything_and_survives_a_restart() {
    let dir = std::env::temp_dir().join(format!("audient-desk-halt-{}", std::process::id()));
    let marker = dir.join("halted-009-010");
    let _ = std::fs::remove_file(&marker);
    let calls = Arc::new(Mutex::new(0));
    let script = Arc::new(Mutex::new(vec![Ok(vec![0x1b]), Err(UsbError::Timeout), Ok(vec![0])]));
    let mut l = Link::new(Box::new(Scripted(script, calls.clone())), profile(), Policy::Full).unwrap().with_halt_marker(marker.clone());
    assert!(l.send(&Request::get(0x33, 6, 0, 1)).is_ok());
    assert_eq!(l.send(&Request::get(0x33, 6, 1, 1)), Err(LinkError::Usb(UsbError::Timeout)));
    assert_eq!(l.send(&Request::get_mem(0x3c, 0, 32)), Err(LinkError::Refused(Refusal::Halted)));
    assert_eq!(*calls.lock().unwrap(), 2);
    // The reason, then what was sent before, oldest first.
    let record = std::fs::read_to_string(&marker).unwrap();
    let lines: Vec<&str> = record.lines().collect();
    assert_eq!(lines.len(), 3, "{record}");
    assert!(lines[0].starts_with("timeout on "), "{record}");
    assert!(lines[1].ends_with(" ok") && lines[2].ends_with(" timeout"), "{record}");

    // A new process on the same plug-in of the card starts stopped.
    let calls2 = Arc::new(Mutex::new(0));
    let mut l2 = Link::new(Box::new(Scripted(Arc::new(Mutex::new(vec![])), calls2.clone())), profile(), Policy::Full)
        .unwrap()
        .with_halt_marker(marker.clone());
    assert_eq!(l2.halted(), Some(lines[0]));
    assert_eq!(l2.send(&Request::get_mem(0x3c, 0, 32)), Err(LinkError::Refused(Refusal::Halted)));
    assert_eq!(*calls2.lock().unwrap(), 0);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn short_answer_and_stall_both_halt() {
    // An empty data stage is the zero-length hang seen from the host.
    let calls = Arc::new(Mutex::new(0));
    let script = Arc::new(Mutex::new(vec![Ok(vec![])]));
    let mut l = Link::new(Box::new(Scripted(script, calls.clone())), profile(), Policy::Full).unwrap();
    assert_eq!(l.send(&Request::get(0x36, 0x12, 0, 2)), Err(LinkError::Short { want: 2, got: 0 }));
    assert!(l.halted().is_some());
    assert_eq!(l.send(&Request::get(0x36, 0x12, 0, 2)), Err(LinkError::Refused(Refusal::Halted)));
    assert_eq!(*calls.lock().unwrap(), 1);
    let calls = Arc::new(Mutex::new(0));
    let script = Arc::new(Mutex::new(vec![Err(UsbError::Stall)]));
    let mut l = Link::new(Box::new(Scripted(script, calls)), profile(), Policy::Full).unwrap();
    assert_eq!(l.send(&Request::get(0x36, 0x12, 0, 2)), Err(LinkError::Usb(UsbError::Stall)));
    assert!(l.halted().is_some());
}

#[test]
fn a_confirmation_never_reaches_clock_rate_or_optical() {
    let card = SimCard::new();
    let mut l = link(&card, WriteGate::VerifiedOnly);
    // The lab refuses them whatever the profile says.
    for r in [
        Request::set(0x29, 1, 0, 48000u32.to_le_bytes().to_vec()),
        Request::set(0x28, 1, 0, vec![2]),
        Request::set(0x3e, 1, 0, vec![2]),
        Request::set(0x01, 0, 0, vec![1, 0, 0, 0]),
    ] {
        assert!(crate::lab::write(&mut l, r.clone(), true).is_err(), "{r}");
    }
    assert!(card.received().is_empty());
    // A confirmation does not widen their values, and the daemon's own
    // writes of the selector and the mode pass as verified codes.
    let r = Request::set(0x28, 1, 0, vec![3]);
    l.allow_unverified_once(r.clone());
    assert!(l.send(&r).is_err());
    assert!(l.send(&Request::set(0x28, 1, 0, vec![2])).is_ok());
    assert!(l.send(&Request::set(0x01, 0, 0, vec![0, 0, 0, 0])).is_ok());
}

#[test]
fn a_confirmation_lasts_one_request() {
    let card = SimCard::new();
    let mut l = link(&card, WriteGate::VerifiedOnly);
    let code = Request::set(0x34, 6, 10, vec![0x11]);
    l.allow_unverified_once(code.clone());
    l.send(&Request::get(0x36, 0x12, 0, 2)).unwrap();
    assert_eq!(l.send(&code), Err(LinkError::Refused(Refusal::NotVerified)));
    l.allow_unverified_once(code.clone());
    assert!(l.send(&code).is_ok());
}

#[test]
fn every_modelled_register_is_a_write_target() {
    let p = profile();
    let targets = super::write_targets(&p);
    for def in p.reg_defs() {
        let Some(r) = p.reg(def) else { continue };
        if r.writable {
            // Array registers (matrix, masters, routing) name their first
            // channel only; their targets list the channels in use.
            assert!(targets.iter().any(|t| t.unit == r.unit && t.cs == r.cs && !t.cns.is_empty()), "{:02x}/{:02x}/{}", r.unit, r.cs, r.cn);
        }
    }
}

#[test]
fn read_only_modes() {
    let card = SimCard::new();
    let mut l = Link::new(Box::new(card.transport()), profile(), Policy::MetersOnly).unwrap();
    assert!(l.send(&Request::get_mem(0x3c, 1, 12)).is_ok());
    assert_eq!(l.send(&Request::get(0x36, 0x12, 0, 2)), Err(LinkError::Refused(Refusal::MetersOnly)));
    assert_eq!(l.send(&Request::set(0x36, 0x12, 0, db_bytes(-40.0))), Err(LinkError::Refused(Refusal::MetersOnly)));
    let mut n = Link::new(Box::new(card.transport()), profile(), Policy::Nothing).unwrap();
    assert_eq!(n.send(&Request::get_mem(0x3c, 1, 12)), Err(LinkError::Refused(Refusal::NothingAllowed)));
    assert_eq!(card.received().len(), 1);
}

#[test]
fn write_targets_cover_the_known_shapes() {
    let p = profile();
    let t = write_targets(&p);
    let find = |unit, cs| t.iter().find(|x| x.unit == unit && x.cs == cs).unwrap();
    assert_eq!(find(0x0a, 2).cns, vec![5, 6]);
    assert_eq!(find(0x3c, 1).cns.len(), 96);
    assert_eq!(find(0x0c, 2).cns, vec![3, 4, 5, 6]);
    let main = t.iter().find(|x| x.unit == 0x0c && x.only.is_some()).unwrap();
    assert_eq!((main.cns.clone(), main.only.clone()), (vec![1, 2], Some(db_bytes(0.0))));
    assert_eq!(find(0x33, 6).cns, vec![0, 1, 2, 3, 4, 5]);
    assert_eq!(find(0x36, 0x17).cns, vec![1]);
    assert!(find(0x33, 6).routing);
}

#[test]
fn mains_master_takes_only_0_db_without_a_confirmation() {
    let card = SimCard::new();
    let mut l = link(&card, WriteGate::VerifiedOnly);
    assert!(l.send(&Request::set(0x0c, 2, 1, db_bytes(0.0))).is_ok());
    let lower = Request::set(0x0c, 2, 2, db_bytes(-20.0));
    assert_eq!(l.send(&lower), Err(LinkError::Refused(Refusal::NotVerified)));
    // The masters that are masters take any level in range.
    assert!(l.send(&Request::set(0x0c, 2, 3, db_bytes(-20.0))).is_ok());
    l.allow_unverified_once(lower.clone());
    assert!(l.send(&lower).is_ok(), "the lab's test of it, confirmed in the terminal");
}
