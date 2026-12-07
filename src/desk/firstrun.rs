//! The first run (spec §8.8): what is connected and how to hear oneself
//! become the first desk written to the card.

use serde::{Deserialize, Serialize};

use super::{Desk, OutSource, Send};
use crate::profile::{BusKind, InputKind, MonitorRole, OutKind, Profile};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Connected {
    pub speakers: bool,
    pub second_speakers: bool,
    pub headphones: bool,
    /// Microphone inputs in use, with the names the user gave them.
    pub mics: Vec<(String, String)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HearSelf {
    /// Headphones play Mix A: the computer and the mic. The mic stays out of
    /// the speakers.
    OwnMix,
    /// The mic in Main mix.
    MicEverywhere,
    /// The mic out of Main mix; apps still record it.
    OnlyComputer,
}

impl HearSelf {
    pub fn label(self) -> &'static str {
        match self {
            HearSelf::OwnMix => "Own mix in headphones",
            HearSelf::MicEverywhere => "Mic everywhere",
            HearSelf::OnlyComputer => "Only the computer",
        }
    }
}

/// The suggested way to hear oneself: an own mix needs headphones, a mic
/// and speakers to keep it out of; a mic in Main mix next to speakers would
/// feed back.
pub fn suggest(c: &Connected) -> HearSelf {
    match (c.speakers, c.headphones, c.mics.is_empty()) {
        (true, true, false) => HearSelf::OwnMix,
        (false, true, false) => HearSelf::MicEverywhere,
        _ => HearSelf::OnlyComputer,
    }
}

pub fn desk(p: &Profile, c: &Connected, hear: HearSelf) -> Desk {
    let mut d = Desk::factory(p);
    let main = p.file.buses.iter().position(|b| b.kind == BusKind::Main);
    let cue_a = p.file.buses.iter().position(|b| b.kind == BusKind::Cue);
    for (k, i) in p.file.inputs.iter().enumerate() {
        let st = &mut d.inputs[k];
        if i.kind == InputKind::Analogue {
            let named = c.mics.iter().find(|(key, _)| *key == i.key);
            st.visible = named.is_some();
            if let Some((_, name)) = named
                && !name.trim().is_empty()
            {
                name.trim().clone_into(&mut st.name);
            }
        }
    }
    for o in &mut d.outputs {
        o.visible = match p.output(&o.key).map(|x| (x.kind, x.monitor_role)) {
            Some((OutKind::Phones, _)) => c.headphones,
            Some((OutKind::Line, MonitorRole::Alt)) => c.second_speakers,
            Some(_) => c.speakers,
            None => false,
        };
    }
    let mics: Vec<usize> = c.mics.iter().filter_map(|(k, _)| d.input_idx(k)).collect();
    match hear {
        HearSelf::OwnMix => {
            if let Some(a) = cue_a {
                for (k, i) in p.file.inputs.iter().enumerate() {
                    if i.kind == InputKind::Daw && main.is_some_and(|m| d.inputs[k].sends[m].on) {
                        d.inputs[k].sends[a] = Send::open(0.0, 0.0);
                    }
                }
                for &m in &mics {
                    d.inputs[m].sends[a] = Send::open(0.0, 0.0);
                }
                let key = p.file.buses[a].key.clone();
                for o in &mut d.outputs {
                    if p.output(&o.key).is_some_and(|x| x.kind == OutKind::Phones) {
                        o.source = OutSource::Mix(key.clone());
                    }
                }
            }
        }
        HearSelf::MicEverywhere => {
            if let Some(m0) = main {
                for &m in &mics {
                    d.inputs[m].sends[m0] = Send::open(0.0, 0.0);
                }
            }
        }
        HearSelf::OnlyComputer => {}
    }
    d
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desk::image;
    use crate::profile::by_model;

    fn conn(speakers: bool, headphones: bool) -> Connected {
        Connected { speakers, second_speakers: false, headphones, mics: vec![("mic1".into(), "MV7".into())] }
    }

    #[test]
    fn suggestion_follows_what_is_connected() {
        assert_eq!(suggest(&conn(true, true)), HearSelf::OwnMix);
        assert_eq!(suggest(&conn(false, true)), HearSelf::MicEverywhere);
        assert_eq!(suggest(&conn(true, false)), HearSelf::OnlyComputer);
    }

    #[test]
    fn own_mix_keeps_the_mic_out_of_the_speakers() {
        let p = by_model("id14mk2").unwrap();
        let d = desk(&p, &conn(true, true), HearSelf::OwnMix);
        assert_eq!(d.inputs[0].name, "MV7");
        assert!(d.inputs[0].visible && !d.inputs[1].visible);
        assert!(!d.output("alt").unwrap().visible);
        assert_eq!(d.output("phones").unwrap().source, OutSource::Mix("a".into()));
        let img = image::build(&p, &d);
        let cell = |cn| crate::protocol::bytes_i16(img.get(0x3c, 1, cn).unwrap()).unwrap();
        assert_eq!((cell(0), cell(1)), (i16::MIN, i16::MIN), "mic out of Main");
        assert!(cell(2) > i16::MIN, "mic in Mix A");
        assert_eq!(cell(62), 0, "Computer 1 in Mix A");
    }

    #[test]
    fn mic_everywhere_opens_main() {
        let p = by_model("id14mk2").unwrap();
        let d = desk(&p, &conn(false, true), HearSelf::MicEverywhere);
        assert!(d.inputs[0].sends[0].on);
        assert_eq!(d.output("phones").unwrap().source, OutSource::Mix("main".into()));
    }
}
