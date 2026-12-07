//! The DFU procedure of protocol §14. Only the requests of [`Op`] can be
//! sent: DETACH and the bare reboot `0xf0` are not among them, and every
//! request has its fixed wLength.

use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::firmware::container;
use crate::protocol::{RT_GET, RT_SET, Setup};
use crate::transport::usb::{CardInfo, DFU_CLASS, OpenError};
use crate::transport::{RawTransport, UsbError};

/// wTransferSize of the card's DFU descriptor.
pub const BLOCK: usize = 64;

/// The vendor's DLL waits this long for each DFU request: writing a flash
/// page takes longer than an ordinary control request (protocol §14).
pub const TIMEOUT: Duration = Duration::from_secs(30);

/// How long the card may take to enumerate again after a chip reset; the
/// vendor's app waits 10 s.
pub const ENUMERATE: Duration = Duration::from_secs(15);

pub const STATE_IDLE: u8 = 2;
pub const STATE_DNLOAD_IDLE: u8 = 5;
pub const STATE_ERROR: u8 = 10;

/// Every DFU request audient-desk sends.
#[derive(Debug, Clone, Copy)]
pub enum Op<'a> {
    /// `0xf2`: boot flag on, chip reset into DFU mode.
    Enter,
    /// `0xf3`: boot flag off, chip reset into the normal mode.
    Leave,
    /// `0xf1`: delete the update image, leaving the factory one.
    Revert,
    GetState,
    GetStatus,
    Abort,
    Download {
        block: u16,
        data: &'a [u8],
    },
    Upload {
        block: u16,
        len: u16,
    },
}

impl Op<'_> {
    fn setup(&self, interface: u8) -> Setup {
        let (request_type, request, value, length) = match *self {
            Op::Enter => (RT_SET, 0xf2, 0, 0),
            Op::Leave => (RT_SET, 0xf3, 0, 0),
            Op::Revert => (RT_SET, 0xf1, 0, 0),
            Op::GetState => (RT_GET, 5, 0, 1),
            Op::GetStatus => (RT_GET, 3, 0, 6),
            Op::Abort => (RT_SET, 6, 0, 0),
            // At most a block: `send` refuses more.
            Op::Download { block, data } => (RT_SET, 1, block, data.len() as u16),
            Op::Upload { block, len } => (RT_GET, 2, block, len),
        };
        Setup { request_type, request, value, index: u16::from(interface), length }
    }
}

/// The DFU interface of one enumeration of the card.
pub struct DfuLink {
    raw: Box<dyn RawTransport>,
    interface: u8,
}

impl DfuLink {
    pub fn new(raw: Box<dyn RawTransport>, interface: u8) -> Self {
        Self { raw, interface }
    }

    pub fn send(&mut self, op: Op) -> Result<Vec<u8>, UsbError> {
        let setup = op.setup(self.interface);
        match op {
            Op::Download { data, .. } => {
                if data.len() > BLOCK {
                    return Err(UsbError::Other(format!("a DFU block is at most {BLOCK} bytes, not {}", data.len())));
                }
                self.raw.control_out(setup, data).map(|()| Vec::new())
            }
            Op::Upload { len, .. } => {
                // An answer that is a multiple of 64 and shorter than asked
                // ends with a zero-length packet the firmware then waits on
                // forever (protocol §3): ask exactly for what is there.
                if !(1..=BLOCK as u16).contains(&len) {
                    return Err(UsbError::Other(format!("an upload asks for 1 to {BLOCK} bytes, not {len}")));
                }
                self.answer(setup)
            }
            Op::GetState | Op::GetStatus => self.answer(setup),
            _ => self.raw.control_out(setup, &[]).map(|()| Vec::new()),
        }
    }

    fn answer(&mut self, setup: Setup) -> Result<Vec<u8>, UsbError> {
        let d = self.raw.control_in(setup)?;
        // A short answer whose length is a multiple of 64 (none at all
        // included) ends in a zero-length packet the control thread is
        // parked on (protocol §3): the card is hung, as after a timeout.
        if d.len() < usize::from(setup.length) && d.len() % 64 == 0 {
            return Err(UsbError::Timeout);
        }
        if d.len() != usize::from(setup.length) {
            return Err(UsbError::Other(format!("short DFU answer: {} of {} bytes", d.len(), setup.length)));
        }
        Ok(d)
    }

    fn state(&mut self) -> Result<u8, UsbError> {
        Ok(self.send(Op::GetState)?[0])
    }

