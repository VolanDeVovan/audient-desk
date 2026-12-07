use super::image::{self, Phase, pan_law, send_cells};
use super::ops::{Level, Op, OpError, apply};
use super::preset::{self, Preset, builtin};
use super::*;
use crate::profile::by_model;
use crate::protocol::{bytes_i16, db_bytes, i16_to_db};
use crate::sim::SimCard;
use crate::transport::{Link, Policy};
use std::sync::Arc;

fn p() -> Arc<Profile> {
    by_model("id14mk2").unwrap()
}

fn op(p: &Profile, d: &mut Desk, o: Op) {
    apply(p, d, &o).unwrap();
}

fn cell_db(img: &image::Image, cn: u8) -> f32 {
    i16_to_db(bytes_i16(img.get(0x3c, 1, cn).unwrap()).unwrap())
}

#[test]
fn pan_law_matches_the_app() {
    let (l, r) = pan_law(0.5);
    assert!((l + 6.02).abs() < 0.05 && (r + 6.02).abs() < 0.05, "{l} {r}");
    assert_eq!(pan_law(0.0), (0.0, OFF_DB));
    let (l, r) = pan_law(1.0);
    assert_eq!(l, OFF_DB);
    assert!(r.abs() < 1e-4);
    // Monotonic towards the side.
    assert!(pan_law(0.3).0 > pan_law(0.4).0);
}

#[test]
fn mono_input_pans_with_the_law_and_clamps_to_plus_six() {
    let p = p();
    let mut d = Desk::factory(&p);
    op(&p, &mut d, Op::SendLevel { input: "mic1".into(), mix: "main".into(), db: -10.0 });
    op(&p, &mut d, Op::SendPan { input: "mic1".into(), mix: "main".into(), pan: -0.3 });
    let (l, r) = send_cells(&d, &p, "mic1", 0);
    let (el, er) = pan_law(0.35);
    assert!((l - (-10.0 + el)).abs() < 1e-4 && (r - (-10.0 + er)).abs() < 1e-4);
    op(&p, &mut d, Op::SendLevel { input: "mic1".into(), mix: "main".into(), db: 6.0 });
    op(&p, &mut d, Op::SendPan { input: "mic1".into(), mix: "main".into(), pan: -1.0 });
    let img = image::build(&p, &d);
    assert_eq!(cell_db(&img, 0), 6.0);
    assert_eq!(cell_db(&img, 1), OFF_DB);
    // +20 dB is most likely a forgotten minus: refused, the send stays.
    assert!(apply(&p, &mut d, &Op::SendLevel { input: "mic1".into(), mix: "main".into(), db: 20.0 }).is_err());
    assert_eq!(cell_db(&image::build(&p, &d), 0), 6.0);
}

#[test]
fn stereo_pair_sends_left_to_left_and_balances() {
    let p = p();
    let mut d = Desk::factory(&p);
    let img = image::build(&p, &d);
    // Computer 1 row 10, Computer 2 row 11; Main columns 0/1.
    assert_eq!(cell_db(&img, 60), 0.0);
    assert_eq!(cell_db(&img, 61), OFF_DB);
    assert_eq!(cell_db(&img, 66), OFF_DB);
    assert_eq!(cell_db(&img, 67), 0.0);
    // The right input's fader is the pair's.
    op(&p, &mut d, Op::SendLevel { input: "computer2".into(), mix: "main".into(), db: -6.0 });
    let img = image::build(&p, &d);
    assert_eq!(cell_db(&img, 60), -6.0);
    assert_eq!(cell_db(&img, 67), -6.0);
    // Balance right: the left side drops, the right stays.
    op(&p, &mut d, Op::SendPan { input: "computer1".into(), mix: "main".into(), pan: 0.5 });
    let img = image::build(&p, &d);
    assert!(cell_db(&img, 60) < -7.0);
    assert_eq!(cell_db(&img, 67), -6.0);
}

#[test]
fn sum_to_mono_puts_both_sides_in_both_columns() {
    let p = p();
    let mut d = Desk::factory(&p);
    op(&p, &mut d, Op::SumToMono { pair: "computer12".into(), on: true });
    let img = image::build(&p, &d);
    for cn in [60, 61, 66, 67] {
        assert!((cell_db(&img, cn) + 6.02).abs() < 0.05, "cell {cn}");
    }
}

