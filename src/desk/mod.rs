//! The desk: the model of the mixer that UI and CLI work with (spec §5.3).
//! It knows nothing about registers; [`image`] maps it onto the card.

pub mod firstrun;
pub mod fmt;
pub mod history;
pub mod image;
pub mod ops;
pub mod preset;

use serde::{Deserialize, Serialize};

use crate::profile::{BusKind, InputKind, MonitorRole, OutKind, Profile};

/// −∞ on a fader and in the registers.
pub const OFF_DB: f32 = -128.0;
pub const SEND_MAX_DB: f32 = 6.0;
/// The second speakers' trim: the card applies up to +6 dB (protocol §9).
pub const ALT_TRIM: (f32, f32) = (-12.0, 6.0);

/// Whether a level is shown as −∞ and counted as silent: the faders end
/// at −90 dB, and nothing under it is heard.
pub fn is_off(db: f32) -> bool {
    db <= -89.95
}

/// One input's send into one mix.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Send {
    pub level: f32,
    /// −1 left … 0 centre … +1 right. For a stereo pair: the balance.
    pub pan: f32,
    /// Closed with the pill; the level is kept for reopening.
    pub on: bool,
}

impl Send {
    pub fn closed() -> Self {
        Send { level: 0.0, pan: 0.0, on: false }
    }
    pub fn open(level: f32, pan: f32) -> Self {
        Send { level, pan, on: true }
    }
    /// Audible at all in this mix, before mute and solo.
    pub fn sounds(&self) -> bool {
        self.on && !is_off(self.level)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InputState {
    pub key: String,
    pub name: String,
    pub mute: bool,
    /// Solo in Main mix (spec §4).
    pub solo: bool,
    pub polarity: bool,
    pub boost: bool,
    /// One per mix, in bus order.
    pub sends: Vec<Send>,
    /// Shown in the window; the first run hides what is not connected.
    #[serde(default = "shown")]
    pub visible: bool,
}

fn shown() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PairState {
    pub key: String,
    pub name: String,
    /// Linked: the left input's settings drive both rows.
    pub stereo: bool,
    pub sum_to_mono: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MixState {
    pub key: String,
    pub name: String,
    /// Cue masters only; Main's stays at 0 dB (spec §6.2).
    pub master: f32,
}

/// What a physical output plays.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", from = "OutSourceFile")]
pub enum OutSource {
    Mix(String),
    /// A computer pair straight to the output, without a mix.
    Direct(String),
    /// Each side its own source, left then right (spec §8.2).
    Sides(Side, Side),
}

/// What state files and presets hold, including `split`, the one form of
/// two sides the earlier builds wrote: a cue mix summed to mono on each.
#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum OutSourceFile {
    Mix(String),
    Direct(String),
    Sides(Side, Side),
    Split(String, String),
}

impl From<OutSourceFile> for OutSource {
    fn from(f: OutSourceFile) -> Self {
        match f {
            OutSourceFile::Mix(m) => OutSource::Mix(m),
            OutSourceFile::Direct(p) => OutSource::Direct(p),
            OutSourceFile::Sides(l, r) => OutSource::Sides(l, r),
            OutSourceFile::Split(l, r) => OutSource::Sides(Side::Mono(l), Side::Mono(r)),
        }
    }
}

/// The source of one side of an output.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    /// That side of the output's own Main mix feed, through the knob.
    Main,
    /// A cue mix summed to mono.
    Mono(String),
    /// One computer channel, by input key.
    Channel(String),
}

impl OutSource {
    /// The routing codes that make `output` play this, one for each of its
    /// channels; `None` when the model has no code for it.
    pub fn codes(&self, p: &Profile, output: &str) -> Option<Vec<u8>> {
        let n = p.output(output)?.channels().len();
        let pair = |c: [u8; 2]| -> Vec<u8> { (0..n).map(|i| c[i % 2]).collect() };
        match self {
            OutSource::Mix(m) => Some(pair(p.mix_out_codes(output, m)?)),
            OutSource::Direct(pk) => Some(pair(p.computer_pair_codes(pk)?)),
            OutSource::Sides(l, r) => {
                if n != 2 {
                    return None;
                }
                let main = p.main_out_codes(output)?;
                let code = |side: &Side, k: usize| match side {
                    Side::Main => Some(main[k]),
                    Side::Mono(m) => p.mono_sum_code(m),
                    Side::Channel(c) => p.computer_channel_code(c),
                };
                Some(vec![code(l, 0)?, code(r, 1)?])
            }
        }
    }

