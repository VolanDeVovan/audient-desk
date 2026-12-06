//! Presets (spec §5.5). A preset holds at least what one of the official
//! app holds: the mixer, the monitor section and the device part. Volume,
//! Talk, Difference and a mix solo are never in it: they belong to the knob
//! or last until switched off.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::{Clock, Desk, FKey, Listen, Optical, OutSource, Send};
use crate::profile::{InputKind, Profile};

/// Schema 1 held the mixer part without names, boost and polarity; it is
/// still read, as such.
pub const SCHEMA: u32 = 2;
const OLDEST: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PresetInput {
    pub mute: bool,
    pub solo: bool,
    pub sends: BTreeMap<String, Send>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boost: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub polarity: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PresetPair {
    pub stereo: bool,
    pub sum_to_mono: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// The monitor section as a preset keeps it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PresetMonitor {
    pub cut: bool,
    pub dim: bool,
    pub dim_depth: f32,
    pub alt: bool,
    pub alt_trim: f32,
    /// Stereo or one of the mono modes; never Difference.
    pub listen: Listen,
    pub phones_mute: bool,
    pub talkback_source: Option<String>,
    pub fkeys: Vec<FKey>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PresetDevice {
    pub optical: Optical,
    pub clock: Clock,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Preset {
    pub schema: u32,
    pub name: String,
    pub model: String,
    pub inputs: BTreeMap<String, PresetInput>,
    pub pairs: BTreeMap<String, PresetPair>,
    pub masters: BTreeMap<String, f32>,
    pub outputs: BTreeMap<String, OutSource>,
    pub loopback: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub mix_names: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub monitor: Option<PresetMonitor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<PresetDevice>,
}

/// What loading a preset needs the user to say first (spec §6.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Confirm {
    /// It makes this output bypass the volume knob with a computer pair.
    Bypass(String),
    /// It turns Mute speakers off while it is on.
    Unmute,
}

impl Preset {
    pub fn capture(p: &Profile, desk: &Desk, name: &str) -> Preset {
        let inputs = desk
            .inputs
            .iter()
            .map(|i| {
                let sends = desk.mixes.iter().zip(&i.sends).map(|(m, s)| (m.key.clone(), *s)).collect();
                let def = p.input(&i.key);
                let boost = def.is_some_and(|d| d.caps.boost).then_some(i.boost);
                let polarity = def.is_some_and(|d| d.caps.polarity.get() == Some(true)).then_some(i.polarity);
                (i.key.clone(), PresetInput { mute: i.mute, solo: i.solo, sends, name: Some(i.name.clone()), boost, polarity })
            })
            .collect();
        let m = &desk.monitor;
        Preset {
            schema: SCHEMA,
            name: name.to_string(),
            model: p.model().to_string(),
            inputs,
            pairs: desk
                .pairs
                .iter()
                .map(|x| (x.key.clone(), PresetPair { stereo: x.stereo, sum_to_mono: x.sum_to_mono, name: Some(x.name.clone()) }))
                .collect(),
            masters: desk.mixes.iter().map(|m| (m.key.clone(), m.master)).collect(),
            outputs: desk.outputs.iter().map(|o| (o.key.clone(), o.source.clone())).collect(),
            loopback: desk.loopback.clone(),
            mix_names: desk.mixes.iter().map(|m| (m.key.clone(), m.name.clone())).collect(),
            monitor: Some(PresetMonitor {
                cut: m.cut,
                dim: m.dim,
                dim_depth: m.dim_depth,
                alt: m.alt,
                alt_trim: m.alt_trim,
                listen: if m.listen == Listen::Difference { Listen::Stereo } else { m.listen },
                phones_mute: m.phones_mute,
                talkback_source: m.talkback_source.clone(),
                fkeys: desk.fkeys.clone(),
            }),
            device: Some(PresetDevice { optical: desk.optical, clock: desk.clock }),
        }
    }

    /// The mixer part only, as the built-in presets and schema 1 files are.
    fn mixer_only(mut self) -> Preset {
        for i in self.inputs.values_mut() {
            i.name = None;
            i.boost = None;
            i.polarity = None;
        }
        for x in self.pairs.values_mut() {
            x.name = None;
        }
        self.mix_names.clear();
        self.monitor = None;
        self.device = None;
        self
    }

    /// A preset file's text, of this schema or an older one.
    pub fn parse(text: &str) -> Result<Preset, String> {
        let mut x: Preset = toml::from_str(text).map_err(|e| format!("not a preset: {e}"))?;
        if !(OLDEST..=SCHEMA).contains(&x.schema) {
            return Err(format!("preset schema {} is not supported", x.schema));
        }
        if x.schema < SCHEMA {
            x = x.mixer_only();
            x.schema = SCHEMA;
        }
        Ok(x)
    }

    /// Does it hold more than the mixer part? For the preset list.
    pub fn holds(&self) -> Vec<&'static str> {
        let mut v = Vec::new();
        if self.monitor.is_some() {
            v.push("monitor section");
            v.push("function key");
        }
        if self.device.is_some() {
            v.push("optical mode");
            v.push("preferred clock");
        }
        v
    }

    /// The desk with this preset loaded. Keys the model does not know are
    /// skipped; a part the file does not hold stays as it was. A line
    /// output that bypasses the knob plays no louder than now (spec §6.2).
    /// `unmute` answers [`Confirm::Unmute`]: with false, Mute speakers stays
    /// on.
    pub fn apply_to(&self, p: &Profile, desk: &Desk, unmute: bool) -> Desk {
        let mut d = desk.clone();
        for i in &mut d.inputs {
            let Some(pi) = self.inputs.get(&i.key) else { continue };
            i.mute = pi.mute;
            i.solo = pi.solo;
            for (k, m) in desk.mixes.iter().enumerate() {
                // A preset file is user data: its values pass the same
                // limits as a change made by hand.
                if let Some(s) = pi.sends.get(&m.key) {
                    let pan = if s.pan.is_nan() { 0.0 } else { s.pan.clamp(-1.0, 1.0) };
                    i.sends[k] = Send { level: super::ops::level(s.level, super::SEND_MAX_DB), pan, on: s.on };
                }
            }
            if let Some(n) = pi.name.as_deref().and_then(clean) {
                i.name = n;
            }
            let def = p.input(&i.key);
            if let Some(b) = pi.boost.filter(|_| def.is_some_and(|d| d.caps.boost)) {
                i.boost = b;
            }
            if let Some(b) = pi.polarity.filter(|_| def.is_some_and(|d| d.caps.polarity.get() == Some(true))) {
                i.polarity = b;
            }
        }
        for x in &mut d.pairs {
            if let Some(pp) = self.pairs.get(&x.key) {
                x.stereo = pp.stereo;
                x.sum_to_mono = pp.sum_to_mono;
                if let Some(n) = pp.name.as_deref().and_then(clean) {
                    x.name = n;
                }
            }
        }
        for m in &mut d.mixes {
            if let Some(v) = self.masters.get(&m.key) {
                m.master = super::ops::level(*v, 0.0);
            }
            if let Some(n) = self.mix_names.get(&m.key).and_then(|n| clean(n)) {
                m.name = n;
            }
        }
        for o in &mut d.outputs {
            if let Some(src) = self.outputs.get(&o.key)
                && super::image::out_codes(p, &o.key, src).is_some()
            {
                o.source = src.clone();
            }
        }
        // An output past the knob plays no louder after a preset than it
        // does now, whether it changes mix or keeps one whose master the
        // preset raises (spec §6.2).
        for o in &d.outputs {
            if !Desk::bypasses_knob(p, &o.key, &o.source) {
                continue;
            }
            let heard = desk.heard(p, &o.key);
            for m in o.source.mixes() {
                if let Some(mi) = d.mixes.iter().position(|x| x.key == m) {
                    d.mixes[mi].master = d.mixes[mi].master.min(heard);
                }
            }
        }
        // A mix or a Computer pair (spec §8.2).
        if self.loopback.as_ref().is_none_or(|m| d.mix_idx(m).is_some() || super::image::computer_pair_codes(p, m).is_some()) {
            d.loopback = self.loopback.clone();
        }
        if let Some(pm) = &self.monitor {
            let m = &mut d.monitor;
            m.cut = pm.cut || (desk.monitor.cut && !unmute);
            m.dim = pm.dim;
            m.dim_depth = super::ops::level(pm.dim_depth, 0.0);
            m.alt = pm.alt;
            m.alt_trim = if pm.alt_trim.is_finite() { pm.alt_trim.clamp(super::ALT_TRIM.0, super::ALT_TRIM.1) } else { 0.0 };
            // Difference lasts until switched off.
            if m.listen != Listen::Difference && pm.listen != Listen::Difference {
                m.listen = pm.listen;
            }
            m.phones_mute = pm.phones_mute;
            if pm.talkback_source.as_ref().is_none_or(|k| p.input(k).is_some()) {
                m.talkback_source = pm.talkback_source.clone();
            }
            for (k, f) in pm.fkeys.iter().enumerate().take(d.fkeys.len()) {
                d.fkeys[k] = *f;
            }
        }
        if let Some(dev) = &self.device {
            if p.file.optical.is_some() {
                d.optical = dev.optical;
            }
            if p.file.clock.is_some() {
                d.clock = dev.clock;
            }
        }
        d.link_pairs(p);
        d
    }

    /// What the user has to agree to before this preset loads (spec §6.2):
    /// an output switched to a computer pair past the knob, which nothing
    /// can lower, or Mute speakers turned off.
    pub fn needs_confirm(&self, p: &Profile, desk: &Desk) -> Option<Confirm> {
        let bypass = desk.outputs.iter().find_map(|o| {
            let src = self.outputs.get(&o.key)?;
            (*src != o.source && src.has_direct() && Desk::bypasses_knob(p, &o.key, src)).then(|| o.key.clone())
        });
        if let Some(o) = bypass {
            return Some(Confirm::Bypass(o));
        }
        self.unmutes(desk).then_some(Confirm::Unmute)
    }

    /// Loading it would turn Mute speakers off.
    pub fn unmutes(&self, desk: &Desk) -> bool {
        desk.monitor.cut && self.monitor.as_ref().is_some_and(|m| !m.cut)
    }

    /// Does the desk differ from this preset in its mixer part? Quieter or
    /// Mute speakers pressed does not light the mark (spec §5.5).
    pub fn differs(&self, p: &Profile, desk: &Desk) -> bool {
        let now = Preset::capture(p, desk, &self.name);
        let norm = |x: &Preset, like: &Preset| {
            let mut x = x.clone();
            for (k, i) in x.inputs.iter_mut() {
                // A closed send's level and pan do not change what is heard.
                for s in i.sends.values_mut() {
                    if !s.on {
                        *s = Send::closed();
                    }
                }
                // What the preset does not hold is not compared.
                let l = like.inputs.get(k);
                if l.is_none_or(|l| l.name.is_none()) {
                    i.name = None;
                }
                if l.is_none_or(|l| l.boost.is_none()) {
                    i.boost = None;
                }
                if l.is_none_or(|l| l.polarity.is_none()) {
                    i.polarity = None;
                }
            }
            for (k, x) in x.pairs.iter_mut() {
                if like.pairs.get(k).is_none_or(|l| l.name.is_none()) {
                    x.name = None;
                }
            }
            if like.mix_names.is_empty() {
                x.mix_names.clear();
            }
            x
        };
        let (a, b) = (norm(self, self), norm(&now, self));
        a.inputs != b.inputs
            || a.pairs != b.pairs
            || a.masters != b.masters
            || a.outputs != b.outputs
            || a.loopback != b.loopback
            || a.mix_names != b.mix_names
    }
}

fn clean(n: &str) -> Option<String> {
    let n = n.trim();
    (!n.is_empty() && n.chars().count() <= 32 && !n.chars().any(char::is_control)).then(|| n.to_string())
}

pub const BUILTIN: [&str; 3] = ["Everyday", "Own headphone mix", "Call"];

/// Built-in presets, made from the profile so they fit the model. They hold
/// the mixer part only (spec §5.5).
pub fn builtin(p: &Profile, name: &str) -> Option<Preset> {
    let base = Desk::factory(p);
    let mut d = base.clone();
    let main = p.file.buses.iter().position(|b| b.kind == crate::profile::BusKind::Main)?;
    let cue_a = p.file.buses.iter().position(|b| b.key == "a");
    let mic = p.file.inputs.iter().position(|i| i.kind == InputKind::Analogue);
    for (k, i) in p.file.inputs.iter().enumerate() {
        if i.kind == InputKind::Daw {
            d.inputs[k].sends[main] = Send::open(0.0, 0.0);
        }
    }
    match name {
        "Everyday" => {}
        "Own headphone mix" | "Call" => {
            let a = cue_a?;
            for (k, i) in p.file.inputs.iter().enumerate() {
                if i.kind == InputKind::Daw {
                    d.inputs[k].sends[a] = Send::open(0.0, 0.0);
                }
            }
            if let Some(m) = mic {
                d.inputs[m].sends[a] = Send::open(if name == "Call" { -6.0 } else { 0.0 }, 0.0);
            }
            let key = p.file.buses[a].key.clone();
            for o in &mut d.outputs {
                if p.output(&o.key).is_some_and(|x| x.kind == crate::profile::OutKind::Phones) {
                    o.source = OutSource::Mix(key.clone());
                }
            }
            // A call app records the mic alone, without the computer's sound.
            if name == "Call" {
                d.loopback = None;
            }
        }
        _ => return None,
    }
    Some(Preset::capture(p, &d, name).mixer_only())
}