#[test]
fn unlinking_a_pair_keeps_the_sound() {
    let p = p();
    let mut d = Desk::factory(&p);
    let before = image::build(&p, &d);
    op(&p, &mut d, Op::Stereo { pair: "computer12".into(), on: false });
    let after = image::build(&p, &d);
    for cn in [60, 61, 66, 67] {
        assert_eq!(cell_db(&before, cn), cell_db(&after, cn), "cell {cn}");
    }
}

#[test]
fn mute_silences_every_mix_solo_only_main() {
    let p = p();
    let mut d = Desk::factory(&p);
    op(&p, &mut d, Op::SendLevel { input: "mic1".into(), mix: "a".into(), db: 0.0 });
    op(&p, &mut d, Op::SendLevel { input: "mic1".into(), mix: "main".into(), db: 0.0 });
    op(&p, &mut d, Op::Solo { input: "mic1".into(), on: true });
    let img = image::build(&p, &d);
    // Computer 1–2 drop out of Main, stay in A if they were there.
    assert_eq!(cell_db(&img, 60), OFF_DB);
    assert!(cell_db(&img, 0) > -7.0);
    op(&p, &mut d, Op::SendLevel { input: "computer1".into(), mix: "a".into(), db: 0.0 });
    assert_eq!(cell_db(&image::build(&p, &d), 62), 0.0, "solo leaves Mix A alone");
    op(&p, &mut d, Op::Mute { input: "mic1".into(), on: true });
    let img = image::build(&p, &d);
    for cn in 0..6 {
        assert_eq!(cell_db(&img, cn), OFF_DB, "muted mic1 col {cn}");
    }
}

#[test]
fn closed_pill_keeps_the_level() {
    let p = p();
    let mut d = Desk::factory(&p);
    op(&p, &mut d, Op::SendLevel { input: "mic1".into(), mix: "a".into(), db: -4.0 });
    op(&p, &mut d, Op::SendOn { input: "mic1".into(), mix: "a".into(), on: false });
    assert_eq!(cell_db(&image::build(&p, &d), 2), OFF_DB);
    op(&p, &mut d, Op::SendOn { input: "mic1".into(), mix: "a".into(), on: true });
    assert!(cell_db(&image::build(&p, &d), 2) > -11.0);
}

#[test]
fn main_master_stays_at_zero_and_cue_masters_follow() {
    let p = p();
    let mut d = Desk::factory(&p);
    assert!(apply(&p, &mut d, &Op::Master { mix: "main".into(), db: -10.0 }).is_err());
    op(&p, &mut d, Op::Master { mix: "a".into(), db: -20.0 });
    assert!(apply(&p, &mut d, &Op::Master { mix: "b".into(), db: 3.0 }).is_err());
    let img = image::build(&p, &d);
    let m = |cn| i16_to_db(bytes_i16(img.get(0x0c, 2, cn).unwrap()).unwrap());
    assert_eq!((m(1), m(2)), (0.0, 0.0));
    assert_eq!((m(3), m(4)), (-20.0, -20.0));
    assert_eq!((m(5), m(6)), (0.0, 0.0), "a master above 0 dB is refused");
}

#[test]
fn output_codes_follow_the_profile() {
    let p = p();
    let img = image::build(&p, &Desk::factory(&p));
    let r = |cn| img.get(0x33, 6, cn).unwrap()[0];
    // Main on speakers, alt and phones uses three different feeds.
    assert_eq!([r(0), r(1), r(2), r(3), r(4), r(5)], [0x1b, 0x1c, 0x1d, 0x1e, 0x1f, 0x20]);
    let rec = |cn| img.get(0x34, 6, cn).unwrap()[0];
    assert_eq!((0..12).map(rec).collect::<Vec<_>>(), [6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 0x12, 0x13]);
    assert_eq!(OutSource::Sides(Side::Mono("a".into()), Side::Mono("b".into())).codes(&p, "phones"), Some(vec![0x19, 0x1a]));
    assert_eq!(OutSource::Direct("computer56".into()).codes(&p, "speakers"), Some(vec![4, 5]));
    assert_eq!(OutSource::Mix("a".into()).codes(&p, "speakers"), Some(vec![0x14, 0x15]));
    // Each side its own source, on any output: Main keeps its own feed.
    let sides = OutSource::Sides(Side::Main, Side::Channel("computer1".into()));
    assert_eq!(sides.codes(&p, "speakers"), Some(vec![0x1b, 0x00]));
    assert_eq!(sides.codes(&p, "phones"), Some(vec![0x1f, 0x00]));
    // A side of Main mix is Main, not its mono sum; a mic is not a side.
    for bad in [Side::Mono("main".into()), Side::Channel("mic1".into())] {
        let src = OutSource::Sides(Side::Main, bad);
        assert!(apply(&p, &mut Desk::factory(&p), &Op::OutputSource { output: "speakers".into(), source: src, confirmed: true }).is_err());
    }
}

