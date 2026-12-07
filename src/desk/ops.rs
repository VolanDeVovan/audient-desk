//! Changes to the desk. One user gesture is one [`Op`].

use serde::{Deserialize, Serialize};

use super::{ALT_TRIM, Clock, Desk, FKey, Listen, OFF_DB, Optical, Origin, OutSource, SEND_MAX_DB, Send, Side, fmt};
use crate::profile::{BusKind, InputKind, Profile};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Op {
    SendLevel {
        input: String,
        mix: String,
        db: f32,
    },
    SendPan {
        input: String,
        mix: String,
        pan: f32,
    },
    SendOn {
        input: String,
        mix: String,
        on: bool,
    },
    Mute {
        input: String,
        on: bool,
    },
    Solo {
        input: String,
        on: bool,
    },
    /// Solo this input alone: every other input solo goes off (Ctrl+click).
    SoloOnly {
        input: String,
    },
    /// Solo a cue mix on the speakers and the headphones, or none.
    MixSolo {
        mix: Option<String>,
    },
    Stereo {
        pair: String,
        on: bool,
    },
    SumToMono {
        pair: String,
        on: bool,
    },
    Master {
        mix: String,
        db: f32,
    },
    /// `confirmed` answers the "bypasses the volume knob" question.
    OutputSource {
        output: String,
        source: OutSource,
        confirmed: bool,
    },
    Loopback {
        mix: Option<String>,
    },
    MonitorLevel {
        db: f32,
    },
    PhonesLevel {
        db: f32,
    },
    PhonesMute {
        on: bool,
    },
    Dim {
        on: bool,
    },
    DimDepth {
        db: f32,
    },
    Cut {
        on: bool,
    },
    Alt {
        on: bool,
    },
    AltTrim {
        db: f32,
    },
    Listen {
        mode: Listen,
    },
    Talkback {
        on: bool,
    },
    TalkbackSource {
        input: Option<String>,
    },
    Polarity {
        input: String,
        on: bool,
    },
    Boost {
        input: String,
        on: bool,
    },
    FunctionKey {
        key: u8,
        mode: FKey,
    },
    OpticalMode {
        mode: Optical,
    },
    PreferredClock {
        clock: Clock,
    },
    RenameInput {
        input: String,
        name: String,
    },
    RenamePair {
        pair: String,
        name: String,
    },
    RenameMix {
        mix: String,
        name: String,
    },
    /// Copy every send of one mix into another ("Copy from Main mix").
    CopyMix {
        from: String,
        to: String,
    },
    Visible {
        output: String,
        on: bool,
    },
    /// A step of a level from what the daemon knows when it applies it,
    /// not from a client's copy, which may be behind the knob or another
    /// client. [`Op::resolve`] turns it into the absolute change.
    Step {
        level: Level,
        by: f32,
    },
}

/// A level a step moves.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    Speakers,
    Phones,
    Send { input: String, mix: String },
    Master { mix: String },
    DimDepth,
    AltTrim,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, thiserror::Error)]
#[serde(rename_all = "snake_case")]
pub enum OpError {
    #[error("unknown {what} {key}")]
    Unknown { what: String, key: String },
    #[error("{output} will bypass the volume knob; confirm first")]
    NeedsConfirm { output: String, lowers_master_to: Option<f32> },
    #[error("{0}")]
    Invalid(String),
}

fn unknown(what: &str, key: &str) -> OpError {
    OpError::Unknown { what: what.into(), key: key.into() }
}

impl Op {
    /// Volume belongs to the knob: such changes are not undo records.
    pub fn is_volume(&self) -> bool {
        matches!(self, Op::MonitorLevel { .. } | Op::PhonesLevel { .. } | Op::Step { level: Level::Speakers | Level::Phones, .. })
    }

    /// Not an undo record either: Talk and a mix solo last until switched
    /// off, like a button held (spec §5.5).
    pub fn is_momentary(&self) -> bool {
        self.is_volume() || matches!(self, Op::Talkback { .. } | Op::MixSolo { .. })
    }

    /// Ops a drag sends many of: the control they move. Consecutive ones on
    /// the same control make one undo record (spec §5.5).
    pub fn gesture(&self) -> Option<String> {
        match self {
            Op::SendLevel { input, mix, .. } => Some(format!("level {input} {mix}")),
            Op::SendPan { input, mix, .. } => Some(format!("pan {input} {mix}")),
            Op::Master { mix, .. } => Some(format!("master {mix}")),
            Op::DimDepth { .. } => Some("dim depth".into()),
            Op::AltTrim { .. } => Some("alt trim".into()),
            _ => None,
        }
    }

