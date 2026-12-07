//! Where the daemon finds cards: the USB bus, or simulated cards in tests.

use std::sync::{Arc, Mutex};

use crate::profile::Profile;
use crate::sim::SimCard;
use crate::transport::usb::{self, CardInfo, OpenError, UsbRaw};
use crate::transport::{Link, Policy};

pub trait Bus: Send {
    /// Audient cards present now.
    /// `None` when the bus could not be listed this time.
    fn scan(&mut self) -> Option<Vec<CardInfo>>;
    fn open(&mut self, info: &CardInfo, profile: Arc<Profile>, policy: Policy) -> Result<Link, OpenError>;
    /// A real bus: other programs, virtual machines and the kernel's ALSA
    /// card matter.
    fn real(&self) -> bool;
    /// The bus as the firmware updater sees it.
    fn firmware_port(&self) -> Box<dyn crate::firmware::dfu::Port>;
}

pub struct UsbBus;

impl Bus for UsbBus {
    fn scan(&mut self) -> Option<Vec<CardInfo>> {
        let cards: Vec<CardInfo> = match usb::enumerate() {
            Ok(c) => c.into_iter().filter(|c| c.vendor == crate::profile::AUDIENT_VENDOR).collect(),
            Err(e) => {
                tracing::warn!("listing USB devices: {e}");
                return None;
            }
        };
        crate::runtime::clear_stale_halt_markers(&cards.iter().map(CardInfo::instance).collect::<Vec<_>>());
        Some(cards)
    }

    fn open(&mut self, info: &CardInfo, profile: Arc<Profile>, policy: Policy) -> Result<Link, OpenError> {
        let raw = UsbRaw::open(info, profile.interface())?;
        let link = Link::new(Box::new(raw), profile, policy);
        Ok(link.with_halt_marker(crate::runtime::halt_marker(&info.instance())))
    }

    fn real(&self) -> bool {
        true
    }

    fn firmware_port(&self) -> Box<dyn crate::firmware::dfu::Port> {
        Box::new(crate::firmware::dfu::UsbPort)
    }
}

/// Simulated cards; plugging and unplugging them is up to the test.
#[derive(Clone, Default)]
pub struct SimBus {
    pub cards: Arc<Mutex<Vec<SimCard>>>,
    /// Links get the gate of a real card: only verified codes are written.
    verified_only: bool,
}

impl SimBus {
    pub fn with(card: SimCard) -> Self {
        let b = SimBus::default();
        b.cards.lock().unwrap().push(card);
        b
    }

    /// A simulated card behind the gate a real one has, to find off the
    /// card what the daemon would be refused on it.
    pub fn verified_only(card: SimCard) -> Self {
        SimBus { verified_only: true, ..SimBus::with(card) }
    }
}

impl Bus for SimBus {
    fn scan(&mut self) -> Option<Vec<CardInfo>> {
        Some(self.cards.lock().unwrap().iter().filter(|c| c.plugged()).map(SimCard::info).collect())
    }

    fn open(&mut self, info: &CardInfo, profile: Arc<Profile>, policy: Policy) -> Result<Link, OpenError> {
        let cards = self.cards.lock().unwrap();
        let card = cards.iter().find(|c| c.plugged() && c.info().instance() == info.instance()).ok_or(OpenError::Gone)?;
        if self.verified_only {
            return Ok(Link::new(Box::new(card.transport()), profile, policy));
        }
        Ok(Link::simulated(card.transport(), profile, policy))
    }

    fn real(&self) -> bool {
        false
    }

    fn firmware_port(&self) -> Box<dyn crate::firmware::dfu::Port> {
        Box::new(crate::sim::SimPort(self.cards.clone()))
    }
}