#[test]
fn bypassing_the_knob_needs_confirmation_and_lowers_the_master() {
    let p = p();
    let mut d = Desk::factory(&p);
    d.monitor.level = -30.0;
    let src = OutSource::Mix("a".into());
    let e = apply(&p, &mut d, &Op::OutputSource { output: "speakers".into(), source: src.clone(), confirmed: false });
    assert_eq!(e, Err(OpError::NeedsConfirm { output: "speakers".into(), lowers_master_to: Some(-30.0) }));
    assert_eq!(d.output("speakers").unwrap().source, OutSource::Mix("main".into()));
    op(&p, &mut d, Op::OutputSource { output: "speakers".into(), source: src.clone(), confirmed: true });
    assert_eq!(d.mixes[1].master, -30.0);
    // Headphones on Mix A do not bypass anything.
    let mut d = Desk::factory(&p);
    op(&p, &mut d, Op::OutputSource { output: "phones".into(), source: src, confirmed: false });
    assert_eq!(d.mixes[1].master, 0.0);
}

#[test]
fn restore_never_writes_volume() {
    let p = p();
    let mut d = Desk::factory(&p);
    d.monitor.level = 0.0;
    d.monitor.phones = 0.0;
    let reqs = image::build(&p, &d).full();
    assert!(!reqs.iter().any(|r| r.unit() == 0x36 && r.cs() == 0x12), "monitor level");
    assert!(!reqs.iter().any(|r| r.unit() == 0x0a && r.cs() == 2), "phones volume");
}

#[test]
fn full_write_follows_spec_order() {
    let p = p();
    let d = Desk::factory(&p);
    let img = image::build(&p, &d);
    let reqs = img.full();
    // Record routing, the monitor section and the inputs are written
    // before anything rises. Masters and Main's cells go to −∞ before the rest of the matrix and
    // come back after the routing.
    let faded: Vec<u8> = img.regs.iter().filter(|(_, (ph, _))| *ph == Phase::MatrixFaded).map(|(k, _)| k.cn).collect();
    assert_eq!(faded.len(), 32, "Main's two columns of 16 rows");
    let routed = reqs.iter().position(|r| r.unit() == 0x33).unwrap();
    let phase = |(i, r): (usize, &crate::protocol::Request)| match (r.unit(), r.cs()) {
        (0x36, 0x04) => 0,
        (0x0c, _) if r.data() == db_bytes(OFF_DB) => 1,
        (0x3c, _) if faded.contains(&r.cn()) && i < routed => 1,
        (0x3c, _) | (0x0c, _) if i < routed => 2,
        (0x33, _) => 3,
        (0x34, _) => 4,
        (0x0c, _) | (0x3c, _) => 6,
        // Phones unmute and Dim off last, like Mute speakers.
        (0x0a, 0x01) | (0x36, 0x05) => 7,
        _ => 5,
    };
    for cn in &faded {
        let at: Vec<&crate::protocol::Request> = reqs.iter().filter(|r| r.unit() == 0x3c && r.cn() == *cn).collect();
        assert_eq!(at.len(), 2);
        assert_eq!(at[0].data(), db_bytes(OFF_DB));
    }
    assert_eq!((reqs[0].unit(), reqs[0].cs(), reqs[0].data()), (0x36, 4, &[1][..]), "mute speakers first");
    let last = reqs.last().unwrap();
    assert_eq!((last.unit(), last.cs(), last.data()), (0x36, 4, &[0][..]), "mute speakers back last");
    let mid: Vec<i32> = reqs.iter().enumerate().skip(1).take(reqs.len() - 2).map(phase).collect();
    assert!(mid.windows(2).all(|w| w[0] <= w[1]), "{mid:?}");
    assert_eq!(reqs.iter().filter(|r| r.unit() == 0x36 && r.cs() == 4).count(), 2);
    let masters: Vec<&crate::protocol::Request> = reqs.iter().filter(|r| r.unit() == 0x0c).collect();
    assert_eq!(masters.len(), 10, "Main's two once at 0 dB, the cue masters off and back");
    assert_eq!(masters.iter().filter(|r| r.data() == db_bytes(OFF_DB)).count(), 4);
    // Polarity off puts back the mono it found: the desk's mono comes after.
    let at = |cs: u8| reqs.iter().position(|r| r.unit() == 0x36 && r.cs() == cs).unwrap();
    assert!(at(0x03) < at(0x00), "polarity before mono");
}

