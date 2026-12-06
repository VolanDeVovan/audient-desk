//! The desk: the model of the mixer that UI and CLI work with (spec §5.3).
//! It knows nothing about registers; [`image`] maps it onto the card.

pub mod firstrun;
pub mod history;
pub mod image;
pub mod ops;
pub mod preset;

use serde::{Deserialize, Serialize};

use crate::profile::{BusKind, InputKind, OutKind, Profile};

/// −∞ on a fader and in the registers.
pub const OFF_DB: f32 = -128.0;
pub const SEND_MAX_DB: f32 = 6.0;

pub fn is_off(db: f32) -> bool {
    db <= OFF_DB + 0.01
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
#[serde(rename_all = "snake_case")]
pub enum OutSource {
    Mix(String),
    /// A computer pair straight to the output, without a mix.
    Direct(String),
    /// Headphones only: Mix A summed to mono in the left ear, Mix B in the right.
    Split(String, String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OutputState {
    pub key: String,
    pub source: OutSource,
    /// Ticked in the first run; hidden outputs stay in the model.
    pub visible: bool,
}

/// Speakers play: Stereo / Mono / Left / Right.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Listen {
    #[default]
    Stereo,
    Mono,
    Left,
    Right,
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
    pub talkback: bool,
    /// Input key, or none.
    pub talkback_source: Option<String>,
    pub polarity: bool,
    /// Which volume the panel knob changed last: "speakers" or "phones".
    pub knob_last: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum FKey {
    #[default]
    Scroll,
    Mono,
    MonoPolarity,
    Dim,
    Talkback,
    Alt,
}

impl FKey {
    pub const ALL: [FKey; 6] = [FKey::Scroll, FKey::Mono, FKey::MonoPolarity, FKey::Dim, FKey::Talkback, FKey::Alt];
    pub fn key(self) -> &'static str {
        match self {
            FKey::Scroll => "scroll",
            FKey::Mono => "mono",
            FKey::MonoPolarity => "mono_polarity",
            FKey::Dim => "dim",
            FKey::Talkback => "talkback",
            FKey::Alt => "alt",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            FKey::Scroll => "Scroll control",
            FKey::Mono => "Mono",
            FKey::MonoPolarity => "Mono + polarity",
            FKey::Dim => "Quieter",
            FKey::Talkback => "Talkback",
            FKey::Alt => "Second speakers",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Optical {
    #[default]
    Adat,
    Spdif,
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
                polarity: false,
                knob_last: None,
            },
            fkeys: vec![FKey::Scroll; usize::from(f.function_keys.count)],
            optical: Optical::Adat,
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
        if self.loopback.as_ref().is_some_and(|m| self.mix_idx(m).is_none()) {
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
            if output == "phones" {
                return if m.phones_mute { OFF_DB } else { m.phones };
            }
            let switched_off = (output == "alt" && !m.alt) || (output == "speakers" && m.alt);
            if m.cut || switched_off {
                return OFF_DB;
            }
            // Second speakers play after their trim (protocol §8).
            let trim = if output == "alt" { m.alt_trim } else { 0.0 };
            let level = m.level + trim + if m.dim { m.dim_depth } else { 0.0 };
            return if m.level <= OFF_DB { OFF_DB } else { level.max(OFF_DB) };
        }
        let master = |m: &str| self.mix_idx(m).map_or(0.0, |i| self.mixes[i].master);
        match &o.source {
            OutSource::Mix(m) => master(m),
            OutSource::Split(a, b) => master(a).max(master(b)),
            OutSource::Direct(_) => 0.0,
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
            let mixes: Vec<&String> = match &new {
                OutSource::Mix(m) => vec![m],
                OutSource::Split(a, b) => vec![a, b],
                OutSource::Direct(_) => {
                    self.outputs[k].source = old;
                    continue;
                }
            };
            for m in mixes {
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
            OutSource::Direct(_) | OutSource::Split(..) => true,
        }
    }
}

fn first_daw_pair(p: &Profile) -> String {
    p.file.inputs.iter().find(|i| i.kind == InputKind::Daw).and_then(|i| i.pair.clone()).unwrap_or_default()
}

#[cfg(test)]
mod tests;
