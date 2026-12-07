//! Tests on the real iD14 MKII. Off unless `AUDIENT_DESK_HW=1`; the daemon
//! must be stopped. Everything goes through the lab bench, so the safe list,
//! the verified-code gate and the halt-on-timeout rule apply as in the
//! daemon. The tone plays at −40 dBFS and record channel 11 (`0x34` CN 10)
//! is restored to `0x12` after every measurement.
//!
//! `card` plays into Computer 5–6 only and changes nothing anyone hears.
//! `audible` also plays into Computer 1–4 and writes the matrix, a bus
//! master and the monitor section, so the speakers play the tone: it also
//! needs `AUDIENT_DESK_HW_AUDIBLE=1` and someone at the interface.

use audient_desk::lab::{self, LoopConfig};
use audient_desk::protocol::{Request, bytes_i16, db_bytes};
use audient_desk::transport::Link;

fn enabled() -> bool {
    std::env::var_os("AUDIENT_DESK_HW").is_some_and(|v| v == "1")
}

fn audible_enabled() -> bool {
    enabled() && std::env::var_os("AUDIENT_DESK_HW_AUDIBLE").is_some_and(|v| v == "1")
}

fn read(link: &mut Link, unit: u8, cs: u8, cn: u8, len: u16) -> Vec<u8> {
    link.send(&Request::get(unit, cs, cn, len)).unwrap_or_else(|e| panic!("GET 0x{unit:02x} CS {cs} CN {cn}: {e}"))
}

fn write(link: &mut Link, unit: u8, cs: u8, cn: u8, data: Vec<u8>) {
    lab::write(link, Request::set(unit, cs, cn, data), false).unwrap_or_else(|e| panic!("SET 0x{unit:02x} CS {cs} CN {cn}: {e}"));
}

/// Tone level on record channel 11 with it switched to `code`.
fn tone(link: &mut Link, code: u8) -> f32 {
    lab::measure_code(link, code, &cfg(5), false).unwrap_or_else(|e| panic!("code 0x{code:02x}: {e}")).tone_db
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
    let probe = lab::RecordProbe::of(link.profile()).expect("the record probe");
    let carried = link.send(&probe.get()).expect("read the record probe");

    // Verified on hardware: the regression check of the bench itself.
    let m = lab::measure_code(link, 0x04, &cfg(5), false).expect("0x04");
    assert!((m.tone_db + 40.0).abs() < PASS_DB, "0x04 = Computer 5: {m:?}");

    // 0x05 is Computer 6 directly, and carries nothing of Computer 5.
    let m = lab::measure_code(link, 0x05, &cfg(6), true).expect("0x05");
    assert!((m.tone_db + 40.0).abs() < PASS_DB, "0x05 = Computer 6: {m:?}");
    let m = lab::measure_code(link, 0x05, &cfg(5), true).expect("0x05 against Computer 5");
    assert!(m.tone_db < SILENT_DB, "0x05 does not carry Computer 5: {m:?}");

    assert_eq!(link.send(&probe.get()).expect("read back the record probe"), carried);

    // Events: a host write of the value already stored raises no flag
    // (protocol §11). Alt trim is written with the value it has, so nothing
    // audible changes.
    lab::drain_events(link, 64).expect("drain");
    let trim = link.send(&Request::get(0x36, 0x17, 1, 2)).expect("read alt trim");
    let trim_db = f32::from(bytes_i16(&trim).unwrap()) / 256.0;
    assert!((-12.0..=6.0).contains(&trim_db), "alt trim {trim_db}");
    link.send(&Request::set(0x36, 0x17, 1, trim.clone())).expect("write alt trim");
    let flags = lab::drain_events(link, 64).expect("events");
    assert!(!flags.iter().any(|f| f[3] == 0x36 && f[0] == 0x17), "no alt trim flag in {flags:x?}");
    assert_eq!(link.send(&Request::get(0x36, 0x17, 1, 2)).expect("re-read"), trim);

    // Quieter's depth reads back truthfully; the value it has goes back.
    let depth = read(link, 0x36, 0x06, 0, 2);
    write(link, 0x36, 0x06, 0, depth.clone());
    assert_eq!(read(link, 0x36, 0x06, 0, 2), depth);

    // Every verified source code goes through the record probe: the card
    // takes it, keeps answering, and the probe comes back to what it carried.
    let p = bench.link.profile().clone();
    let link = &mut bench.link;
    for code in p.file.routing.codes.iter().map(|c| c.value).filter(|c| p.code_writable(*c)) {
        // What a mix carries depends on its sends; the card taking the
        // code and answering is the check. Digital silence is an answer.
        let m = lab::measure_code(link, code, &cfg(5), false).unwrap_or_else(|e| panic!("code 0x{code:02x}: {e}"));
        eprintln!("code 0x{code:02x}: tone {:.1} dBFS, rms {:.1} dBFS", m.tone_db, m.rms_db);
        assert_eq!(link.send(&probe.get()).expect("read back the record probe"), carried, "probe restored after 0x{code:02x}");
    }
}