#[test]
fn the_image_is_what_the_simulated_card_plays() {
    // Write a desk into the simulator through the real Link and listen.
    let p = p();
    let card = SimCard::new();
    let mut link = Link::simulated(card.transport(), p.clone(), Policy::Full);
    let mut d = Desk::factory(&p);
    op(&p, &mut d, Op::SendLevel { input: "mic1".into(), mix: "a".into(), db: 0.0 });
    op(&p, &mut d, Op::OutputSource { output: "phones".into(), source: OutSource::Mix("a".into()), confirmed: false });
    for r in image::build(&p, &d).full() {
        link.send(&r).unwrap();
    }
    link.send(&image::phones_level(&p, -6.0)[0]).unwrap();
    link.send(&image::monitor_level(&p, -20.0).unwrap()).unwrap();
    card.tick();
    // Phones: Mix A carries mic1 (centre −6) at −6 phones volume.
    let g = card.gain(4, 0);
    assert!((20.0 * g.log10() + 12.0).abs() < 0.2, "{}", 20.0 * g.log10());
    // Speakers: Computer 1 at 0 dB through the monitor at −20.
    assert!((20.0 * card.gain(0, 10).log10() + 20.0).abs() < 0.1);
    assert_eq!(card.gain(0, 0), 0.0, "mic not in the speakers");
    assert_eq!(card.rec_gain(10, 10), 1.0, "loopback carries Main");
}

#[test]
fn preset_scope() {
    let p = p();
    let mut d = Desk::factory(&p);
    d.monitor.level = -20.0;
    let own = builtin(&p, "Own headphone mix").unwrap();
    op(&p, &mut d, Op::RenameInput { input: "mic1".into(), name: "MV7".into() });
    op(&p, &mut d, Op::Dim { on: true });
    let loaded = own.apply_to(&p, &d, true);
    assert_eq!(loaded.output("phones").unwrap().source, OutSource::Mix("a".into()));
    // Outside the preset: names, Quieter, volume.
    assert_eq!(loaded.inputs[0].name, "MV7");
    assert!(loaded.monitor.dim);
    assert_eq!(loaded.monitor.level, -20.0);
    assert!(!own.differs(&p, &loaded));
    let mut changed = loaded.clone();
    op(&p, &mut changed, Op::SendLevel { input: "mic1".into(), mix: "a".into(), db: -3.0 });
    assert!(own.differs(&p, &changed));
    // A name or a volume change is not a preset change.
    let mut renamed = loaded.clone();
    op(&p, &mut renamed, Op::RenameInput { input: "mic2".into(), name: "Guitar".into() });
    op(&p, &mut renamed, Op::MonitorLevel { db: -10.0 });
    assert!(!own.differs(&p, &renamed));
}

#[test]
fn loading_a_preset_that_bypasses_the_knob_lowers_the_master() {
    let p = p();
    let mut d = Desk::factory(&p);
    d.monitor.level = -40.0;
    let mut wild = d.clone();
    wild.outputs[0].source = OutSource::Mix("b".into());
    let preset = Preset::capture(&p, &wild, "wild");
    let loaded = preset.apply_to(&p, &d, true);
    assert_eq!(loaded.mixes[2].master, -40.0);
}

#[test]
fn builtins_exist_for_the_model() {
    let p = p();
    for name in super::preset::BUILTIN {
        assert!(builtin(&p, name).is_some(), "{name}");
    }
    assert_eq!(builtin(&p, "Call").unwrap().loopback, None);
}

#[test]
fn leaving_a_knob_bypassing_mix_moves_the_routing_before_raising_the_master() {
    let p = p();
    let mut d = Desk::factory(&p);
    d.monitor.level = -40.0;
    let before = d.clone();
    op(&p, &mut d, Op::OutputSource { output: "speakers".into(), source: OutSource::Mix("a".into()), confirmed: true });
    let on_a = image::build(&p, &d);
    let into = on_a.diff(&image::build(&p, &before));
    let master = |r: &crate::protocol::Request| r.unit() == 0x0c;
    let route = |r: &crate::protocol::Request| r.unit() == 0x33;
    // Going in, the master is lowered first.
    assert!(into.iter().position(master).unwrap() < into.iter().position(route).unwrap());
    // Coming back, the routing moves first and the master rises after.
    let back = image::build(&p, &before).diff(&on_a);
    assert!(back.iter().position(route).unwrap() < back.iter().position(master).unwrap());
}