    /// Text for the history list.
    pub fn describe(&self) -> String {
        match self {
            Op::SendLevel { input, mix, db } => format!("{input} in {mix}: {}", fmt::db(*db)),
            Op::SendPan { input, mix, pan } => format!("{input} pan in {mix}: {}", fmt::pan(*pan)),
            Op::Master { mix, db } => format!("{mix} master: {}", fmt::db(*db)),
            Op::OutputSource { output, .. } => format!("{output} source"),
            Op::SendOn { input, mix, on } => format!("{input} in {mix}: {}", on_off(*on)),
            Op::Mute { input, on } => format!("{input} mute: {}", on_off(*on)),
            Op::Solo { input, on } => format!("{input} solo: {}", on_off(*on)),
            Op::SoloOnly { input } => format!("Solo {input} alone"),
            Op::MixSolo { mix } => format!("Mix solo: {}", mix.as_deref().unwrap_or("off")),
            Op::PreferredClock { clock } => format!("Preferred clock: {}", clock.label()),
            Op::Stereo { pair, on } => format!("{pair}: {}", if *on { "stereo pair" } else { "1 channel" }),
            Op::SumToMono { pair, on } => format!("{pair} sum to mono: {}", on_off(*on)),
            Op::Loopback { mix } => format!("Apps record: {}", mix.as_deref().map_or("mics only".into(), |m| format!("mics + {m}"))),
            Op::MonitorLevel { db } => format!("Speakers: {}", fmt::db(*db)),
            Op::PhonesLevel { db } => format!("Headphones: {}", fmt::db(*db)),
            Op::Step { level, by } => format!("{} {by:+} dB", level.describe()),
            Op::PhonesMute { on } => format!("Headphones mute: {}", on_off(*on)),
            Op::Dim { on } => format!("Quieter: {}", on_off(*on)),
            Op::DimDepth { db } => format!("Quieter by {}", fmt::db(*db)),
            Op::Cut { on } => format!("Mute speakers: {}", on_off(*on)),
            Op::Alt { on } => format!("Second speakers: {}", on_off(*on)),
            Op::AltTrim { db } => format!("Second speakers trim: {}", fmt::db(*db)),
            Op::Listen { mode } => format!("Main mix check: {}", mode.label()),
            Op::Talkback { on } => format!("Talkback: {}", on_off(*on)),
            Op::TalkbackSource { input } => format!("Talkback source: {}", input.as_deref().unwrap_or("none")),
            Op::Polarity { input, on } => format!("{input} polarity: {}", on_off(*on)),
            Op::Boost { input, on } => format!("{input} +10 dB: {}", on_off(*on)),
            Op::FunctionKey { mode, .. } => format!("Function key: {}", mode.label()),
            Op::OpticalMode { mode } => format!("Optical input: {}", mode.label()),
            Op::RenameInput { name, .. } | Op::RenamePair { name, .. } | Op::RenameMix { name, .. } => format!("Rename to {name}"),
            Op::CopyMix { from, to } => format!("Copy {from} into {to}"),
            Op::Visible { output, on } => format!("{output}: {}", if *on { "shown" } else { "hidden" }),
        }
    }
}

impl Level {
    fn describe(&self) -> String {
        match self {
            Level::Speakers => "Speakers volume".into(),
            Level::Phones => "Headphones volume".into(),
            Level::Send { input, mix } => format!("{input} in {mix}"),
            Level::Master { mix } => format!("{mix} master"),
            Level::DimDepth => "Quieter depth".into(),
            Level::AltTrim => "Second speakers trim".into(),
        }
    }
}