    /// GETSTATUS; bStatus is always 0 on this firmware, the state tells.
    fn status(&mut self) -> Result<u8, UsbError> {
        Ok(self.send(Op::GetStatus)?[4])
    }
}

/// The bus as the updater needs it: the card comes back under a new
/// address after every chip reset.
pub trait Port: Send {
    /// The card with this VID and PID now in this USB socket: the socket
    /// is what a chip reset keeps, so a second card of the model plugged
    /// in during an update is never taken for the first.
    fn find(&mut self, vendor: u16, product: u16, socket: &str) -> Option<CardInfo>;
    /// Claim the DFU interface; each request on it may take `timeout`.
    fn open(&mut self, info: &CardInfo, interface: u8, timeout: Duration) -> Result<Box<dyn RawTransport>, OpenError>;
}

/// Where an update is; the window draws a bar from it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    Downloading,
    Entering,
    Writing { done: usize, total: usize },
    Checking { done: usize, total: usize },
    Reverting,
    Restarting,
}

impl Stage {
    /// What the update is doing, as every client says it.
    pub fn words(&self) -> &'static str {
        match self {
            Stage::Downloading => "Downloading",
            Stage::Entering => "Switching the interface to update mode",
            Stage::Writing { .. } => "Writing",
            Stage::Checking { .. } => "Checking what was written",
            Stage::Reverting => "Deleting the update",
            Stage::Restarting => "Restarting the interface",
        }
    }

    /// The stage in a line of text, with tens of percent where it counts:
    /// a line per block would scroll a terminal away.
    pub fn line(&self) -> String {
        match self.progress() {
            Some(f) => format!("{} {}%", self.words(), (f * 10.0) as u32 * 10),
            None => self.words().into(),
        }
    }

    /// How far a stage that counts is, 0 to 1.
    pub fn progress(&self) -> Option<f32> {
        match self {
            Stage::Writing { done, total } | Stage::Checking { done, total } => Some(*done as f32 / (*total).max(1) as f32),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DfuError {
    #[error("the interface did not come back within {} s", ENUMERATE.as_secs())]
    Lost,
    #[error("the interface stopped responding: replug its USB cable")]
    Hung,
    #[error("the interface refused the image")]
    Refused,
    #[error("the image read back differs from the one sent, at byte {0}")]
    Mismatch(usize),
    #[error("the interface is in DFU state {0}, not idle")]
    State(u8),
    #[error("the image header gives no size that fits the image")]
    NoSize,
    #[error("the interface has no DFU interface")]
    NoInterface,
    #[error("opening the interface: {0}")]
    Open(String),
    #[error("usb: {0}")]
    Usb(UsbError),
}

impl From<UsbError> for DfuError {
    fn from(e: UsbError) -> Self {
        match e {
            // A request the card does not answer may park its control
            // thread; nothing more is sent (AGENTS.md).
            UsbError::Timeout => DfuError::Hung,
            e => DfuError::Usb(e),
        }
    }
}

/// In DFU mode the card has nothing but its DFU interface.
pub fn is_dfu_mode(info: &CardInfo) -> bool {
    !info.interfaces.is_empty() && info.interfaces.iter().all(|i| i.class == DFU_CLASS)
}

pub struct Updater<'a> {
    pub port: &'a mut dyn Port,
    pub vendor: u16,
    pub product: u16,
    /// The USB socket the card is in ([`CardInfo::port`]).
    pub socket: String,
    pub progress: &'a mut dyn FnMut(Stage),
    /// How often to look for the card while it enumerates.
    pub poll: Duration,
}

impl Updater<'_> {
    /// Write `payload` as the update image, read it back and restart the
    /// card into it. Returns the bcdDevice it reports then.
    pub fn install(&mut self, payload: &[u8]) -> Result<u16, DfuError> {
        // Before the card is touched: the read-back needs the size the
        // header gives, and a block number is 16 bits.
        let image = container::image_size(payload).filter(|n| (1..=payload.len()).contains(n)).ok_or(DfuError::NoSize)?;
        if payload.len().div_ceil(BLOCK) >= usize::from(u16::MAX) {
            return Err(DfuError::NoSize);
        }
        let mut link = self.enter_dfu()?;
        let mut tries = 0;
        loop {
            match self.write(&mut link, payload) {
                // An error state: ABORT and start over once (protocol §14).
                Err(DfuError::Refused) if tries == 0 => {
                    tries += 1;
                    to_idle(&mut link)?;
                }
                r => break r?,
            }
        }
        self.verify(&mut link, &payload[..image])?;
        self.leave(link)
    }

    /// Delete the update image and restart on the factory one.
    pub fn revert(&mut self) -> Result<u16, DfuError> {
        let mut link = self.enter_dfu()?;
        (self.progress)(Stage::Reverting);
        link.send(Op::Revert)?;
        self.leave(link)
    }

    /// Restart a card left in DFU mode into its normal mode.
    pub fn restart(&mut self) -> Result<u16, DfuError> {
        let link = self.enter_dfu()?;
        self.leave(link)
    }

    fn wait_for(&mut self, dfu: bool) -> Result<CardInfo, DfuError> {
        let start = Instant::now();
        loop {
            if let Some(info) = self.port.find(self.vendor, self.product, &self.socket)
                && is_dfu_mode(&info) == dfu
            {
                return Ok(info);
            }
            if start.elapsed() > ENUMERATE {
                return Err(DfuError::Lost);
            }
            std::thread::sleep(self.poll);
        }
    }

    fn open(&mut self, info: &CardInfo) -> Result<DfuLink, DfuError> {
        let iface = info.dfu_interface().ok_or(DfuError::NoInterface)?;
        let raw = self.port.open(info, iface, TIMEOUT).map_err(|e| DfuError::Open(e.to_string()))?;
        Ok(DfuLink::new(raw, iface))
    }

    /// The card in DFU mode and idle; a card already there is taken as is.
    fn enter_dfu(&mut self) -> Result<DfuLink, DfuError> {
        let info = self.port.find(self.vendor, self.product, &self.socket).ok_or(DfuError::Lost)?;
        if !is_dfu_mode(&info) {
            (self.progress)(Stage::Entering);
            let mut link = self.open(&info)?;
            reset_request(&mut link, Op::Enter)?;
        }
        let info = self.wait_for(true)?;
        // udev grants access a moment after the node appears: an open that
        // is refused is tried again while the card may still enumerate.
        // Opening sends the card nothing.
        let start = Instant::now();
        let mut link = loop {
            match self.open(&info) {
                Ok(l) => break l,
                Err(DfuError::Open(_)) if start.elapsed() < ENUMERATE => std::thread::sleep(self.poll),
                Err(e) => return Err(e),
            }
        };
        to_idle(&mut link)?;
        Ok(link)
    }

    fn write(&mut self, link: &mut DfuLink, payload: &[u8]) -> Result<(), DfuError> {
        let total = payload.len();
        let mut blocks = 0u16;
        for (n, chunk) in payload.chunks(BLOCK).enumerate() {
            blocks = n as u16 + 1;
            link.send(Op::Download { block: n as u16, data: chunk })?;
            await_state(link, STATE_DNLOAD_IDLE)?;
            (self.progress)(Stage::Writing { done: (n * BLOCK + chunk.len()).min(total), total });
        }
        link.send(Op::Download { block: blocks, data: &[] })?;
        await_state(link, STATE_IDLE)
    }

    /// Read back `image`: what the header describes, not the padding sent
    /// after it. Asking past its end gets a short answer, and at the very
    /// end an empty one, which hangs the card (protocol §3).
    fn verify(&mut self, link: &mut DfuLink, image: &[u8]) -> Result<(), DfuError> {
        let total = image.len();
        for (n, chunk) in image.chunks(BLOCK).enumerate() {
            let got = link.send(Op::Upload { block: n as u16, len: chunk.len() as u16 })?;
            if let Some(i) = got.iter().zip(chunk).position(|(a, b)| a != b) {
                return Err(DfuError::Mismatch(n * BLOCK + i));
            }
            (self.progress)(Stage::Checking { done: n * BLOCK + chunk.len(), total });
        }
        // A finished upload leaves the automaton idle or upload-idle; ABORT
        // makes it idle either way before the reset.
        link.send(Op::Abort)?;
        Ok(())
    }

    fn leave(&mut self, mut link: DfuLink) -> Result<u16, DfuError> {
        (self.progress)(Stage::Restarting);
        reset_request(&mut link, Op::Leave)?;
        drop(link);
        Ok(self.wait_for(false)?.bcd)
    }
}