#[test]
fn moving_a_bypassed_output_to_another_mix_starts_from_what_it_plays() {
    let p = p();
    let mut d = Desk::factory(&p);
    d.monitor.level = -40.0;
    op(&p, &mut d, Op::OutputSource { output: "speakers".into(), source: OutSource::Mix("a".into()), confirmed: true });
    assert_eq!(d.mixes[1].master, -40.0);
    // The knob does nothing to the speakers now.
    d.monitor.level = 0.0;
    let to_b = |confirmed| Op::OutputSource { output: "speakers".into(), source: OutSource::Mix("b".into()), confirmed };
    assert_eq!(apply(&p, &mut d, &to_b(false)), Err(OpError::NeedsConfirm { output: "speakers".into(), lowers_master_to: Some(-40.0) }));
    op(&p, &mut d, to_b(true));
    assert_eq!(d.mixes[2].master, -40.0);
}

#[test]
fn a_send_raised_with_its_master_lowered_goes_up_last() {
    let p = p();
    let mut d = Desk::factory(&p);
    op(&p, &mut d, Op::SendLevel { input: "mic1".into(), mix: "a".into(), db: -20.0 });
    let before = d.clone();
    op(&p, &mut d, Op::SendLevel { input: "mic1".into(), mix: "a".into(), db: 0.0 });
    op(&p, &mut d, Op::Master { mix: "a".into(), db: -20.0 });
    let w = image::build(&p, &d).diff(&image::build(&p, &before));
    let master = w.iter().position(|r| r.unit() == 0x0c).unwrap();
    let cell = w.iter().position(|r| r.unit() != 0x0c).unwrap();
    assert!(master < cell, "{w:?}");
}

#[test]
fn what_second_speakers_play_counts_their_trim_and_quieter() {
    let p = by_model("id14mk2").unwrap();
    let mut d = Desk::factory(&p);
    d.monitor.level = -20.0;
    d.monitor.alt = true;
    d.monitor.alt_trim = -12.0;
    assert_eq!(d.heard(&p, "alt"), -32.0);
    d.monitor.dim = true;
    d.monitor.dim_depth = -10.0;
    assert_eq!(d.heard(&p, "alt"), -42.0);
    assert_eq!(d.heard(&p, "speakers"), OFF_DB, "switched off");
    d.monitor.cut = true;
    assert_eq!(d.heard(&p, "alt"), OFF_DB);
}

#[test]
fn unlinking_a_pair_keeps_every_cell() {
    let p = p();
    for (pan, summed) in [-1.0, -0.6, 0.0, 0.3, 1.0].into_iter().flat_map(|x| [(x, false), (x, true)]) {
        let mut d = Desk::factory(&p);
        op(&p, &mut d, Op::SumToMono { pair: "computer12".into(), on: summed });
        op(&p, &mut d, Op::SendLevel { input: "computer1".into(), mix: "main".into(), db: -4.0 });
        op(&p, &mut d, Op::SendPan { input: "computer1".into(), mix: "main".into(), pan });
        let before = image::build(&p, &d);
        op(&p, &mut d, Op::Stereo { pair: "computer12".into(), on: false });
        let after = image::build(&p, &d);
        for (x, y) in before.full_unmuted().iter().zip(after.full_unmuted().iter()) {
            if x.unit() == 0x3c {
                assert_eq!((x.cn(), &x.data()), (y.cn(), &y.data()), "balance {pan}, summed {summed}");
            }
        }
    }
}

#[test]
fn every_first_run_desk_passes_the_daemons_check_and_a_bypass_does_not() {
    use super::firstrun::{Connected, HearSelf, desk};
    let p = p();
    for hear in [HearSelf::OwnMix, HearSelf::MicEverywhere, HearSelf::OnlyComputer] {
        for (speakers, second, phones) in [(true, true, true), (true, false, false), (false, true, true), (false, false, true)] {
            let conn = Connected { speakers, second_speakers: second, headphones: phones, mics: vec![("mic1".into(), "Voice".into())] };
            let mut d = desk(&p, &conn, hear);
            assert!(ops::check_first_run(&p, &mut d).is_ok());
        }
    }
    let conn = Connected { speakers: true, second_speakers: false, headphones: true, mics: vec![] };
    let mut d = desk(&p, &conn, HearSelf::OwnMix);
    d.mixes[1].master = 20.0;
    ops::check_first_run(&p, &mut d).unwrap();
    assert_eq!(d.mixes[1].master, 0.0, "levels are held to their range");
    let sp = d.outputs.iter().position(|o| o.key == "speakers").unwrap();
    d.outputs[sp].source = OutSource::Direct("computer12".into());
    assert!(ops::check_first_run(&p, &mut d).is_err(), "no first run past the knob");
}

