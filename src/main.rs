use anyhow::{Result, bail};
use clap::{Parser, Subcommand};

use audient_desk::lab;
use audient_desk::protocol::{Request, db_bytes, hex};

#[derive(Parser)]
#[command(name = "audient-desk", version, about = "Driver daemon and mixer for Audient iD interfaces")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Protocol checks on the real card (spec §9).
    #[command(subcommand)]
    Lab(LabCmd),
}

#[derive(Subcommand)]
enum LabCmd {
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

fn main() -> Result<()> {
    tracing_subscriber::fmt().with_env_filter(tracing_subscriber::EnvFilter::from_default_env()).with_writer(std::io::stderr).init();
    let cli = Cli::parse();
    match cli.cmd {
        Cmd::Lab(cmd) => run_lab(cmd),
    }
}

fn run_lab(cmd: LabCmd) -> Result<()> {
    let mut bench = lab::open()?;
    let link = &mut bench.link;
    match cmd {
        LabCmd::Probe => lab::print_probe(&lab::probe(link)),
        LabCmd::Read { unit, cs, cn } => {
            let (unit, cs, cn) = (num(&unit)?, num(&cs)?, num(&cn)?);
            let len = link
                .profile()
                .safe
                .rows()
                .iter()
                .find(|r| r.dir == audient_desk::protocol::Dir::Get && r.unit == unit && r.cs.contains(&cs))
                .map(|r| r.len)
                .ok_or_else(|| anyhow::anyhow!("not in the safe list"))?;
            println!("{}", hex(&link.send(&Request::get(unit, cs, cn, len))?));
        }
        LabCmd::Write { unit, cs, cn, value } => {
            let req = Request::set(num(&unit)?, num(&cs)?, num(&cn)?, value_bytes(&value)?);
            let confirmed = matches!(link.check(&req), Err(audient_desk::profile::Refusal::NotVerified))
                && lab::confirm(&format!("{req} is not verified on hardware."));
            lab::write(link, req, confirmed)?;
        }
        LabCmd::Events => {
            for ev in lab::drain_events(link, 64)? {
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
            let cfg = lab::LoopConfig { tone_channel: channel.saturating_sub(1), level_dbfs: level, ..Default::default() };
            let req = Request::set(0x34, 6, lab::PROBE_CN, vec![code]);
            let confirmed = matches!(link.check(&req), Err(audient_desk::profile::Refusal::NotVerified))
                && lab::confirm(&format!("Code 0x{code:02x} is not verified on hardware."));
            let m = lab::measure_code(link, code, &cfg, confirmed)?;
            println!("code 0x{code:02x}: tone {:.1} dBFS, rms {:.1} dBFS, peak {:.4}", m.tone_db, m.rms_db, m.peak);
        }
    }
    Ok(())
}