/// A request after which the chip resets: the status stage may be lost
/// with the device, as a disconnect or a protocol error, which is no
/// error. Whether the card restarted is then decided by looking for it on
/// the bus, which sends it nothing; a timeout still means it hung.
fn reset_request(link: &mut DfuLink, op: Op) -> Result<(), DfuError> {
    match link.send(op) {
        Ok(_) | Err(UsbError::Disconnected | UsbError::Fault) => Ok(()),
        Err(e) => Err(e.into()),
    }
}

/// GETSTATUS until the automaton reaches `want`. A status may report the
/// sync state it leaves (DNLOAD-SYNC, MANIFEST-SYNC) before the next one
/// shows where it went; the error state ends the wait.
fn await_state(link: &mut DfuLink, want: u8) -> Result<(), DfuError> {
    let mut last = 0;
    for _ in 0..8 {
        last = link.status()?;
        match last {
            s if s == want => return Ok(()),
            STATE_ERROR => return Err(DfuError::Refused),
            // dfuDNLOAD-SYNC, dfuDNBUSY, dfuMANIFEST-SYNC, dfuMANIFEST.
            3 | 4 | 6 | 7 => {}
            s => return Err(DfuError::State(s)),
        }
    }
    Err(DfuError::State(last))
}

/// GETSTATE; anything but idle gets one ABORT (protocol §14, step 4).
fn to_idle(link: &mut DfuLink) -> Result<(), DfuError> {
    if link.state()? == STATE_IDLE {
        return Ok(());
    }
    link.send(Op::Abort)?;
    match link.state()? {
        STATE_IDLE => Ok(()),
        s => Err(DfuError::State(s)),
    }
}