#[test]
fn what_makes_quieter_is_written_first_and_louder_last() {
    let p = p();
    let mut d = Desk::factory(&p);
    d.monitor.dim = true;
    d.monitor.phones_mute = true;
    let reqs = image::build(&p, &d).full();
    let first_matrix = reqs.iter().position(|r| r.unit() == 0x3c).unwrap();
    let at = |unit: u8, cs: u8| reqs.iter().position(|r| r.unit() == unit && r.cs() == cs).unwrap();
    assert!(at(0x36, 0x05) < first_matrix && at(0x0a, 0x01) < first_matrix);
    d.monitor.dim = false;
    d.monitor.phones_mute = false;
    let reqs = image::build(&p, &d).full();
    let last_master = reqs.iter().rposition(|r| r.unit() == 0x0c).unwrap();
    let at = |unit: u8, cs: u8| reqs.iter().position(|r| r.unit() == unit && r.cs() == cs).unwrap();
    assert!(at(0x36, 0x05) > last_master && at(0x0a, 0x01) > last_master);
}

#[test]
fn mics_only_leaves_the_loopback_channels_as_they_were() {
    // Writing Main there would play it into a recording before PipeWire
    // mutes the node (spec §7).
    let p = p();
    let mut d = Desk::factory(&p);
    op(&p, &mut d, Op::Loopback { mix: Some("a".into()) });
    let old = image::build(&p, &d);
    op(&p, &mut d, Op::Loopback { mix: None });
    assert!(image::build_over(&p, &d, Some(&old)).diff(&old).iter().all(|r| r.unit() != 0x34));
    // With nothing written before, the channels carry Main.
    assert_eq!(image::build_over(&p, &d, None).get(0x34, 6, 10), Some(&[0x12][..]));
}

#[test]
fn listen_never_passes_through_the_sum() {
    // Stereo to Left: the mode before mono. Left to Stereo: mono off first.
    let p = p();
    let mut d = Desk::factory(&p);
    let old = image::build(&p, &d);
    op(&p, &mut d, Op::Listen { mode: Listen::Left });
    let reqs = image::build(&p, &d).diff(&old);
    let at = |reqs: &[crate::protocol::Request], cs: u8| reqs.iter().position(|r| r.unit() == 0x36 && r.cs() == cs).unwrap();
    assert!(at(&reqs, 1) < at(&reqs, 0));
    let old = image::build(&p, &d);
    op(&p, &mut d, Op::Listen { mode: Listen::Stereo });
    let reqs = image::build(&p, &d).diff(&old);
    assert!(at(&reqs, 0) < at(&reqs, 1));
}

#[test]
fn minus_infinity_on_a_closed_send_keeps_it_closed_and_its_level() {
    // A wheel or key down over a closed send publishes −∞.
    let p = p();
    let mut d = Desk::factory(&p);
    op(&p, &mut d, Op::SendLevel { input: "mic1".into(), mix: "a".into(), db: -6.0 });
    op(&p, &mut d, Op::SendOn { input: "mic1".into(), mix: "a".into(), on: false });
    op(&p, &mut d, Op::SendLevel { input: "mic1".into(), mix: "a".into(), db: OFF_DB });
    let s = d.inputs[d.input_idx("mic1").unwrap()].sends[1];
    assert_eq!((s.on, s.level), (false, -6.0));
}

/// What the window offers on the real card: the controls whose writes are
/// verified, and not those the daemon would refuse.
#[test]
fn the_window_offers_only_verified_writes() {
    let p = p();
    let d = Desk::factory(&p);
    let ok = |p: &Profile, o: Op| image::op_verified(p, &d, &o);
    for o in [
        Op::SendLevel { input: "mic1".into(), mix: "main".into(), db: -6.0 },
        Op::Boost { input: "mic1".into(), on: true },
        Op::Dim { on: true },
        Op::Talkback { on: true },
        Op::Polarity { input: "mic1".into(), on: true },
        Op::OpticalMode { mode: Optical::Spdif },
    ] {
        assert!(ok(&p, o.clone()), "{o:?}");
    }
    // A profile where talkback is not verified offers no Talk button.
    let verified = ", verified = { date = \"2026-12-06\", method = \"firmware\" }";
    let text: String = include_str!("../profile/id14mk2.toml")
        .lines()
        .map(|l| if l.starts_with("talkback = ") { l.replace(verified, "") } else { l.to_string() })
        .collect::<Vec<_>>()
        .join("\n");
    let unverified = Profile::parse("t", &text).unwrap();
    assert!(!ok(&unverified, Op::Talkback { on: true }));
    // No change, nothing to write.
    assert!(ok(&unverified, Op::OpticalMode { mode: d.optical }));
}

