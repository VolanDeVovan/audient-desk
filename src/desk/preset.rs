//! Presets (spec §5.5): sends, pans, pairs, mute and solo, mix masters,
//! output and record routing. Volume, Quieter, Mute speakers, Second
//! speakers and names stay as they were.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::{Desk, OutSource, Send};
use crate::profile::{InputKind, Profile};

pub const SCHEMA: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PresetInput {
    pub mute: bool,
    pub solo: bool,
    pub sends: BTreeMap<String, Send>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PresetPair {
    pub stereo: bool,
    pub sum_to_mono: bool,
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
}

impl Preset {
    pub fn capture(p: &Profile, desk: &Desk, name: &str) -> Preset {
        let inputs = desk
            .inputs
            .iter()
            .map(|i| {
                let sends = desk.mixes.iter().zip(&i.sends).map(|(m, s)| (m.key.clone(), *s)).collect();
                (i.key.clone(), PresetInput { mute: i.mute, solo: i.solo, sends })
            })
            .collect();
        Preset {
            schema: SCHEMA,
            name: name.to_string(),
            model: p.model().to_string(),
            inputs,
            pairs: desk.pairs.iter().map(|x| (x.key.clone(), PresetPair { stereo: x.stereo, sum_to_mono: x.sum_to_mono })).collect(),
            masters: desk.mixes.iter().map(|m| (m.key.clone(), m.master)).collect(),
            outputs: desk.outputs.iter().map(|o| (o.key.clone(), o.source.clone())).collect(),
            loopback: desk.loopback.clone(),
        }
    }

    /// The desk with this preset loaded. Keys the model does not know are
    /// skipped. A line output that newly bypasses the knob gets its mix
    /// master lowered to the current speaker volume, as when it is chosen
    /// by hand (spec §6.2).
    pub fn apply_to(&self, p: &Profile, desk: &Desk) -> Desk {
        let mut d = desk.clone();
        for i in &mut d.inputs {
            if let Some(pi) = self.inputs.get(&i.key) {
                i.mute = pi.mute;
                i.solo = pi.solo;
                for (k, m) in desk.mixes.iter().enumerate() {
                    // A preset file is user data: its values pass the same
                    // limits as a change made by hand.
                    if let Some(s) = pi.sends.get(&m.key) {
                        let pan = if s.pan.is_nan() { 0.0 } else { s.pan.clamp(-1.0, 1.0) };
                        i.sends[k] = super::Send { level: super::ops::level(s.level, super::SEND_MAX_DB), pan, on: s.on };
                    }
                }
            }
        }
        for x in &mut d.pairs {
            if let Some(pp) = self.pairs.get(&x.key) {
                x.stereo = pp.stereo;
                x.sum_to_mono = pp.sum_to_mono;
            }
        }
        for m in &mut d.mixes {
            if let Some(v) = self.masters.get(&m.key) {
                m.master = super::ops::level(*v, 0.0);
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
            let mixes: Vec<&String> = match &o.source {
                OutSource::Mix(m) => vec![m],
                OutSource::Split(a, b) => vec![a, b],
                OutSource::Direct(_) => vec![],
            };
            for m in mixes {
                if let Some(mi) = d.mixes.iter().position(|x| &x.key == m) {
                    d.mixes[mi].master = d.mixes[mi].master.min(heard);
                }
            }
        }
        if self.loopback.as_ref().is_none_or(|m| d.mix_idx(m).is_some()) {
            d.loopback = self.loopback.clone();
        }
        d.link_pairs(p);
        d
    }

    /// The first output this preset would switch to a computer pair that
    /// bypasses the volume knob: loading it needs the same confirmation as
    /// the switch itself (§6.2), since nothing can lower a pair.
    pub fn needs_confirm(&self, p: &Profile, desk: &Desk) -> Option<String> {
        desk.outputs.iter().find_map(|o| {
            let src = self.outputs.get(&o.key)?;
            (*src != o.source && matches!(src, OutSource::Direct(_)) && Desk::bypasses_knob(p, &o.key, src)).then(|| o.key.clone())
        })
    }

    /// Does the desk differ from this preset in any preset field?
    pub fn differs(&self, p: &Profile, desk: &Desk) -> bool {
        let now = Preset::capture(p, desk, &self.name);
        let norm = |x: &Preset| {
            let mut x = x.clone();
            // A closed send's level and pan do not change what is heard.
            for i in x.inputs.values_mut() {
                for s in i.sends.values_mut() {
                    if !s.on {
                        *s = Send::closed();
                    }
                }
            }
            x
        };
        let (a, b) = (norm(self), norm(&now));
        a.inputs != b.inputs || a.pairs != b.pairs || a.masters != b.masters || a.outputs != b.outputs || a.loopback != b.loopback
    }
}

pub const BUILTIN: [&str; 3] = ["Everyday", "Own headphone mix", "Call"];

/// Built-in presets, made from the profile so they fit the model.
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
    Some(Preset::capture(p, &d, name))
}