    /// The mixes it plays, for the bypass guard and the "heard in" lines.
    pub fn mixes(&self) -> Vec<&str> {
        match self {
            OutSource::Mix(m) => vec![m.as_str()],
            OutSource::Direct(_) => vec![],
            OutSource::Sides(l, r) => [l, r]
                .into_iter()
                .filter_map(|s| match s {
                    Side::Mono(m) => Some(m.as_str()),
                    _ => None,
                })
                .collect(),
        }
    }

    /// Plays a computer channel straight, with nothing to lower it by.
    pub fn has_direct(&self) -> bool {
        match self {
            OutSource::Direct(_) => true,
            OutSource::Sides(l, r) => matches!(l, Side::Channel(_)) || matches!(r, Side::Channel(_)),
            OutSource::Mix(_) => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OutputState {
    pub key: String,
    pub source: OutSource,
    /// Ticked in the first run; hidden outputs stay in the model.
    pub visible: bool,
}

/// Speakers play (spec §8.3): what the monitor section does to Main mix,
/// or to the soloed cue, on the speakers and the headphone feed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Listen {
    #[default]
    Stereo,
    /// The mono sum on both sides.
    Mono,
    /// The mono sum on the left side only, the right silent.
    Left,
    /// The mono sum on the right side only, the left silent.
    Right,
    /// Left minus right on both sides: the official app's Mono + Polarity.
    Difference,
}

impl Listen {
    pub const ALL: [Listen; 5] = [Listen::Stereo, Listen::Mono, Listen::Left, Listen::Right, Listen::Difference];

    pub fn key(self) -> &'static str {
        match self {
            Listen::Stereo => "stereo",
            Listen::Mono => "mono",
            Listen::Left => "left",
            Listen::Right => "right",
            Listen::Difference => "difference",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Listen::Stereo => "Stereo",
            Listen::Mono => "Mono",
            Listen::Left => "Mono left",
            Listen::Right => "Mono right",
            Listen::Difference => "Difference",
        }
    }

    /// The mark on an Outputs row that plays Main mix (spec §8.3).
    pub fn mark(self) -> Option<&'static str> {
        match self {
            Listen::Stereo => None,
            Listen::Mono => Some("mono"),
            Listen::Left => Some("mono, left ear"),
            Listen::Right => Some("mono, right ear"),
            Listen::Difference => Some("difference"),
        }
    }

    /// Polarity, mono and the mono mode that make it (protocol §9).
    pub fn registers(self) -> (bool, bool, u8) {
        match self {
            Listen::Stereo => (false, false, 0),
            Listen::Mono => (false, true, 0),
            Listen::Left => (false, true, 1),
            Listen::Right => (false, true, 2),
            Listen::Difference => (true, true, 0),
        }
    }

