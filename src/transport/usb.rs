//! The real card over usbfs (nusb). Requests go to the card's free DFU
//! interface; the audio interfaces stay with snd-usb-audio (spec §6.1).

use std::path::{Path, PathBuf};
use std::time::Duration;

use nusb::MaybeFuture;
use nusb::transfer::{ControlIn, ControlOut, ControlType, Recipient, TransferError};

use super::{RawTransport, UsbError};
use crate::profile::AUDIENT_VENDOR;
use crate::protocol::Setup;

/// Requests from the safe list are answered at once (protocol §1).
pub const TIMEOUT: Duration = Duration::from_millis(250);

/// Interface class of the DFU interface; the only one we claim.
pub const DFU_CLASS: u8 = 0xfe;

/// A card as enumeration sees it, without opening it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CardInfo {
    pub vendor: u16,
    pub product: u16,
    /// bcdDevice: the firmware version.
    pub bcd: u16,
    pub serial: Option<String>,
    pub bus: u8,
    pub address: u8,
    pub sysfs: Option<PathBuf>,
    /// The physical USB port ("3-1.2"), which a replug into the same
    /// socket keeps; the address does not.
    pub port: String,
    /// Device and configuration descriptors as the kernel cached them.
    pub descriptors: Vec<u8>,
    pub interfaces: Vec<IfaceInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IfaceInfo {
    pub number: u8,
    pub class: u8,
    pub driver: Option<String>,
}

impl CardInfo {
    /// Stable within one plug-in of the card; a replug changes the address.
    pub fn instance(&self) -> String {
        format!("{:03}-{:03}", self.bus, self.address)
    }

    pub fn dfu_interface(&self) -> Option<u8> {
        self.interfaces.iter().find(|i| i.class == DFU_CLASS).map(|i| i.number)
    }

    pub fn audio_driver(&self) -> Option<&str> {
        self.interfaces.iter().find(|i| i.class == 1).and_then(|i| i.driver.as_deref())
    }
}

/// List Audient cards. Reads sysfs only: nothing is sent to the cards.
/// A failed listing is an error, not an empty bus: an empty bus drops the
/// sessions and the halt markers of hung cards.
pub fn enumerate() -> std::io::Result<Vec<CardInfo>> {
    let list = nusb::list_devices().wait().map_err(std::io::Error::other)?;
    Ok(list.filter(|d| d.vendor_id() == AUDIENT_VENDOR).map(|d| card_info(&d)).collect())
}

fn card_info(d: &nusb::DeviceInfo) -> CardInfo {
    let sysfs = d.sysfs_path().to_path_buf();
    let descriptors = std::fs::read(sysfs.join("descriptors")).unwrap_or_default();
    let interfaces = d
        .interfaces()
        .map(|i| IfaceInfo { number: i.interface_number(), class: i.class(), driver: iface_driver(&sysfs, i.interface_number()) })
        .collect();
    CardInfo {
        vendor: d.vendor_id(),
        product: d.product_id(),
        bcd: d.device_version(),
        serial: d.serial_number().map(str::to_string),
        bus: d.busnum(),
        address: d.device_address(),
        port: port_of(&sysfs).unwrap_or_else(|| format!("{}-{}", d.busnum(), d.device_address())),
        sysfs: Some(sysfs),
        descriptors,
        interfaces,
    }
}

/// The socket a device sits in: its controller's PCI address and the hub
/// port chain, "0000:0b:00.0-10" for `…/0000:0b:00.0/usb6/6-10`. The bus
/// number (the 6) is left out: the kernel numbers buses in probe order,
/// which a dock or another controller can change for the same socket.
fn port_of(sysfs: &Path) -> Option<String> {
    let real = std::fs::canonicalize(sysfs).ok()?;
    let parts: Vec<String> = real.iter().map(|c| c.to_string_lossy().into_owned()).collect();
    let root = parts.iter().position(|c| c.strip_prefix("usb").is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())))?;
    let controller = parts.get(root.checked_sub(1)?)?;
    let chain = parts.last()?.split_once('-')?.1;
    Some(format!("{controller}-{chain}"))
}