#[test]
fn every_listen_mode_maps_to_registers_and_back() {
    for l in Listen::ALL {
        let (pol, mono, mode) = l.registers();
        assert_eq!(Listen::from_registers(pol, mono, mode), l);
    }
}

#[test]
fn a_polarity_change_writes_mono_and_its_mode_again() {
    // Polarity off puts back the mono it saved (protocol §9): leaving
    // Difference for Mono must still write mono on after polarity off.
    let p = p();
    let mut d = Desk::factory(&p);
    d.monitor.listen = Listen::Difference;
    let old = image::build(&p, &d);
    d.monitor.listen = Listen::Mono;
    let reqs = image::build(&p, &d).diff(&old);
    let at = |cs: u8| reqs.iter().position(|r| r.unit() == 0x36 && r.cs() == cs);
    let (pol, mono, mode) = (at(3).unwrap(), at(0).unwrap(), at(1).unwrap());
    assert!(pol < mono && pol < mode, "{reqs:?}");
    // No polarity change: nothing about mono is sent.
    let same = image::build(&p, &d).diff(&image::build(&p, &d));
    assert!(same.is_empty());
}

#[test]
fn talk_turns_quieter_on_in_the_image() {
    let p = p();
    let mut d = Desk::factory(&p);
    apply(&p, &mut d, &Op::Talkback { on: true }).unwrap();
    let img = image::build(&p, &d);
    assert_eq!(img.get(0x36, 5, 0).unwrap(), &vec![1]);
    assert!(!d.monitor.dim, "the model keeps the user's Quieter");
    // The talkback source goes out before Talk.
    let reqs = img.full_unmuted();
    let at = |cs: u8| reqs.iter().position(|r| r.unit() == 0x36 && r.cs() == cs).unwrap();
    assert!(at(8) < at(7));
}

#[test]
fn a_mix_solo_is_exclusive_and_not_an_undo_record() {
    let p = p();
    let mut d = Desk::factory(&p);
    apply(&p, &mut d, &Op::Solo { input: "mic1".into(), on: true }).unwrap();
    apply(&p, &mut d, &Op::MixSolo { mix: Some("b".into()) }).unwrap();
    assert!(d.inputs.iter().all(|i| !i.solo));
    assert_eq!(image::build(&p, &d).get(0x36, 0x15, 0).unwrap(), &vec![2]);
    assert!(apply(&p, &mut d, &Op::MixSolo { mix: Some("main".into()) }).is_err());
    assert!(Op::MixSolo { mix: None }.is_momentary());
    assert!(Op::Talkback { on: true }.is_momentary());
}

#[test]
fn solo_only_leaves_one_input_soloed() {
    let p = p();
    let mut d = Desk::factory(&p);
    apply(&p, &mut d, &Op::Solo { input: "mic1".into(), on: true }).unwrap();
    apply(&p, &mut d, &Op::SoloOnly { input: "mic2".into() }).unwrap();
    let soloed: Vec<_> = d.inputs.iter().filter(|i| i.solo).map(|i| i.key.as_str()).collect();
    assert!(soloed.contains(&"mic2") && !soloed.contains(&"mic1"), "{soloed:?}");
}

#[test]
fn a_preset_of_another_schema_is_refused() {
    let p = p();
    let text = toml::to_string(&Preset::capture(&p, &Desk::factory(&p), "one")).unwrap();
    assert_eq!(Preset::parse(&text).unwrap().schema, preset::SCHEMA);
    assert!(Preset::parse(&text.replace("schema = 1", "schema = 9")).is_err());
}

#[test]
fn a_preset_that_unmutes_the_speakers_asks_first() {
    let p = p();
    let mut d = Desk::factory(&p);
    let x = Preset::capture(&p, &d, "open");
    d.monitor.cut = true;
    assert_eq!(x.needs_confirm(&p, &d), Some(preset::Confirm::Unmute));
    assert!(x.apply_to(&p, &d, false).monitor.cut);
    assert!(!x.apply_to(&p, &d, true).monitor.cut);
    // Quieter or Mute speakers do not light the "changed" mark.
    assert!(!x.differs(&p, &d));
}