    pub fn from_registers(polarity: bool, mono: bool, mode: u8) -> Listen {
        match (polarity, mono, mode) {
            (true, _, _) => Listen::Difference,
            (false, false, _) => Listen::Stereo,
            (false, true, 1) => Listen::Left,
            (false, true, 2) => Listen::Right,
            (false, true, _) => Listen::Mono,
        }
    }
}

/// Where a value comes from (spec §2, principle 3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    /// Read from the card.
    Hardware,
    /// Written by audient-desk, not confirmed by a read.
    App,
    /// Changed on the knob; the card does not report the value.
    Knob,
    #[default]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MonitorState {
    pub level: f32,
    pub level_origin: Origin,
    pub phones: f32,
    pub phones_origin: Origin,
    pub phones_mute: bool,
    pub dim: bool,
    pub dim_depth: f32,
    pub cut: bool,
    pub alt: bool,
    pub alt_trim: f32,
    pub listen: Listen,
    /// Talk is on: the source's gate is open (spec §8.3).
    pub talkback: bool,
    /// Input key, or none.
    pub talkback_source: Option<String>,
    /// The cue mix the speakers and the headphones play in place of Main
    /// mix (spec §8.2).
    #[serde(default)]
    pub solo: Option<String>,
    /// Which volume the panel knob changed last.
    pub knob_last: Option<Knob>,
}

/// What the panel's one knob turns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Knob {
    Speakers,
    Phones,
}

impl MonitorState {
    /// Quieter as the card applies it: talkback turns it on (protocol §9).
    pub fn dim_applied(&self) -> bool {
        self.dim || self.talkback
    }

    /// Talk, a mix solo and Difference last until switched off, and a
    /// power loss switches them off (spec §6.2).
    pub fn forget_momentary(&mut self) {
        self.talkback = false;
        self.solo = None;
        if self.listen == Listen::Difference {
            self.listen = Listen::Stereo;
        }
    }
}

/// What the unit's function key does (spec §8.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum FKey {
    /// The knob becomes a scroll wheel.
    #[default]
    Scroll,
    Mono,
    // The aliases are the names earlier builds saved.
    #[serde(alias = "mono_polarity")]
    Difference,
    #[serde(alias = "dim")]
    Quieter,
    Talkback,
    #[serde(alias = "alt")]
    SecondSpeakers,
}

impl FKey {
    pub const ALL: [FKey; 6] = [FKey::Scroll, FKey::Mono, FKey::Difference, FKey::Quieter, FKey::Talkback, FKey::SecondSpeakers];
    /// The name in the CLI and in the profile's code table.
    pub fn key(self) -> &'static str {
        match self {
            FKey::Scroll => "scroll",
            FKey::Mono => "mono",
            FKey::Difference => "difference",
            FKey::Quieter => "quieter",
            FKey::Talkback => "talkback",
            FKey::SecondSpeakers => "second_speakers",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            FKey::Scroll => "Scroll",
            FKey::Mono => "Mono",
            FKey::Difference => "Difference",
            FKey::Quieter => "Quieter",
            FKey::Talkback => "Talkback",
            FKey::SecondSpeakers => "Second speakers",
        }
    }
    pub fn parse(s: &str) -> Option<FKey> {
        FKey::ALL.into_iter().find(|k| k.key() == s)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Optical {
    #[default]
    Adat,
    Spdif,
}

impl Optical {
    pub fn label(self) -> &'static str {
        match self {
            Optical::Adat => "ADAT",
            Optical::Spdif => "S/PDIF",
        }
    }
}

/// The preferred clock (spec §6.6). The daemon selects it while it can.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Clock {
    #[default]
    Internal,
    Optical,
}

impl Clock {
    pub fn key(self) -> &'static str {
        match self {
            Clock::Internal => "internal",
            Clock::Optical => "optical1",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Clock::Internal => "Internal",
            Clock::Optical => "Optical 1",
        }
    }
}

/// The whole desk of one card.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Desk {
    pub inputs: Vec<InputState>,
    pub pairs: Vec<PairState>,
    pub mixes: Vec<MixState>,
    pub outputs: Vec<OutputState>,
    /// What record channels 11–12 carry: a mix, or nothing ("Mics only").
    pub loopback: Option<String>,
    pub monitor: MonitorState,
    pub fkeys: Vec<FKey>,
    pub optical: Optical,
    #[serde(default)]
    pub clock: Clock,
}