impl Op {
    /// A step as the absolute change it makes on this desk; any other
    /// change as it is.
    pub fn resolve(&self, p: &Profile, d: &Desk) -> Result<Op, OpError> {
        let Op::Step { level, by } = self else { return Ok(self.clone()) };
        if !by.is_finite() {
            return Err(OpError::Invalid("step".into()));
        }
        let m = &d.monitor;
        Ok(match level {
            // Not read since the card opened: the saved level may not be
            // what plays.
            Level::Speakers => {
                Op::MonitorLevel { db: step_from(if m.level_origin == Origin::Unknown { OFF_DB } else { m.level }, *by, 0.0) }
            }
            // The card does not report the headphone knob: after a turn the
            // model's value is stale, and a step from it could jump by tens
            // of dB.
            Level::Phones => Op::PhonesLevel {
                db: step_from(if matches!(m.phones_origin, Origin::Knob | Origin::Unknown) { OFF_DB } else { m.phones }, *by, 0.0),
            },
            Level::Send { input, mix } => {
                let lead = d.leader(p, input);
                let i = d.input_idx(lead).ok_or_else(|| unknown("input", input))?;
                let k = d.mix_idx(mix).ok_or_else(|| unknown("mix", mix))?;
                let s = d.inputs[i].sends[k];
                Op::SendLevel {
                    input: input.clone(),
                    mix: mix.clone(),
                    db: step_from(if s.on { s.level } else { OFF_DB }, *by, SEND_MAX_DB),
                }
            }
            Level::Master { mix } => {
                let k = d.mix_idx(mix).ok_or_else(|| unknown("mix", mix))?;
                Op::Master { mix: mix.clone(), db: step_from(d.mixes[k].master, *by, 0.0) }
            }
            Level::DimDepth => Op::DimDepth { db: (m.dim_depth + by).clamp(OFF_DB, 0.0) },
            Level::AltTrim => Op::AltTrim { db: (m.alt_trim + by).clamp(ALT_TRIM.0, ALT_TRIM.1) },
        })
    }
}

fn on_off(on: bool) -> &'static str {
    if on { "on" } else { "off" }
}

pub(crate) fn level(db: f32, max: f32) -> f32 {
    if db.is_nan() || db <= OFF_DB { OFF_DB } else { db.min(max) }
}

/// Apply one change. The desk is left untouched on error.
pub fn apply(p: &Profile, desk: &mut Desk, op: &Op) -> Result<(), OpError> {
    let mut d = desk.clone();
    apply_inner(p, &mut d, op)?;
    *desk = d;
    Ok(())
}

fn send_mut<'a>(p: &Profile, d: &'a mut Desk, input: &str, mix: &str) -> Result<&'a mut Send, OpError> {
    let lead = d.leader(p, input).to_string();
    let m = d.mix_idx(mix).ok_or_else(|| unknown("mix", mix))?;
    let i = d.input_idx(&lead).ok_or_else(|| unknown("input", input))?;
    Ok(&mut d.inputs[i].sends[m])
}

fn input_mut<'a>(p: &Profile, d: &'a mut Desk, input: &str) -> Result<&'a mut super::InputState, OpError> {
    let lead = d.leader(p, input).to_string();
    let i = d.input_idx(&lead).ok_or_else(|| unknown("input", input))?;
    Ok(&mut d.inputs[i])
}