#[test]
fn a_side_on_a_computer_channel_past_the_knob_keeps_the_old_source() {
    let p = p();
    let before = Desk::factory(&p);
    let mut d = before.clone();
    d.outputs.iter_mut().find(|o| o.key == "speakers").unwrap().source = OutSource::Sides(Side::Main, Side::Channel("computer1".into()));
    d.guard_bypass(&p, &before);
    assert_eq!(d.output("speakers").unwrap().source, before.output("speakers").unwrap().source);
}

#[test]
fn apps_record_a_mix_or_a_computer_pair() {
    let p = p();
    let mut d = Desk::factory(&p);
    op(&p, &mut d, Op::Loopback { mix: Some("b".into()) });
    let codes = p.rec_codes(d.loopback.as_deref());
    assert_eq!((codes[10], codes[11]), (Some(0x16), Some(0x17)));
    op(&p, &mut d, Op::Loopback { mix: Some("computer34".into()) });
    let want = p.computer_pair_codes("computer34").unwrap();
    let codes = p.rec_codes(d.loopback.as_deref());
    assert_eq!((codes[10], codes[11]), (Some(want[0]), Some(want[1])));
    assert_eq!(d.source_name("computer34"), "Computer 3–4");
    // A hardware pair is no source of the recording.
    assert!(apply(&p, &mut d, &Op::Loopback { mix: Some("mics".into()) }).is_err());
}

#[test]
fn a_preset_keeps_apps_recording_a_computer_pair() {
    let p = p();
    let mut d = Desk::factory(&p);
    op(&p, &mut d, Op::Loopback { mix: Some("computer12".into()) });
    let saved = Preset::capture(&p, &d, "rec");
    op(&p, &mut d, Op::Loopback { mix: Some("a".into()) });
    let d = saved.apply_to(&p, &d, false);
    assert_eq!(d.loopback.as_deref(), Some("computer12"));
    assert!(!saved.differs(&p, &d));
}

#[test]
fn boost_on_a_linked_pair_takes_both_sides() {
    let p = p();
    let mut d = Desk::factory(&p);
    op(&p, &mut d, Op::Stereo { pair: "mics".into(), on: true });
    op(&p, &mut d, Op::Boost { input: "mic1".into(), on: true });
    assert!(d.inputs[d.input_idx("mic1").unwrap()].boost && d.inputs[d.input_idx("mic2").unwrap()].boost);
}

#[test]
fn main_master_is_only_ever_written_at_zero() {
    let p = p();
    let img = image::build(&p, &Desk::factory(&p));
    let reg = p.reg_opt(&p.file.bus_master).unwrap();
    for r in img.full_unmuted() {
        if (r.unit(), r.cs()) == (reg.unit, reg.cs) && (r.cn() == 1 || r.cn() == 2) {
            assert_eq!(r.data(), db_bytes(0.0));
        }
    }
}

#[test]
fn a_step_moves_any_level_within_its_limits() {
    let p = p();
    let mut d = Desk::factory(&p);
    let step = |d: &mut Desk, level: Level, by: f32| apply(&p, d, &Op::Step { level, by }).unwrap();
    let send = || Level::Send { input: "mic1".into(), mix: "a".into() };
    // A closed send opens from silence, at −60 dB, not at the level it keeps.
    step(&mut d, send(), 3.0);
    assert_eq!(d.inputs[0].sends[1], Send::open(-60.0, 0.0));
    op(&p, &mut d, Op::SendLevel { input: "mic1".into(), mix: "a".into(), db: 4.0 });
    step(&mut d, send(), 5.0);
    assert_eq!(d.inputs[0].sends[1].level, SEND_MAX_DB, "a step stops at the top, it is not refused");
    step(&mut d, Level::Master { mix: "a".into() }, -10.0);
    assert_eq!(d.mixes[1].master, -10.0);
    assert!(apply(&p, &mut d, &Op::Step { level: Level::Master { mix: "main".into() }, by: -1.0 }).is_err());
    step(&mut d, Level::AltTrim, 20.0);
    assert_eq!(d.monitor.alt_trim, ALT_TRIM.1);
    // The history names a step by the level it reached.
    let r = Op::Step { level: Level::DimDepth, by: -3.0 }.resolve(&p, &d).unwrap();
    assert_eq!(r, Op::DimDepth { db: d.monitor.dim_depth - 3.0 });
    assert!(Op::Step { level: Level::Phones, by: 1.0 }.is_momentary());
    assert!(!Op::Step { level: send(), by: 1.0 }.is_momentary());
}