impl Desk {
    /// The state after the first run with nothing chosen: computer pairs
    /// in Main, outputs on Main, the loopback on Main.
    pub fn factory(p: &Profile) -> Desk {
        let f = &p.file;
        let n = f.buses.len();
        let inputs = f
            .inputs
            .iter()
            .map(|i| {
                let mut sends = vec![Send::closed(); n];
                // Computer 1–2 plays in Main by default, like the app's defaults.
                if i.kind == InputKind::Daw && i.pair.as_deref() == Some(first_daw_pair(p).as_str()) {
                    sends[0] = Send::open(0.0, 0.0);
                }
                InputState {
                    key: i.key.clone(),
                    name: i.label.clone(),
                    mute: false,
                    solo: false,
                    polarity: false,
                    boost: false,
                    sends,
                    visible: true,
                }
            })
            .collect();
        let pairs =
            f.pairs.iter().map(|x| PairState { key: x.key.clone(), name: x.label.clone(), stereo: x.stereo, sum_to_mono: false }).collect();
        let mixes = f.buses.iter().map(|b| MixState { key: b.key.clone(), name: b.label.clone(), master: 0.0 }).collect();
        let main = f.buses.iter().find(|b| b.kind == BusKind::Main).map(|b| b.key.clone());
        let outputs = f
            .outputs
            .iter()
            .map(|o| OutputState { key: o.key.clone(), source: OutSource::Mix(main.clone().unwrap_or_default()), visible: true })
            .collect();
        Desk {
            inputs,
            pairs,
            mixes,
            outputs,
            loopback: main,
            monitor: MonitorState {
                level: OFF_DB,
                level_origin: Origin::Unknown,
                phones: OFF_DB,
                phones_origin: Origin::Unknown,
                phones_mute: false,
                dim: false,
                dim_depth: f.monitor.dim_depth_default,
                cut: false,
                alt: false,
                alt_trim: 0.0,
                listen: Listen::Stereo,
                talkback: false,
                talkback_source: None,
                solo: None,
                knob_last: None,
            },
            fkeys: vec![FKey::Scroll; usize::from(f.function_keys.count)],
            optical: Optical::Adat,
            clock: Clock::Internal,
        }
    }

    /// Fit a desk loaded from disk to the profile: entries the profile
    /// lacks are dropped, missing ones come from the factory state.
    pub fn reconcile(&mut self, p: &Profile) {
        let fresh = Desk::factory(p);
        let n = fresh.mixes.len();
        self.inputs = fresh
            .inputs
            .iter()
            .map(|f| match self.inputs.iter().find(|i| i.key == f.key) {
                Some(i) if i.sends.len() == n => i.clone(),
                _ => f.clone(),
            })
            .collect();
        let pick = |old: &[PairState], f: &PairState| old.iter().find(|x| x.key == f.key).cloned().unwrap_or_else(|| f.clone());
        self.pairs = fresh.pairs.iter().map(|f| pick(&self.pairs, f)).collect();
        self.mixes = fresh.mixes.iter().map(|f| self.mixes.iter().find(|x| x.key == f.key).cloned().unwrap_or_else(|| f.clone())).collect();
        self.outputs =
            fresh.outputs.iter().map(|f| self.outputs.iter().find(|x| x.key == f.key).cloned().unwrap_or_else(|| f.clone())).collect();
        if self.loopback.as_ref().is_some_and(|m| self.mix_idx(m).is_none() && p.computer_pair_codes(m).is_none()) {
            self.loopback = fresh.loopback.clone();
        }
        self.fkeys.resize(fresh.fkeys.len(), FKey::Scroll);
        self.link_pairs(p);
    }