/// Direct codes of Computer 1–4, matrix, bus master, monitor level, Quieter,
/// Mute speakers, polarity, cue solo and Mic 1 boost, each measured on the
/// record probe. Speakers play the tone at the end of the
/// chain; everything it changes goes back to what it read.
#[test]
fn audible() {
    if !audible_enabled() {
        eprintln!("audible hardware tests skipped; set AUDIENT_DESK_HW=1 and AUDIENT_DESK_HW_AUDIBLE=1 at the interface");
        return;
    }
    let mut bench = lab::open().expect("open the card");
    let link = &mut bench.link;
    // Computer 5 is matrix row 14; columns 0..5 are Main L/R, A L/R, B L/R.
    let cell = |col: u8| 6 * 14 + col;
    let (b_l, b_r, main_l, main_r) = (cell(4), cell(5), cell(0), cell(1));
    let cells: Vec<(u8, Vec<u8>)> = [b_l, b_r, main_l, main_r].iter().map(|&cn| (cn, read(link, 0x3c, 1, cn, 2))).collect();
    let masters: Vec<(u8, Vec<u8>)> = [5u8, 6].iter().map(|&cn| (cn, read(link, 0x0c, 2, cn, 2))).collect();
    let level = read(link, 0x36, 0x12, 0, 2);
    let (cut0, dim0) = (read(link, 0x36, 0x04, 0, 1), read(link, 0x36, 0x05, 0, 1));
    let (mono0, pol0) = (read(link, 0x36, 0x00, 0, 1), read(link, 0x36, 0x03, 0, 1));
    let solo0 = read(link, 0x36, 0x15, 0, 1);
    let (a_l, gain1) = (cell(2), read(link, 0x0b, 0x0b, 1, 2));
    let a_cell = read(link, 0x3c, 1, a_l, 2);
    let a_masters: Vec<(u8, Vec<u8>)> = [3u8, 4].iter().map(|&cn| (cn, read(link, 0x0c, 2, cn, 2))).collect();
    let depth = f32::from(bytes_i16(&read(link, 0x36, 0x06, 0, 2)).unwrap()) / 256.0;

    // A failed check must not leave the speakers at −20 dB or a mix
    // changed: everything read above goes back whatever happens.
    let checks = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // Codes 0x00..0x03 are Computer 1..4 directly. Computer 1–2 is in
        // Main mix, so the speakers play this tone.
        for k in 1..=4u8 {
            let m = lab::measure_code(link, k - 1, &cfg(usize::from(k)), false).unwrap_or_else(|e| panic!("0x{:02x}: {e}", k - 1));
            assert!((m.tone_db + 40.0).abs() < PASS_DB, "0x{:02x} = Computer {k}: {m:?}", k - 1);
        }

        // Matrix and Mix B's master: Computer 5 at 0 dB into B left only.
        write(link, 0x3c, 1, b_l, db_bytes(0.0));
        write(link, 0x3c, 1, b_r, db_bytes(-128.0));
        for (cn, _) in &masters {
            write(link, 0x0c, 2, *cn, db_bytes(0.0));
        }
        let on = tone(link, 0x16);
        assert!((on + 40.0).abs() < PASS_DB, "Computer 5 → Mix B left: {on}");
        write(link, 0x0c, 2, 5, db_bytes(-12.0));
        let lower = tone(link, 0x16);
        assert!((lower - on + 12.0).abs() < PASS_DB, "Mix B master −12 dB: {lower} after {on}");
        write(link, 0x3c, 1, b_l, db_bytes(-128.0));
        assert!(tone(link, 0x16) < SILENT_DB, "the send closed");

        // Monitor section on the speakers' right feed (0x1c), Main mix right.
        write(link, 0x3c, 1, main_r, db_bytes(0.0));
        write(link, 0x36, 0x12, 0, db_bytes(-20.0));
        assert_eq!(read(link, 0x36, 0x12, 0, 2), db_bytes(-20.0), "monitor level reads back");
        let speakers = tone(link, 0x1c);
        assert!((speakers + 60.0).abs() < 1.5, "−40 dBFS through −20 dB: {speakers}");
        write(link, 0x36, 0x05, 0, vec![1]);
        let quieter = tone(link, 0x1c);
        write(link, 0x36, 0x05, 0, vec![0]);
        assert!((quieter - speakers - depth).abs() < 1.5, "Quieter by {depth} dB: {quieter} after {speakers}");
        write(link, 0x36, 0x04, 0, vec![1]);
        let cut = tone(link, 0x1c);
        write(link, 0x36, 0x04, 0, vec![0]);
        assert!(cut < SILENT_DB, "Mute speakers: {cut}");

        // Polarity plays (L−R)/2 on both speakers: the tone in Main R only
        // comes out 6 dB lower on the left as well.
        write(link, 0x36, 0x03, 0, vec![1]);
        let (pl, pr) = (tone(link, 0x1b), tone(link, 0x1c));
        write(link, 0x36, 0x03, 0, pol0.clone());
        assert!((pl - speakers + 6.0).abs() < 1.5 && (pr - speakers + 6.0).abs() < 1.5, "polarity: {pl}/{pr} after {speakers}");
        write(link, 0x3c, 1, main_r, db_bytes(-128.0));

        // Cue solo A puts Mix A on the speakers.
        write(link, 0x3c, 1, a_l, db_bytes(0.0));
        for cn in [3u8, 4] {
            write(link, 0x0c, 2, cn, db_bytes(0.0));
        }
        write(link, 0x36, 0x15, 0, vec![1]);
        let solo = tone(link, 0x1b);
        write(link, 0x36, 0x15, 0, solo0.clone());
        assert!((solo + 60.0).abs() < 1.5, "cue solo A on the speakers: {solo}");

        // +10 dB boost raises Mic 1's noise floor by 10 dB.
        let noise = lab::measure_code(link, 0x06, &cfg(5), false).expect("mic 1").rms_db;
        write(link, 0x0b, 0x0b, 1, db_bytes(10.0));
        let boosted = lab::measure_code(link, 0x06, &cfg(5), false).expect("mic 1 boosted").rms_db;
        write(link, 0x0b, 0x0b, 1, gain1.clone());
        assert!((boosted - noise - 10.0).abs() < 1.5, "Mic 1 boost: {boosted} after {noise}");
    }));

    // Muted while it goes back, and Mute speakers last, so that nothing
    // plays louder on the way back.
    write(link, 0x36, 0x04, 0, vec![1]);
    write(link, 0x36, 0x12, 0, level);
    for (cn, v) in cells {
        write(link, 0x3c, 1, cn, v);
    }
    for (cn, v) in masters {
        write(link, 0x0c, 2, cn, v);
    }
    write(link, 0x3c, 1, a_l, a_cell);
    for (cn, v) in a_masters {
        write(link, 0x0c, 2, cn, v);
    }
    write(link, 0x36, 0x15, 0, solo0);
    write(link, 0x36, 0x03, 0, pol0);
    write(link, 0x36, 0x00, 0, mono0);
    write(link, 0x0b, 0x0b, 1, gain1);
    write(link, 0x36, 0x05, 0, dim0);
    write(link, 0x36, 0x04, 0, cut0);
    if let Err(e) = checks {
        std::panic::resume_unwind(e);
    }
}
