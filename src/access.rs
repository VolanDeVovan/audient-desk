//! What audient-desk may send to a card it found (spec §5.4, §6.5).

use crate::descriptor;
use crate::profile::{Profile, firmware_from_bcd};
use crate::transport::Policy;
use crate::transport::usb::CardInfo;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum Standing {
    /// Verified profile, tested firmware, descriptor fits: full control.
    Ok,
    /// No built-in profile for this product.
    UnknownModel,
    /// The profile was not verified on hardware.
    ProfileNotVerified,
    /// The descriptor does not fit the profile.
    ProfileMismatch { problems: Vec<String> },
    /// Firmware outside `tested_firmware`.
    FirmwareUntested { version: String },
}

impl Standing {
    pub fn writes(&self) -> bool {
        *self == Standing::Ok
    }
}

/// Decide the standing and the transport policy. Read-only modes send the
/// meter read only, and only when the safe list was derived from this very
/// firmware; otherwise nothing at all.
pub fn decide(profile: Option<&Profile>, card: &CardInfo) -> (Standing, Policy) {
    let Some(p) = profile else {
        return (Standing::UnknownModel, Policy::Nothing);
    };
    let version = firmware_from_bcd(card.bcd);
    // The meter read also needs the mixer unit in the descriptor and the
    // control interface where the profile says: a card in DFU mode answers
    // the same request as DFU_GETSTATUS.
    let mixer_there = p
        .unit(&p.file.meters.unit)
        .is_some_and(|u| descriptor::units(&card.descriptors).get(&u).is_some_and(|x| x.kind == crate::profile::EntityKind::Mixer));
    let iface_ok = p.interface().is_some_and(|i| card.dfu_interface() == Some(i));
    let list_known = !p.safe.is_empty() && p.safe.covers_firmware(&version) && mixer_there && iface_ok;
    let read_only = if list_known { Policy::MetersOnly } else { Policy::Nothing };
    if !p.file.device.verified {
        return (Standing::ProfileNotVerified, read_only);
    }
    if !p.tested_firmware(&version) {
        return (Standing::FirmwareUntested { version }, read_only);
    }
    let problems = descriptor::check(p, &card.descriptors);
    if !problems.is_empty() {
        return (Standing::ProfileMismatch { problems }, read_only);
    }
    if p.interface().is_none_or(|i| card.dfu_interface() != Some(i)) {
        return (Standing::ProfileMismatch { problems: vec!["the control interface is not a DFU interface".into()] }, Policy::Nothing);
    }
    (Standing::Ok, Policy::Full)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::by_model;
    use crate::sim::SimCard;

    #[test]
    fn verified_card_gets_full_control() {
        let p = by_model("id14mk2").unwrap();
        assert_eq!(decide(Some(&p), &SimCard::new().info()), (Standing::Ok, Policy::Full));
    }

    #[test]
    fn other_firmware_sends_nothing_without_its_safe_list() {
        let p = by_model("id14mk2").unwrap();
        let (s, pol) = decide(Some(&p), &SimCard::with_firmware(0x0110).info());
        assert_eq!(s, Standing::FirmwareUntested { version: "1.1.0".into() });
        assert_eq!(pol, Policy::Nothing);
    }

    #[test]
    fn mismatch_on_known_firmware_reads_meters_only() {
        let p = by_model("id14mk2").unwrap();
        let mut info = SimCard::new().info();
        info.descriptors.truncate(100);
        let (s, pol) = decide(Some(&p), &info);
        assert!(matches!(s, Standing::ProfileMismatch { .. }));
        assert_eq!(pol, Policy::Nothing, "the mixer unit is cut off");
        // A changed channel count elsewhere: the meters are still there.
        let mut info = SimCard::new().info();
        let fu = descriptor::units(&info.descriptors).into_iter().find(|(_, u)| u.kind == crate::profile::EntityKind::Feature).unwrap().0;
        let at = (0..553)
            .find(|&i| info.descriptors[i + 1] == 0x24 && info.descriptors[i + 2] == 0x06 && info.descriptors[i + 3] == fu)
            .unwrap();
        info.descriptors[at + 3] = 0x7f;
        let (s, pol) = decide(Some(&p), &info);
        assert!(matches!(s, Standing::ProfileMismatch { .. }), "{s:?}");
        assert_eq!(pol, Policy::MetersOnly);
    }

    #[test]
    fn card_in_dfu_mode_gets_nothing() {
        let p = by_model("id14mk2").unwrap();
        let card = SimCard::new();
        card.state().mode = crate::sim::dfu::Mode::Dfu;
        assert_eq!(decide(Some(&p), &card.info()).1, Policy::Nothing);
        assert_eq!(decide(None, &card.info()), (Standing::UnknownModel, Policy::Nothing));
    }
}