fn iface_driver(dev: &Path, number: u8) -> Option<String> {
    let name = dev.file_name()?.to_str()?;
    let link = dev.join(format!("{name}:1.{number}")).join("driver");
    let target = std::fs::read_link(link).ok()?;
    Some(target.file_name()?.to_string_lossy().into_owned())
}

/// The claimed DFU interface of a real card.
pub struct UsbRaw {
    iface: nusb::Interface,
    timeout: Duration,
}

#[derive(Debug, thiserror::Error)]
pub enum OpenError {
    #[error("the card is gone")]
    Gone,
    #[error("no access to the USB device")]
    Access,
    #[error("another program holds the interface")]
    Busy,
    #[error("interface {0} is not the DFU interface")]
    NotDfu(u8),
    #[error("{0}")]
    Other(String),
}

impl UsbRaw {
    pub fn open(info: &CardInfo, interface: u8) -> Result<Self, OpenError> {
        // Claiming an audio interface would take it from snd-usb-audio and
        // end the sound; only the driverless DFU interface is ours.
        if info.dfu_interface() != Some(interface) {
            return Err(OpenError::NotDfu(interface));
        }
        let dev = nusb::list_devices()
            .wait()
            .map_err(|e| OpenError::Other(e.to_string()))?
            .find(|d| {
                d.busnum() == info.bus
                    && d.device_address() == info.address
                    && d.vendor_id() == info.vendor
                    && d.product_id() == info.product
            })
            .ok_or(OpenError::Gone)?;
        let device = dev.open().wait().map_err(map_open)?;
        // Plain claim, never detach: a kernel driver on it means someone
        // else uses the card.
        let iface = device.claim_interface(interface).wait().map_err(map_open)?;
        Ok(Self { iface, timeout: TIMEOUT })
    }

    /// DFU requests write flash and take longer than [`TIMEOUT`].
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }
}

fn map_open(e: nusb::Error) -> OpenError {
    match e.kind() {
        nusb::ErrorKind::PermissionDenied => OpenError::Access,
        nusb::ErrorKind::Busy => OpenError::Busy,
        nusb::ErrorKind::Disconnected | nusb::ErrorKind::NotFound => OpenError::Gone,
        _ => OpenError::Other(e.to_string()),
    }
}

fn map_err(e: TransferError) -> UsbError {
    match e {
        TransferError::Cancelled => UsbError::Timeout,
        TransferError::Stall => UsbError::Stall,
        TransferError::Disconnected => UsbError::Disconnected,
        TransferError::Fault => UsbError::Fault,
        other => UsbError::Other(other.to_string()),
    }
}

fn parts(setup: &Setup) -> (ControlType, Recipient) {
    let ty = match (setup.request_type >> 5) & 3 {
        0 => ControlType::Standard,
        1 => ControlType::Class,
        _ => ControlType::Vendor,
    };
    let rcpt = match setup.request_type & 0x1f {
        0 => Recipient::Device,
        1 => Recipient::Interface,
        2 => Recipient::Endpoint,
        _ => Recipient::Other,
    };
    (ty, rcpt)
}

impl RawTransport for UsbRaw {
    fn control_in(&mut self, setup: Setup) -> Result<Vec<u8>, UsbError> {
        let (control_type, recipient) = parts(&setup);
        self.iface
            .control_in(
                ControlIn { control_type, recipient, request: setup.request, value: setup.value, index: setup.index, length: setup.length },
                self.timeout,
            )
            .wait()
            .map_err(map_err)
    }

    fn control_out(&mut self, setup: Setup, data: &[u8]) -> Result<(), UsbError> {
        let (control_type, recipient) = parts(&setup);
        self.iface
            .control_out(
                ControlOut { control_type, recipient, request: setup.request, value: setup.value, index: setup.index, data },
                self.timeout,
            )
            .wait()
            .map_err(map_err)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_port_leaves_out_the_bus_number() {
        let dir = std::env::temp_dir().join(format!("audient-desk-port-{}", std::process::id()));
        let dev = dir.join("devices/pci0000:00/0000:0b:00.0/usb6/6-10.2");
        std::fs::create_dir_all(&dev).unwrap();
        let link = dir.join("6-10.2");
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(&dev, &link).unwrap();
        assert_eq!(super::port_of(&link).as_deref(), Some("0000:0b:00.0-10.2"));
        let _ = std::fs::remove_dir_all(dir);
    }
}
