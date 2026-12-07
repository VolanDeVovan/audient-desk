//! UAC2 AudioControl descriptors and the profile check against them
//! (spec §5.4). The descriptors come from the kernel's cache in sysfs, so
//! the check sends nothing to the card.

use std::collections::BTreeMap;

use crate::profile::{EntityKind, Profile};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unit {
    pub kind: EntityKind,
    pub channels: u8,
    pub sources: Vec<u8>,
}

/// Units of the AudioControl interface by entity ID.
pub fn units(descriptors: &[u8]) -> BTreeMap<u8, Unit> {
    let mut out = BTreeMap::new();
    let mut i = 0;
    let mut in_audio_control = false;
    let mut configs = 0;
    while i + 2 <= descriptors.len() {
        let len = usize::from(descriptors[i]);
        if len < 2 || i + len > descriptors.len() {
            break;
        }
        let d = &descriptors[i..i + len];
        match d[1] {
            // The kernel caches every configuration; the card runs the first.
            0x02 => {
                configs += 1;
                if configs > 1 {
                    break;
                }
            }
            // Interface descriptor: class 1, subclass 1 is AudioControl.
            0x04 if len >= 9 => in_audio_control = d[5] == 1 && d[6] == 1,
            0x24 if in_audio_control && len >= 4 => {
                if let Some((id, unit)) = parse_unit(d) {
                    out.insert(id, unit);
                }
            }
            _ => {}
        }
        i += len;
    }
    // A mixer's input count is the sum of its source channels.
    out
}

fn parse_unit(d: &[u8]) -> Option<(u8, Unit)> {
    let id = d[3];
    let unit = match d[2] {
        // INPUT_TERMINAL: bNrChannels at 8.
        0x02 => Unit { kind: EntityKind::InputTerminal, channels: *d.get(8)?, sources: vec![] },
        // MIXER_UNIT: bNrInPins at 4, then sources, then bNrChannels.
        0x04 => {
            let p = usize::from(*d.get(4)?);
            Unit { kind: EntityKind::Mixer, channels: *d.get(5 + p)?, sources: d.get(5..5 + p)?.to_vec() }
        }
        // FEATURE_UNIT: one bmaControls word per channel plus the master.
        0x06 if d.len() >= 6 => {
            Unit { kind: EntityKind::Feature, channels: ((d.len() - 6) / 4).saturating_sub(1) as u8, sources: vec![*d.get(4)?] }
        }
        // EXTENSION_UNIT: wExtensionCode, bNrInPins at 6, sources, bNrChannels.
        0x09 => {
            let p = usize::from(*d.get(6)?);
            Unit { kind: EntityKind::Extension, channels: *d.get(7 + p)?, sources: d.get(7..7 + p)?.to_vec() }
        }
        0x0b => Unit { kind: EntityKind::ClockSelector, channels: 0, sources: vec![] },
        _ => return None,
    };
    Some((id, unit))
}

/// Compare the profile's entities with the card. An empty result means
/// the profile fits this firmware.
pub fn check(profile: &Profile, descriptors: &[u8]) -> Vec<String> {
    let units = units(descriptors);
    let mut problems = Vec::new();
    for (role, e) in &profile.file.entities {
        let Some(id) = e.id.get() else { continue };
        let Some(u) = units.get(&id) else {
            problems.push(format!("{role}: unit {id} is not in the descriptor"));
            continue;
        };
        if u.kind != e.kind {
            problems.push(format!("{role}: unit {id} is {:?}, the profile expects {:?}", u.kind, e.kind));
            continue;
        }
        if let Some(n) = e.channels
            && u.channels != n
        {
            problems.push(format!("{role}: unit {id} has {} channels, the profile expects {n}", u.channels));
        }
        if e.kind == EntityKind::Mixer {
            if let Some(n) = e.outputs
                && u.channels != n
            {
                problems.push(format!("{role}: mixer has {} outputs, the profile expects {n}", u.channels));
            }
            let inputs: u32 = u.sources.iter().map(|s| units.get(s).map_or(0, |x| u32::from(x.channels))).sum();
            if let Some(n) = e.inputs
                && inputs != u32::from(n)
            {
                problems.push(format!("{role}: mixer has {inputs} inputs, the profile expects {n}"));
            }
        }
    }
    problems
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::by_model;
    use crate::sim::DESCRIPTORS;

    #[test]
    fn parses_the_id14_topology() {
        let u = units(DESCRIPTORS);
        assert_eq!(u[&0x3c], Unit { kind: EntityKind::Mixer, channels: 6, sources: vec![50] });
        assert_eq!(u[&0x0b].channels, 12);
        assert_eq!(u[&0x0c].channels, 6);
        assert_eq!(u[&0x33].sources, vec![11, 2, 12, 55, 54]);
        assert_eq!(u[&0x34].channels, 12);
        assert_eq!(u[&0x28].kind, EntityKind::ClockSelector);
    }

    #[test]
    fn profile_matches_the_real_descriptor() {
        let p = by_model("id14mk2").unwrap();
        assert_eq!(check(&p, DESCRIPTORS), Vec::<String>::new());
    }

    #[test]
    fn mismatch_is_reported() {
        let p = by_model("id14mk2").unwrap();
        let mut d = DESCRIPTORS.to_vec();
        // Rename the monitor XU 54 to 99: the profile no longer fits.
        let units_at: Vec<usize> =
            (0..553).filter(|&i| d[i] == 16 && d[i + 1] == 0x24 && d[i + 2] == 0x09 && d[i + 3] == 54 && d[i + 7] == 12).collect();
        assert_eq!(units_at.len(), 1);
        d[units_at[0] + 3] = 99;
        let problems = check(&p, &d);
        assert!(problems.iter().any(|m| m.starts_with("monitor")), "{problems:?}");
        assert!(!check(&p, &[]).is_empty());
    }
}
