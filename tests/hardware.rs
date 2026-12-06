//! Tests on the real iD14 MKII. Off unless `AUDIENT_DESK_HW=1`; the daemon
//! must be stopped. Everything goes through the lab bench, so the safe list,
//! the verified-code gate and the halt-on-timeout rule apply as in the
//! daemon. The tone plays into Computer 5–6 at −40 dBFS and record channel 11
//! (`0x34` CN 10) is restored to `0x12` after every measurement.

use audient_desk::lab::{self, LoopConfig};
use audient_desk::protocol::{Request, bytes_i16};

fn enabled() -> bool {
    std::env::var_os("AUDIENT_DESK_HW").is_some_and(|v| v == "1")
}

/// A tone this close to the played level passed unchanged.
const PASS_DB: f32 = 1.0;
/// Below this the channel carries no tone.
const SILENT_DB: f32 = -90.0;

fn cfg(computer: usize) -> LoopConfig {
    LoopConfig { tone_channel: computer - 1, level_dbfs: -40.0, ..Default::default() }
}

#[test]
fn card() {
    if !enabled() {
        eprintln!("hardware tests skipped; set AUDIENT_DESK_HW=1 with the daemon stopped");
        return;
    }
    let mut bench = lab::open().expect("open the card");
    let link = &mut bench.link;

    // Verified on hardware: the regression check of the bench itself.
    let m = lab::measure_code(link, 0x04, &cfg(5), false).expect("0x04");
    assert!((m.tone_db + 40.0).abs() < PASS_DB, "0x04 = Computer 5: {m:?}");

    // 0x05 is Computer 6 directly, and carries nothing of Computer 5.
    let m = lab::measure_code(link, 0x05, &cfg(6), true).expect("0x05");
    assert!((m.tone_db + 40.0).abs() < PASS_DB, "0x05 = Computer 6: {m:?}");
    let m = lab::measure_code(link, 0x05, &cfg(5), true).expect("0x05 against Computer 5");
    assert!(m.tone_db < SILENT_DB, "0x05 does not carry Computer 5: {m:?}");

    // 0xff, "no source" in the app, is not silence: a constant 0.25. This is
    // why the product never writes it (protocol §8).
    let m = lab::measure_code(link, 0xff, &cfg(5), true).expect("0xff");
    assert!(m.tone_db < -60.0 && (m.rms_db + 12.04).abs() < 0.1 && m.peak == 0.25, "0xff: {m:?}");

    let restored = link.send(&Request::get(0x34, 6, lab::PROBE_CN, 1)).expect("read back 0x34 CN 10");
    assert_eq!(restored, [lab::PROBE_RESTORE]);

    // Events: a host write of the value already stored raises no flag
    // (protocol §11). Alt trim is written with the value it has, so nothing
    // audible changes.
    lab::drain_events(link, 64).expect("drain");
    let trim = link.send(&Request::get(0x36, 0x17, 1, 2)).expect("read alt trim");
    let trim_db = f32::from(bytes_i16(&trim).unwrap()) / 256.0;
    assert!((-12.0..=12.0).contains(&trim_db), "alt trim {trim_db}");
    link.send(&Request::set(0x36, 0x17, 1, trim.clone())).expect("write alt trim");
    let flags = lab::drain_events(link, 64).expect("events");
    assert!(!flags.iter().any(|f| f[3] == 0x36 && f[0] == 0x17), "no alt trim flag in {flags:x?}");
    assert_eq!(link.send(&Request::get(0x36, 0x17, 1, 2)).expect("re-read"), trim);
}