fn apply_inner(p: &Profile, d: &mut Desk, op: &Op) -> Result<(), OpError> {
    match op {
        Op::SendLevel { input, mix, db } => {
            // Above the top is most likely a forgotten minus: refused, not
            // clamped to the loudest value.
            if *db > SEND_MAX_DB {
                return Err(OpError::Invalid(format!("a send is {SEND_MAX_DB} dB at most")));
            }
            let s = send_mut(p, d, input, mix)?;
            // −∞ on a closed send changes nothing heard; opening it there
            // would lose the level kept for it (a wheel or key down over it).
            if !s.on && level(*db, SEND_MAX_DB) <= OFF_DB {
                return Ok(());
            }
            s.level = level(*db, SEND_MAX_DB);
            s.on = true;
        }
        Op::SendPan { input, mix, pan } => {
            if !pan.is_finite() {
                return Err(OpError::Invalid("pan".into()));
            }
            send_mut(p, d, input, mix)?.pan = pan.clamp(-1.0, 1.0);
        }
        Op::SendOn { input, mix, on } => send_mut(p, d, input, mix)?.on = *on,
        Op::Mute { input, on } => input_mut(p, d, input)?.mute = *on,
        Op::Solo { input, on } => input_mut(p, d, input)?.solo = *on,
        Op::SoloOnly { input } => {
            let lead = d.leader(p, input).to_string();
            d.input_idx(&lead).ok_or_else(|| unknown("input", input))?;
            for i in &mut d.inputs {
                i.solo = i.key == lead;
            }
            d.link_pairs(p);
        }
        Op::MixSolo { mix } => {
            if let Some(m) = mix {
                let b = p.bus(m).ok_or_else(|| unknown("mix", m))?;
                if b.kind != BusKind::Cue || p.solo_code(m).is_none() {
                    return Err(OpError::Invalid(format!("{} cannot be soloed", d.mix_name(m))));
                }
                // One thing soloed at a time: the input solos go (spec §8.2).
                for i in &mut d.inputs {
                    i.solo = false;
                }
            }
            d.monitor.solo = mix.clone();
        }
        Op::Stereo { pair, on } => {
            let pdef = p.file.pairs.iter().find(|x| &x.key == pair).ok_or_else(|| unknown("pair", pair))?;
            let [l, r] = &pdef.inputs;
            let (li, ri) = (d.input_idx(l).unwrap(), d.input_idx(r).unwrap());
            let st = d.pairs.iter_mut().find(|x| &x.key == pair).unwrap();
            if st.stereo == *on {
                return Ok(());
            }
            st.stereo = *on;
            let summed = st.sum_to_mono;
            if *on {
                // The left side's settings become the pair's, centred.
                for s in &mut d.inputs[li].sends {
                    s.pan = 0.0;
                }
                d.inputs[ri].mute = d.inputs[li].mute;
                d.inputs[ri].solo = d.inputs[li].solo;
            } else if summed {
                // Summed, both rows already pan as mono inputs with the
                // left side's send: the right one takes it unchanged.
                let left = d.inputs[li].clone();
                let right = &mut d.inputs[ri];
                right.mute = left.mute;
                right.solo = left.solo;
                right.sends = left.sends.clone();
            } else {
                // Split into two mono channels that sound the same as before:
                // the balance's cut on each side goes into that side's level.
                let left = d.inputs[li].clone();
                let side = |level: f32, gain: f32, centre: f32| {
                    if gain <= OFF_DB { OFF_DB } else { (level + (gain - centre).min(0.0)).max(OFF_DB) }
                };
                let (cl, cr) = super::image::pan_law(0.5);
                let right = &mut d.inputs[ri];
                right.mute = left.mute;
                right.solo = left.solo;
                for (rs, ls) in right.sends.iter_mut().zip(&left.sends) {
                    let (_, br) = super::image::pan_law((ls.pan + 1.0) / 2.0);
                    *rs = Send { pan: 1.0, level: side(ls.level, br, cr), ..*ls };
                }
                for s in &mut d.inputs[li].sends {
                    let (bl, _) = super::image::pan_law((s.pan + 1.0) / 2.0);
                    s.level = side(s.level, bl, cl);
                    s.pan = -1.0;
                }
            }
        }
        Op::SumToMono { pair, on } => {
            d.pairs.iter_mut().find(|x| &x.key == pair).ok_or_else(|| unknown("pair", pair))?.sum_to_mono = *on;
        }
        Op::Master { mix, db } => {
            let m = d.mix_idx(mix).ok_or_else(|| unknown("mix", mix))?;
            if p.file.buses[m].master.as_ref().is_none_or(|x| !x.audible) {
                return Err(OpError::Invalid(format!("{} has no master; the knob sets its volume", d.mixes[m].name)));
            }
            if *db > 0.0 {
                return Err(OpError::Invalid("a master is 0 dB at most".into()));
            }
            d.mixes[m].master = level(*db, 0.0);
        }
        Op::OutputSource { output, source, confirmed } => {
            p.output(output).ok_or_else(|| unknown("output", output))?;
            validate_source(p, source)?;
            if source.codes(p, output).is_none() {
                return Err(OpError::Invalid(format!("{output} cannot play this source on this model")));
            }
            let cur = d.output(output).unwrap().source.clone();
            if cur != *source && Desk::bypasses_knob(p, output, source) {
                // Lowered to what the output plays now, which past the
                // knob is the old mix's master, not the knob.
                let heard = d.heard(p, output);
                let lowered = source.mixes().iter().filter_map(|m| d.mix_idx(m)).map(|i| d.mixes[i].master.min(heard)).reduce(f32::min);
                if !confirmed {
                    return Err(OpError::NeedsConfirm { output: output.clone(), lowers_master_to: lowered });
                }
                // The mix now goes past the knob: start no louder than the
                // speakers were (spec §6.2).
                for m in source.mixes() {
                    if let Some(i) = d.mix_idx(m) {
                        d.mixes[i].master = d.mixes[i].master.min(heard);
                    }
                }
            }
            d.outputs.iter_mut().find(|o| &o.key == output).unwrap().source = source.clone();
        }
        Op::Loopback { mix } => {
            // A mix or a Computer pair (spec §8.2).
            if let Some(m) = mix
                && d.mix_idx(m).is_none()
                && p.computer_pair_codes(m).is_none()
            {
                return Err(unknown("mix or computer pair", m));
            }
            d.loopback = mix.clone();
        }
        Op::MonitorLevel { db } => {
            d.monitor.level = level(*db, 0.0);
            d.monitor.level_origin = Origin::App;
        }
        Op::PhonesLevel { db } => {
            d.monitor.phones = level(*db, 0.0);
            d.monitor.phones_origin = Origin::App;
        }
        Op::Step { .. } => apply_inner(p, d, &op.resolve(p, d)?)?,
        Op::PhonesMute { on } => d.monitor.phones_mute = *on,
        Op::Dim { on } => d.monitor.dim = *on,
        Op::DimDepth { db } => {
            if *db > 0.0 {
                return Err(OpError::Invalid("Quieter lowers by 0 dB at most: a depth is negative".into()));
            }
            d.monitor.dim_depth = level(*db, 0.0);
        }
        Op::Cut { on } => d.monitor.cut = *on,
        Op::Alt { on } => d.monitor.alt = *on,
        Op::AltTrim { db } => {
            if !db.is_finite() {
                return Err(OpError::Invalid("trim".into()));
            }
            d.monitor.alt_trim = db.clamp(ALT_TRIM.0, ALT_TRIM.1);
        }
        Op::Listen { mode } => {
            if p.reg_opt(&p.file.monitor.mono).is_none() || (*mode == Listen::Difference && p.reg_opt(&p.file.monitor.polarity).is_none()) {
                return Err(OpError::Invalid(format!("{} is not on this model", mode.label())));
            }
            d.monitor.listen = *mode;
        }
        Op::Talkback { on } => d.monitor.talkback = *on,
        Op::TalkbackSource { input } => {
            if let Some(k) = input {
                let i = p.input(k).ok_or_else(|| unknown("input", k))?;
                if !p.code_known(i.source_code) {
                    return Err(OpError::Invalid(format!("{k} cannot be the talkback source")));
                }
            }
            d.monitor.talkback_source = input.clone();
        }
        Op::Polarity { input, on } => {
            let def = p.input(input).ok_or_else(|| unknown("input", input))?;
            if !def.caps.polarity {
                return Err(OpError::Invalid(format!("{input} has no polarity switch")));
            }
            let i = d.input_idx(input).unwrap();
            d.inputs[i].polarity = *on;
        }
        Op::Boost { input, on } => {
            let def = p.input(input).ok_or_else(|| unknown("input", input))?;
            if !def.caps.boost {
                return Err(OpError::Invalid(format!("{input} has no boost")));
            }
            // A linked pair is one source: both sides take the boost.
            let linked = def
                .pair
                .as_ref()
                .and_then(|k| p.file.pairs.iter().find(|x| &x.key == k))
                .filter(|x| d.pair(&x.key).is_some_and(|s| s.stereo));
            let keys: Vec<String> = linked.map_or_else(|| vec![input.clone()], |x| x.inputs.to_vec());
            for k in keys {
                if let Some(i) = d.input_idx(&k) {
                    d.inputs[i].boost = *on;
                }
            }
        }
        Op::FunctionKey { key, mode } => {
            let code = p.file.function_keys.codes.get(mode.key()).copied().unwrap_or(-1);
            if p.file.function_keys.forbidden.contains(&code) {
                return Err(OpError::Invalid("this key cannot take that function".into()));
            }
            *d.fkeys.get_mut(usize::from(*key)).ok_or_else(|| unknown("function key", &key.to_string()))? = *mode;
        }
        Op::OpticalMode { mode } => {
            if p.file.optical.is_none() {
                return Err(OpError::Invalid("no optical input".into()));
            }
            d.optical = *mode;
        }
        Op::PreferredClock { clock } => {
            if *clock == Clock::Optical && p.file.clock.is_none() {
                return Err(OpError::Invalid("no optical clock".into()));
            }
            d.clock = *clock;
        }
        Op::RenameInput { input, name } => {
            let i = d.input_idx(input).ok_or_else(|| unknown("input", input))?;
            d.inputs[i].name = clean_name(name)?;
        }
        Op::RenamePair { pair, name } => {
            let name = clean_name(name)?;
            d.pairs.iter_mut().find(|x| &x.key == pair).ok_or_else(|| unknown("pair", pair))?.name = name;
        }
        Op::RenameMix { mix, name } => {
            let i = d.mix_idx(mix).ok_or_else(|| unknown("mix", mix))?;
            d.mixes[i].name = clean_name(name)?;
        }
        Op::CopyMix { from, to } => {
            let f = d.mix_idx(from).ok_or_else(|| unknown("mix", from))?;
            let t = d.mix_idx(to).ok_or_else(|| unknown("mix", to))?;
            for i in &mut d.inputs {
                i.sends[t] = i.sends[f];
            }
        }
        Op::Visible { output, on } => {
            d.outputs.iter_mut().find(|o| &o.key == output).ok_or_else(|| unknown("output", output))?.visible = *on;
        }
    }
    Ok(())
}

