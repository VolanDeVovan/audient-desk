//! `audient-desk lab`: protocol checks on the real card (spec §9). Every
//! request goes through the same [`Link`] as the daemon's.

use std::io::{Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use clap::Subcommand;

use crate::device::access;
use crate::profile::{self, Profile};
use crate::protocol::{Dir, Request, db_bytes, hex};
use crate::runtime::{self, Lock};
use crate::transport::usb::{self, CardInfo, UsbRaw};
use crate::transport::{Link, LinkError, Policy};

/// Raw PipeWire nodes of the card (spec §9).
pub const RAW_SINK: &str = "alsa_output.hw_iD14_0";
pub const RAW_SOURCE: &str = "alsa_input.hw_iD14_0";

/// The record channel switched to the code under test: the first
/// loop-back channel (record channel 11 of the iD14 MKII), which carries
/// no input of its own.
#[derive(Debug, Clone, Copy)]
pub struct RecordProbe {
    unit: u8,
    cs: u8,
    cn: u8,
}

impl RecordProbe {
    pub fn of(p: &Profile) -> Result<Self> {
        let reg = p.reg_opt(&p.file.routing.rec_reg).ok_or_else(|| anyhow!("this model has no record routing"))?;
        let [cn, _] = p.file.routing.rec.loopback_cn.ok_or_else(|| anyhow!("this model has no loop-back channel"))?;
        Ok(RecordProbe { unit: reg.unit, cs: reg.cs, cn })
    }

    /// The record channel, 0-based.
    pub fn channel(&self) -> usize {
        usize::from(self.cn)
    }

    pub fn get(&self) -> Request {
        Request::get(self.unit, self.cs, self.cn, 1)
    }

    pub fn set(&self, code: u8) -> Request {
        Request::set(self.unit, self.cs, self.cn, vec![code])
    }
}

pub struct Bench {
    pub link: Link,
    _lock: Lock,
}

/// Open the one iD14 MKII on the bus for lab work.
pub fn open() -> Result<Bench> {
    let lock = Lock::try_acquire()?.ok_or_else(|| anyhow!("the daemon or another lab run holds the card; stop it first"))?;
    let cards: Vec<CardInfo> = usb::enumerate()?.into_iter().filter(|c| profile::for_usb(c.vendor, c.product).is_some()).collect();
    runtime::clear_stale_halt_markers(&cards.iter().map(CardInfo::instance).collect::<Vec<_>>());
    let info = match cards.as_slice() {
        [one] => one.clone(),
        [] => bail!("no supported interface found"),
        _ => bail!("more than one interface; lab works with one"),
    };
    let profile = profile::for_usb(info.vendor, info.product).unwrap();
    let (standing, policy) = access::decide(&profile, &info);
    if policy != Policy::Full {
        eprintln!("standing: {standing:?}; lab follows the same policy ({policy:?})");
    }
    let raw = UsbRaw::open(&info, profile.interface()).context("opening the DFU interface")?;
    let link = Link::new(Box::new(raw), profile, policy).with_halt_marker(runtime::halt_marker(&info.instance()));
    if let Some(why) = link.halted() {
        bail!("this card stopped responding earlier ({why}); replug its USB cable");
    }
    eprintln!("If the card stops responding, the cure is to replug its USB cable.");
    Ok(Bench { link, _lock: lock })
}

/// Every GET of the safe list once, except the event read, which takes the
/// flag it returns.
pub fn probe_requests(profile: &Profile) -> Vec<Request> {
    let events = profile.file.events.as_ref().and_then(|e| Some((profile.unit(&e.unit)?, e.cs)));
    let mut out = Vec::new();
    for row in profile.safe.rows() {
        for &cs in &row.cs {
            for cn in row.cn.0..=row.cn.1 {
                match row.dir {
                    Dir::Get if events != Some((row.unit, cs)) => out.push(Request::get(row.unit, cs, cn, row.len)),
                    Dir::GetMem => out.push(Request::get_mem(row.unit, cn, row.len)),
                    _ => {}
                }
            }
        }
    }
    out
}

pub fn probe(link: &mut Link) -> Vec<(Request, Result<Vec<u8>, LinkError>)> {
    let reqs = probe_requests(&link.profile().clone());
    let mut out = Vec::new();
    for r in reqs {
        let res = link.send(&r);
        let stop = res.as_ref().is_err_and(|e| matches!(e, LinkError::Usb(_)));
        out.push((r, res));
        if stop {
            break;
        }
    }
    out
}

pub fn print_probe(results: &[(Request, Result<Vec<u8>, LinkError>)]) {
    for (r, res) in results {
        match res {
            Ok(d) => println!("{r:<44} {}", hex(d)),
            Err(e) => println!("{r:<44} ERROR {e}"),
        }
    }
}

/// System parameters whose flag reads like "no event" (protocol §11,
/// category 3 "others"): that many empty answers in a row mean empty.
const SILENT_FLAGS: usize = 8;

/// Read up to `max` event flags until the card reports none.
pub fn drain_events(link: &mut Link, max: usize) -> Result<Vec<[u8; 4]>> {
    let p = link.profile().clone();
    let ev = p.file.events.as_ref().ok_or_else(|| anyhow!("this model has no event read"))?;
    let read = Request::get(p.unit(&ev.unit).ok_or_else(|| anyhow!("no unit {}", ev.unit))?, ev.cs, 0, ev.len);
    let mut out = Vec::new();
    let mut empty = 0;
    for _ in 0..max {
        let d = link.send(&read)?;
        let ev = [d[0], d[1], d[2], d[3]];
        if ev[3] == 0xff {
            empty += 1;
            if empty > SILENT_FLAGS {
                break;
            }
            continue;
        }
        empty = 0;
        out.push(ev);
    }
    Ok(out)
}

/// Write one request; an unverified code needs `confirmed`. The clock, the
/// rate and the optical mode are never written from the lab, verified or
/// not (AGENTS.md rule 3).
pub fn write(link: &mut Link, req: Request, confirmed: bool) -> Result<()> {
    if link.profile().lab_never(&req) {
        bail!("{req}: the lab never writes the clock, the rate or the optical mode");
    }
    if let Err(crate::profile::Refusal::NotVerified) = link.check(&req) {
        if !confirmed {
            bail!("{req}: the profile does not mark this code as verified; confirm to send it");
        }
        link.allow_unverified_once(req.clone());
    }
    link.send(&req)?;
    Ok(())
}

/// Ask in the terminal before an unverified write.
pub fn confirm(question: &str) -> bool {
    eprint!("{question} Type yes to send: ");
    let _ = std::io::stderr().flush();
    let mut line = String::new();
    std::io::stdin().read_line(&mut line).is_ok() && line.trim() == "yes"
}

#[derive(Debug, Clone)]
pub struct LoopConfig {
    /// Playback channel of the tone, 0-based: 4 is Computer 5.
    pub tone_channel: usize,
    pub level_dbfs: f32,
    pub freq: f32,
    pub rate: u32,
}

impl Default for LoopConfig {
    fn default() -> Self {
        Self { tone_channel: 4, level_dbfs: -40.0, freq: 997.0, rate: 48000 }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Measure {
    /// Tone level on record channel 11, dBFS.
    pub tone_db: f32,
    /// Broadband RMS on record channel 11, dBFS.
    pub rms_db: f32,
    /// Sample peak on record channel 11.
    pub peak: f32,
}

/// Switch the record probe to `code`, play the tone, measure, restore.
/// The probe goes back to the code it had, also when the measurement fails.
pub fn measure_code(link: &mut Link, code: u8, cfg: &LoopConfig, confirmed: bool) -> Result<Measure> {
    // Ctrl-C or a TERM during the capture ends the capture, not the
    // process, so the restore below still goes out.
    let stop = Arc::new(AtomicBool::new(false));
    let ids: Vec<_> = [signal_hook::consts::SIGINT, signal_hook::consts::SIGTERM]
        .into_iter()
        .map(|s| signal_hook::flag::register(s, stop.clone()))
        .collect::<std::io::Result<_>>()?;
    let probe = RecordProbe::of(link.profile())?;
    let before = link.send(&probe.get()).context("reading the record probe")?;
    let result = write(link, probe.set(code), confirmed).and_then(|()| play_and_capture(cfg, &stop));
    let restore = link.send(&probe.set(before[0]));
    for id in ids {
        signal_hook::low_level::unregister(id);
    }
    let samples = result?;
    restore.with_context(|| format!("restoring the record probe to 0x{:02x}", before[0]))?;
    let probed: Vec<f32> = samples.iter().filter_map(|f| f.get(probe.channel()).copied()).collect();
    Ok(Measure {
        tone_db: goertzel_db(&probed, cfg.freq, cfg.rate as f32),
        rms_db: rms_db(&probed),
        peak: probed.iter().fold(0.0f32, |a, b| a.max(b.abs())),
    })
}

struct Kill(Child);
impl Drop for Kill {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Tone into the raw sink, all 12 record channels from the raw source.
/// Returns 0.5 s of frames after the tone settled.
pub fn play_and_capture(cfg: &LoopConfig, stop: &AtomicBool) -> Result<Vec<[f32; 12]>> {
    let rate = cfg.rate.to_string();
    let mut rec = Kill(
        Command::new("pw-cat")
            .args(["--record", "--target", RAW_SOURCE, "--rate", &rate, "--channels", "12", "--format", "f32", "--raw"])
            .args(["--channel-map", "AUX0,AUX1,AUX2,AUX3,AUX4,AUX5,AUX6,AUX7,AUX8,AUX9,AUX10,AUX11", "-"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .context("starting pw-cat --record")?,
    );
    let mut play = Kill(
        Command::new("pw-cat")
            .args(["--playback", "--target", RAW_SINK, "--rate", &rate, "--channels", "6", "--format", "f32", "--raw"])
            .args(["--channel-map", "AUX0,AUX1,AUX2,AUX3,AUX4,AUX5", "-"])
            .stdin(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .context("starting pw-cat --playback")?,
    );
    let amp = 10f32.powf(cfg.level_dbfs / 20.0).min(0.1);
    let total = (cfg.rate as f32 * 1.6) as usize;
    let mut buf = Vec::with_capacity(total * 6 * 4);
    for n in 0..total {
        let v = amp * (2.0 * std::f32::consts::PI * cfg.freq * n as f32 / cfg.rate as f32).sin();
        for c in 0..6 {
            buf.extend_from_slice(&(if c == cfg.tone_channel { v } else { 0.0 }).to_le_bytes());
        }
    }
    let mut stdin = play.0.stdin.take().unwrap();
    let writer = std::thread::spawn(move || {
        let _ = stdin.write_all(&buf);
    });
    let mut out = rec.0.stdout.take().unwrap();
    let frame = 12 * 4;
    let skip = (cfg.rate as usize * 6 / 10) * frame;
    let want = (cfg.rate as usize / 2) * frame;
    // The read runs on its own thread: a capture that delivers nothing must
    // not block the restore. Killing pw-cat ends the read.
    let (tx, rx) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        let mut data = vec![0u8; skip + want];
        let r = out.read_exact(&mut data).map(|()| data);
        let _ = tx.send(r);
    });
    let start = Instant::now();
    let data = loop {
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(r) => break r.context("capture ended early")?,
            Err(_) if stop.load(Ordering::Relaxed) => bail!("interrupted"),
            Err(_) if start.elapsed() > Duration::from_secs(5) => bail!("capture timed out"),
            Err(_) => {}
        }
    };
    let _ = reader.join();
    drop(play);
    let _ = writer.join();
    Ok(data[skip..]
        .chunks_exact(frame)
        .map(|f| {
            let mut a = [0f32; 12];
            for (i, s) in f.chunks_exact(4).enumerate() {
                a[i] = f32::from_le_bytes(s.try_into().unwrap());
            }
            a
        })
        .collect())
}

/// Amplitude of `freq` in dBFS (a full-scale sine is 0 dB).
pub fn goertzel_db(x: &[f32], freq: f32, rate: f32) -> f32 {
    let w = 2.0 * std::f64::consts::PI * f64::from(freq) / f64::from(rate);
    let coeff = 2.0 * w.cos();
    let (mut s1, mut s2) = (0.0f64, 0.0f64);
    for &v in x {
        let s0 = f64::from(v) + coeff * s1 - s2;
        s2 = s1;
        s1 = s0;
    }
    let power = s1 * s1 + s2 * s2 - coeff * s1 * s2;
    let amp = 2.0 * power.max(0.0).sqrt() / x.len() as f64;
    if amp > 0.0 { (20.0 * amp.log10()) as f32 } else { f32::NEG_INFINITY }
}

pub fn rms_db(x: &[f32]) -> f32 {
    let ms = x.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / x.len().max(1) as f64;
    if ms > 0.0 { (10.0 * ms.log10()) as f32 } else { f32::NEG_INFINITY }
}

#[derive(Subcommand)]
pub enum LabCmd {
    /// Read every register of the safe list once.
    Probe,
    /// Read one register.
    Read { unit: String, cs: String, cn: String },
    /// Write one register; an unverified code is confirmed in the terminal.
    Write {
        unit: String,
        cs: String,
        cn: String,
        /// Bytes in hex (`1b`, `00fa`) or a level with `dB` (`-6dB`).
        value: String,
    },
    /// Read the event flags until none is left.
    Events,
    /// Closed loop: route record channel 11 to CODE and measure the tone.
    Loop {
        code: String,
        /// Playback channel of the tone, 1-based (5 is Computer 5).
        #[arg(long, default_value_t = 5)]
        channel: usize,
        #[arg(long, default_value_t = -40.0, allow_negative_numbers = true)]
        level: f32,
    },
}

fn num(s: &str) -> Result<u8> {
    Ok(match s.strip_prefix("0x") {
        Some(h) => u8::from_str_radix(h, 16)?,
        None => s.parse()?,
    })
}

fn value_bytes(s: &str) -> Result<Vec<u8>> {
    if let Some(db) = s.strip_suffix("dB").or_else(|| s.strip_suffix("db")) {
        return Ok(db_bytes(db.parse()?));
    }
    let h = s.trim_start_matches("0x");
    if !h.is_ascii() || !h.len().is_multiple_of(2) {
        bail!("hex value needs whole bytes");
    }
    (0..h.len()).step_by(2).map(|i| Ok(u8::from_str_radix(&h[i..i + 2], 16)?)).collect()
}

/// Run one `lab` command on the card.
pub fn run(cmd: LabCmd) -> Result<()> {
    let mut bench = open()?;
    let link = &mut bench.link;
    match cmd {
        LabCmd::Probe => print_probe(&probe(link)),
        LabCmd::Read { unit, cs, cn } => {
            let (unit, cs, cn) = (num(&unit)?, num(&cs)?, num(&cn)?);
            let len = link
                .profile()
                .safe
                .rows()
                .iter()
                .find(|r| r.dir == Dir::Get && r.unit == unit && r.cs.contains(&cs))
                .map(|r| r.len)
                .ok_or_else(|| anyhow!("not in the safe list"))?;
            println!("{}", hex(&link.send(&Request::get(unit, cs, cn, len))?));
        }
        LabCmd::Write { unit, cs, cn, value } => {
            let req = Request::set(num(&unit)?, num(&cs)?, num(&cn)?, value_bytes(&value)?);
            let confirmed = matches!(link.check(&req), Err(profile::Refusal::NotVerified)) && confirm(&format!("{req} is not verified."));
            write(link, req, confirmed)?;
        }
        LabCmd::Events => {
            for ev in drain_events(link, 64)? {
                println!("unit 0x{:02x} CS 0x{:02x} index {}", ev[3], ev[0], ev[1]);
            }
        }
        LabCmd::Loop { code, channel, level } => {
            let code = num(&code)?;
            // Computer 5–6 only, and quiet: nobody may hear the tone.
            if !(5..=6).contains(&channel) {
                bail!("the tone goes to Computer 5 or 6 only");
            }
            if level > -30.0 {
                bail!("the tone level is −30 dBFS or lower");
            }
            let cfg = LoopConfig { tone_channel: channel.saturating_sub(1), level_dbfs: level, ..Default::default() };
            let req = RecordProbe::of(link.profile())?.set(code);
            let confirmed =
                matches!(link.check(&req), Err(profile::Refusal::NotVerified)) && confirm(&format!("Code 0x{code:02x} is not verified."));
            let m = measure_code(link, code, &cfg, confirmed)?;
            println!("code 0x{code:02x}: tone {:.1} dBFS, rms {:.1} dBFS, peak {:.4}", m.tone_db, m.rms_db, m.peak);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn goertzel_reads_tone_level() {
        let rate = 48000.0;
        let a = 10f32.powf(-30.0 / 20.0);
        let x: Vec<f32> = (0..24000).map(|n| a * (2.0 * std::f32::consts::PI * 997.0 * n as f32 / rate).sin()).collect();
        assert!((goertzel_db(&x, 997.0, rate) + 30.0).abs() < 0.1);
        assert!(goertzel_db(&x, 2000.0, rate) < -80.0);
        assert_eq!(goertzel_db(&vec![0.0; 1000], 997.0, rate), f32::NEG_INFINITY);
    }

    #[test]
    fn probe_skips_the_event_read() {
        let p = profile::by_model("id14mk2").unwrap();
        let reqs = probe_requests(&p);
        assert!(!reqs.iter().any(|r| r.unit() == 0x3e && r.cs() == 6), "protocol §11: the event read");
        assert!(reqs.iter().all(|r| p.safe.check(r).is_ok()));
        assert!(reqs.iter().any(|r| r.dir() == Dir::GetMem));
    }
}
