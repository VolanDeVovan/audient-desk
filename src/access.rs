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
    let list_known = !p.safe.is_empty() && p.safe.covers_firmware(&version);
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
        assert_eq!(pol, Policy::MetersOnly);
        assert_eq!(decide(None, &info), (Standing::UnknownModel, Policy::Nothing));
    }
}