/// The real bus.
pub struct UsbPort;

impl Port for UsbPort {
    fn find(&mut self, vendor: u16, product: u16, socket: &str) -> Option<CardInfo> {
        crate::transport::usb::enumerate().ok()?.into_iter().find(|i| (i.vendor, i.product, i.port.as_str()) == (vendor, product, socket))
    }

    fn open(&mut self, info: &CardInfo, interface: u8, timeout: Duration) -> Result<Box<dyn RawTransport>, OpenError> {
        Ok(Box::new(crate::transport::usb::UsbRaw::open(info, interface)?.with_timeout(timeout)))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::sim::fixtures::{padded_payload, sample_payload};
    use crate::sim::{SimCard, SimPort};

    fn run<T>(card: &SimCard, f: impl FnOnce(&mut Updater) -> T) -> (T, Vec<Stage>) {
        let mut port = SimPort(Arc::new(Mutex::new(vec![card.clone()])));
        let mut stages = Vec::new();
        let mut progress = |s: Stage| stages.push(s);
        let mut u = Updater {
            port: &mut port,
            vendor: 0x2708,
            product: 0x0008,
            socket: card.info().port,
            progress: &mut progress,
            poll: Duration::from_millis(1),
        };
        let r = f(&mut u);
        (r, stages)
    }

    #[test]
    fn an_update_is_written_checked_and_running_after() {
        let card = SimCard::with_firmware(0x0110);
        let image = sample_payload((1, 1, 2), 5000);
        let (r, stages) = run(&card, |u| u.install(&image));
        assert_eq!(r, Ok(0x0112));
        assert_eq!(stages.first(), Some(&Stage::Entering));
        assert!(stages.contains(&Stage::Writing { done: 5000, total: 5000 }));
        assert!(stages.contains(&Stage::Checking { done: 5000, total: 5000 }));
        let s = card.state();
        assert_eq!(s.mode, crate::sim::dfu::Mode::Run);
        assert_eq!(s.dfu.update.as_ref().unwrap().data, image);
        assert!(s.hung.is_none());
        // Nothing but the DFU interface was addressed, and no bare reboot.
        assert!(s.received.iter().all(|r| r.index & 0xff00 == 0 && r.request != 0xf0 && r.request != 0));
    }

    /// The erase outlasts an ordinary control request's timeout, which the
    /// simulated card holds the updater to.
    #[test]
    fn the_first_block_waits_for_the_erase() {
        let card = SimCard::with_firmware(0x0110);
        card.state().dfu.erase = crate::transport::usb::TIMEOUT + Duration::from_millis(50);
        let image = sample_payload((1, 1, 2), 300);
        let (r, _) = run(&card, |u| u.install(&image));
        assert_eq!(r, Ok(0x0112));
    }

    /// The firmware reports no write error (protocol §14): only the
    /// read-back finds one.
    #[test]
    fn a_byte_the_flash_got_wrong_is_found_by_the_read_back() {
        let card = SimCard::with_firmware(0x0110);
        card.state().dfu.corrupt = Some(1234);
        let image = sample_payload((1, 1, 2), 5000);
        let (r, stages) = run(&card, |u| u.install(&image));
        assert_eq!(r, Err(DfuError::Mismatch(1234)));
        assert!(!stages.contains(&Stage::Restarting));
        // The card stays in DFU mode with the image it cannot be trusted with.
        assert_eq!(card.state().mode, crate::sim::dfu::Mode::Dfu);
    }

    #[test]
    fn a_whole_number_of_blocks_reads_back_without_a_hang() {
        let card = SimCard::with_firmware(0x0110);
        let image = sample_payload((1, 1, 2), 64 * 20);
        assert_eq!(run(&card, |u| u.install(&image)).0, Ok(0x0112));
    }

    /// The vendor pads the image with zeros (0x13ab8 of 0x13b00 in 1.1.2):
    /// the read-back ends where the header says, as on the card.
    #[test]
    fn a_padded_image_reads_back_up_to_its_own_size() {
        let card = SimCard::with_firmware(0x0105);
        let image = padded_payload((1, 1, 2), 64 * 20 + 56, 72);
        let (r, stages) = run(&card, |u| u.install(&image));
        assert_eq!(r, Ok(0x0112));
        assert!(stages.contains(&Stage::Checking { done: 64 * 20 + 56, total: 64 * 20 + 56 }));
        assert!(card.state().hung.is_none());
    }

    #[test]
    fn revert_leaves_the_factory_image() {
        let card = SimCard::with_firmware(0x0112);
        assert_eq!(run(&card, |u| u.revert()).0, Ok(0x0100));
        assert!(card.state().dfu.update.is_none());
    }

    #[test]
    fn an_image_without_a_size_is_refused_before_the_card_is_touched() {
        let card = SimCard::with_firmware(0x0110);
        let (r, stages) = run(&card, |u| u.install(&[0u8; 300]));
        assert_eq!(r, Err(DfuError::NoSize));
        assert!(stages.is_empty());
        assert!(card.state().received.is_empty());
    }

    /// The card is found by its socket: a second one of the model, plugged
    /// in while the first restarts, is not sent the image.
    #[test]
    fn a_second_card_of_the_model_is_never_taken() {
        let card = SimCard::with_firmware(0x0110).on_bus(3);
        let other = SimCard::with_firmware(0x0110).on_bus(5);
        let image = sample_payload((1, 1, 2), 500);
        // The other card is listed first.
        let mut port = SimPort(Arc::new(Mutex::new(vec![other.clone(), card.clone()])));
        let mut progress = |_| {};
        let mut u = Updater {
            port: &mut port,
            vendor: 0x2708,
            product: 0x0008,
            socket: card.info().port,
            progress: &mut progress,
            poll: Duration::from_millis(1),
        };
        assert_eq!(u.install(&image), Ok(0x0112));
        assert!(other.state().received.is_empty());
        assert_eq!(other.state().bcd, 0x0110);
    }

    #[test]
    fn a_card_left_in_dfu_mode_is_taken_from_there() {
        let card = SimCard::with_firmware(0x0112);
        DfuLink::new(Box::new(card.transport()), 4).send(Op::Enter).unwrap();
        assert_eq!(card.state().mode, crate::sim::dfu::Mode::Dfu);
        assert_eq!(run(&card, |u| u.restart()).0, Ok(0x0112));
        assert_eq!(card.state().mode, crate::sim::dfu::Mode::Run);
    }

    #[test]
    fn a_power_cut_while_writing_leaves_the_factory_image_running() {
        let card = SimCard::with_firmware(0x0112);
        let image = sample_payload((1, 1, 3), 4000);
        let cut = card.clone();
        let (r, _) = {
            let mut port = SimPort(Arc::new(Mutex::new(vec![card.clone()])));
            let mut progress = |s: Stage| {
                if matches!(s, Stage::Writing { done, .. } if done >= 1000) {
                    cut.power_cycle();
                }
            };
            let mut u = Updater {
                port: &mut port,
                vendor: 0x2708,
                product: 0x0008,
                socket: card.info().port,
                progress: &mut progress,
                poll: Duration::from_millis(1),
            };
            (u.install(&image), ())
        };
        assert!(r.is_err());
        assert_eq!(card.state().bcd, 0x0100, "the boot loader falls back to the factory image");
    }
}