/// A first-run desk comes from a client: its values pass the limits of a
/// change made by hand, its outputs play what the model can, and none goes
/// past the knob, which a first run never chooses (spec §8.8).
pub fn check_first_run(p: &Profile, d: &mut Desk) -> Result<(), OpError> {
    for i in &mut d.inputs {
        for s in &mut i.sends {
            s.level = level(s.level, SEND_MAX_DB);
            s.pan = if s.pan.is_nan() { 0.0 } else { s.pan.clamp(-1.0, 1.0) };
        }
    }
    for m in &mut d.mixes {
        m.master = level(m.master, 0.0);
    }
    for o in &d.outputs {
        p.output(&o.key).ok_or_else(|| unknown("output", &o.key))?;
        validate_source(p, &o.source)?;
        if o.source.codes(p, &o.key).is_none() {
            return Err(OpError::Invalid(format!("{} cannot play this source on this model", o.key)));
        }
        if Desk::bypasses_knob(p, &o.key, &o.source) {
            return Err(OpError::Invalid(format!("a first run does not send {} past the volume knob", o.key)));
        }
    }
    Ok(())
}

/// Every name of a desk that came whole from a client (the first run):
/// the same rule as a rename, since names reach the PipeWire config.
pub fn clean_names(d: &mut Desk) -> Result<(), OpError> {
    for n in d
        .inputs
        .iter_mut()
        .map(|x| &mut x.name)
        .chain(d.pairs.iter_mut().map(|x| &mut x.name))
        .chain(d.mixes.iter_mut().map(|x| &mut x.name))
    {
        *n = clean_name(n)?;
    }
    Ok(())
}