    /// A linked pair's right input follows the left in mute and solo: a
    /// solo left on the hidden right input would silence Main with no
    /// control to clear it.
    pub fn link_pairs(&mut self, p: &Profile) {
        for def in &p.file.pairs {
            if !self.pair(&def.key).is_some_and(|x| x.stereo) {
                continue;
            }
            let (Some(l), Some(r)) = (self.input_idx(&def.inputs[0]), self.input_idx(&def.inputs[1])) else { continue };
            self.inputs[r].mute = self.inputs[l].mute;
            self.inputs[r].solo = self.inputs[l].solo;
        }
    }

    pub fn input_idx(&self, key: &str) -> Option<usize> {
        self.inputs.iter().position(|i| i.key == key)
    }
    pub fn mix_idx(&self, key: &str) -> Option<usize> {
        self.mixes.iter().position(|m| m.key == key)
    }
    pub fn output(&self, key: &str) -> Option<&OutputState> {
        self.outputs.iter().find(|o| o.key == key)
    }
    pub fn pair(&self, key: &str) -> Option<&PairState> {
        self.pairs.iter().find(|p| p.key == key)
    }

    /// The pair an input belongs to and whether it is the left side.
    pub fn pair_of<'a>(&'a self, p: &Profile, input: &str) -> Option<(&'a PairState, bool)> {
        let def = p.input(input)?;
        let pk = def.pair.as_ref()?;
        let pdef = p.file.pairs.iter().find(|x| &x.key == pk)?;
        Some((self.pair(pk)?, pdef.inputs[0] == input))
    }

    /// The input whose settings drive this one: its left partner when the
    /// pair is linked, itself otherwise.
    pub fn leader<'a>(&self, p: &'a Profile, input: &'a str) -> &'a str {
        if let Some(def) = p.input(input)
            && let Some(pk) = &def.pair
            && let Some(pdef) = p.file.pairs.iter().find(|x| &x.key == pk)
            && self.pair(pk).is_some_and(|s| s.stereo)
        {
            return &pdef.inputs[0];
        }
        input
    }

    /// Is the input heard in the mix, all things counted?
    pub fn audible(&self, p: &Profile, input: &str, mix: usize) -> bool {
        let lead = self.leader(p, input);
        let Some(i) = self.input_idx(lead) else { return false };
        let s = &self.inputs[i];
        if s.mute || !s.sends[mix].sounds() {
            return false;
        }
        if self.is_main(p, mix) && self.any_solo() && !s.solo {
            return false;
        }
        true
    }

    pub fn any_solo(&self) -> bool {
        self.inputs.iter().any(|i| i.solo)
    }

    pub fn is_main(&self, p: &Profile, mix: usize) -> bool {
        p.file.buses.get(mix).is_some_and(|b| b.kind == BusKind::Main)
    }

    /// A mix no input sounds in.
    pub fn mix_empty(&self, p: &Profile, mix: usize) -> bool {
        !self.inputs.iter().any(|i| self.audible(p, &i.key, mix))
    }

    /// A mix's or a pair's name, for what apps record.
    pub fn source_name(&self, key: &str) -> String {
        match self.pair(key) {
            Some(x) => x.name.clone(),
            None => self.mix_name(key),
        }
    }

    pub fn mix_name(&self, key: &str) -> String {
        self.mixes.iter().find(|m| m.key == key).map(|m| m.name.clone()).unwrap_or_else(|| key.to_string())
    }

    /// Outputs that play this mix as a whole.
    pub fn outputs_playing(&self, mix: &str) -> Vec<&OutputState> {
        self.outputs.iter().filter(|o| matches!(&o.source, OutSource::Mix(m) if m == mix)).collect()
    }

    /// Line outputs on anything but Main bypass the monitor knob (spec §6.2).
    /// The level an output plays at now, as far as the host can tell: the
    /// knob for a mix through the knob, the mix's master past it, full
    /// scale for a computer pair past it.
    pub fn heard(&self, p: &Profile, output: &str) -> f32 {
        let m = &self.monitor;
        let Some(o) = self.output(output) else { return m.level };
        if !Desk::bypasses_knob(p, output, &o.source) {
            // Through the knob what is heard is after Mute speakers, Quieter
            // and the speaker switch: an output that switches to a bypass
            // starts from that, not from the knob's own position.
            let def = p.output(output);
            if def.is_some_and(|x| x.kind == OutKind::Phones) {
                return if m.phones_mute { OFF_DB } else { m.phones };
            }
            let role = def.map_or(MonitorRole::None, |x| x.monitor_role);
            let alt = role == MonitorRole::Alt;
            let switched_off = (alt && !m.alt) || (role == MonitorRole::Main && m.alt);
            if m.cut || switched_off {
                return OFF_DB;
            }
            // Second speakers play after their trim (protocol §8).
            let trim = if alt { m.alt_trim } else { 0.0 };
            let level = m.level + trim + if m.dim { m.dim_depth } else { 0.0 };
            return if m.level <= OFF_DB { OFF_DB } else { level.max(OFF_DB) };
        }
        let master = |m: &str| self.mix_idx(m).map_or(0.0, |i| self.mixes[i].master);
        let through = |o: &Desk| {
            let mut d = o.clone();
            if let Some(x) = d.outputs.iter_mut().find(|x| x.key == output) {
                x.source = OutSource::Mix(String::new());
            }
            d
        };
        match &o.source {
            OutSource::Mix(m) => master(m),
            OutSource::Direct(_) => 0.0,
            OutSource::Sides(l, r) => [l, r]
                .into_iter()
                .map(|s| match s {
                    // That side still plays through the knob.
                    Side::Main => through(self).heard(p, output),
                    Side::Mono(m) => master(m),
                    Side::Channel(_) => 0.0,
                })
                .fold(OFF_DB, f32::max),
        }
    }

    /// After a change that did not ask (undo, redo): an output that now
    /// goes past the knob plays no louder than it did before (spec §6.2).
    /// A computer pair has no master to lower, so such an output keeps its
    /// source.
    pub fn guard_bypass(&mut self, p: &Profile, before: &Desk) {
        self.guard(p, before, false);
    }

    /// For a whole new desk (Reset, a repeated first run): an output past
    /// the knob plays no louder than before even if it keeps its mix, whose
    /// master the new desk may raise.
    pub fn guard_bypass_all(&mut self, p: &Profile, before: &Desk) {
        self.guard(p, before, true);
    }

    fn guard(&mut self, p: &Profile, before: &Desk, unchanged_too: bool) {
        for k in 0..self.outputs.len() {
            let key = self.outputs[k].key.clone();
            let new = self.outputs[k].source.clone();
            let Some(old) = before.output(&key).map(|o| o.source.clone()) else { continue };
            if (new == old && !unchanged_too) || !Desk::bypasses_knob(p, &key, &new) {
                continue;
            }
            if new == old && matches!(new, OutSource::Direct(_)) {
                continue;
            }
            let reference = before.heard(p, &key);
            // A computer channel has no master to lower: the output keeps
            // what it played.
            if new.has_direct() {
                if new != old {
                    self.outputs[k].source = old;
                }
                continue;
            }
            for m in new.mixes() {
                if let Some(i) = self.mix_idx(m) {
                    self.mixes[i].master = self.mixes[i].master.min(reference);
                }
            }
        }
    }

    pub fn bypasses_knob(p: &Profile, output: &str, source: &OutSource) -> bool {
        let Some(o) = p.output(output) else { return false };
        if o.kind != OutKind::Line {
            return false;
        }
        match source {
            OutSource::Mix(m) => p.bus(m).is_some_and(|b| b.kind != BusKind::Main),
            OutSource::Direct(_) => true,
            OutSource::Sides(l, r) => *l != Side::Main || *r != Side::Main,
        }
    }
}

fn first_daw_pair(p: &Profile) -> String {
    p.file.inputs.iter().find(|i| i.kind == InputKind::Daw).and_then(|i| i.pair.clone()).unwrap_or_default()
}

#[cfg(test)]
mod tests;