fn clean_name(name: &str) -> Result<String, OpError> {
    let n = name.trim();
    if n.is_empty() || n.chars().count() > 32 || n.chars().any(char::is_control) {
        return Err(OpError::Invalid("a name has 1 to 32 printable characters".into()));
    }
    Ok(n.to_string())
}

fn validate_source(p: &Profile, source: &OutSource) -> Result<(), OpError> {
    let cue = |m: &str| -> Result<(), OpError> { p.bus(m).map(|_| ()).ok_or_else(|| unknown("mix", m)) };
    match source {
        OutSource::Mix(m) => cue(m)?,
        OutSource::Direct(pk) => {
            let pdef = p.file.pairs.iter().find(|x| &x.key == pk).ok_or_else(|| unknown("pair", pk))?;
            if p.input(&pdef.inputs[0]).is_none_or(|i| i.kind != InputKind::Daw) {
                return Err(OpError::Invalid("only computer pairs play directly".into()));
            }
        }
        OutSource::Sides(l, r) => {
            for side in [l, r] {
                match side {
                    Side::Main => {}
                    Side::Mono(m) => {
                        cue(m)?;
                        if p.bus(m).is_some_and(|b| b.kind == BusKind::Main) {
                            return Err(OpError::Invalid("a side plays Main mix as Main, not as a mono sum".into()));
                        }
                    }
                    Side::Channel(k) => {
                        if p.input(k).is_none_or(|i| i.kind != InputKind::Daw) {
                            return Err(OpError::Invalid("a side plays one computer channel".into()));
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

/// A level step up to `max`; from below −60 dB (−126 after a power-on
/// reads so) a step up starts at −60 dB, not in the inaudible range.
pub fn step_from(now: f32, by: f32, max: f32) -> f32 {
    if now < -60.0 && by > 0.0 { -60.0 } else { (now + by).clamp(OFF_DB, max) }
}
