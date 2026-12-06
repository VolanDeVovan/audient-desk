//! The DFU automaton of the firmware (protocol §16) and the
//! flash with a factory image and an optional update image.

use crate::protocol::Setup;

pub const DETACH: u8 = 0;
pub const DNLOAD: u8 = 1;
pub const UPLOAD: u8 = 2;
pub const GETSTATUS: u8 = 3;
pub const CLRSTATUS: u8 = 4;
pub const GETSTATE: u8 = 5;
pub const ABORT: u8 = 6;
pub const REBOOT: u8 = 0xf0;
pub const REVERT: u8 = 0xf1;
pub const ENTER: u8 = 0xf2;
pub const LEAVE: u8 = 0xf3;

pub const APP_IDLE: u8 = 0;
pub const APP_DETACH: u8 = 1;
pub const IDLE: u8 = 2;
pub const DNLOAD_SYNC: u8 = 3;
pub const DNLOAD_IDLE: u8 = 5;
pub const MANIFEST_SYNC: u8 = 6;
pub const UPLOAD_IDLE: u8 = 9;
pub const ERROR: u8 = 10;

/// Largest update image the firmware writes.
pub const MAX_IMAGE: usize = 0x20000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Run,
    Dfu,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DfuError {
    Stall,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    None,
    /// The chip resets after the status stage.
    Reboot,
}

#[derive(Debug, Clone)]
pub struct Image {
    pub data: Vec<u8>,
    pub bcd: u16,
    /// Tag and checksum written: an interrupted write leaves it invalid.
    pub valid: bool,
}

#[derive(Debug, Clone)]
pub struct Dfu {
    pub state: u8,
    pub factory_bcd: u16,
    pub update: Option<Image>,
    writing: Option<Vec<u8>>,
    /// The boot flag: start in DFU mode.
    pub boot_flag: bool,
    /// Blocks written, for tests.
    pub blocks: u32,
    /// The image being read back, the read position and its size.
    upload: (Vec<u8>, usize, usize),
    /// How long the first DNLOAD holds its status stage: the erase of the
    /// whole update area runs inside it (protocol §16).
    pub erase: std::time::Duration,
}

pub use crate::firmware::container::image_tag_ok;

/// The simulator reads the version of an image from a marker `SIMVER` and
/// three bytes; images without it count as 1.1.2.
fn image_bcd(payload: &[u8]) -> u16 {
    payload
        .windows(9)
        .find(|w| &w[..6] == b"SIMVER")
        .map(|w| u16::from(w[6]) << 8 | u16::from(w[7] & 0xf) << 4 | u16::from(w[8] & 0xf))
        .unwrap_or(0x0112)
}

impl Dfu {
    /// A card running `bcd` as an update over an older factory image.
    pub fn new(bcd: u16) -> Self {
        Dfu {
            state: APP_IDLE,
            factory_bcd: 0x0100,
            update: Some(Image { data: Vec::new(), bcd, valid: true }),
            writing: None,
            boot_flag: false,
            blocks: 0,
            upload: (Vec::new(), 0, 0),
            erase: std::time::Duration::ZERO,
        }
    }

    pub fn running_bcd(&self) -> u16 {
        match &self.update {
            Some(i) if i.valid => i.bcd,
            _ => self.factory_bcd,
        }
    }

    pub fn boot_mode(&self) -> Mode {
        if self.boot_flag { Mode::Dfu } else { Mode::Run }
    }

    pub fn after_reboot(&self) -> Dfu {
        let mut d = self.clone();
        if d.writing.take().is_some() {
            // The update slot was being replaced: no valid checksum now.
            if let Some(i) = &mut d.update {
                i.valid = false;
            }
        }
        d.state = if d.boot_flag { IDLE } else { APP_IDLE };
        d
    }

    /// Power loss clears RAM, including the boot flag.
    pub fn after_power_cycle(&self) -> Dfu {
        let mut d = self.after_reboot();
        d.boot_flag = false;
        d.state = APP_IDLE;
        d
    }

    fn status(&mut self) -> Vec<u8> {
        // bStatus is always 0 and bwPollTimeout 0; the state tells errors.
        let s = self.state;
        let out = vec![0, 0, 0, 0, s, 0];
        self.state = match s {
            DNLOAD_SYNC => DNLOAD_IDLE,
            MANIFEST_SYNC => IDLE,
            7 | 8 => ERROR,
            other => other,
        };
        out
    }

    pub fn control_in(&mut self, setup: Setup) -> Result<Vec<u8>, DfuError> {
        match setup.request {
            GETSTATUS => Ok(self.status()),
            GETSTATE => Ok(vec![self.state]),
            UPLOAD => {
                // The first UPLOAD from idle opens the update
                // image with the size its header gives; each answer is the
                // next min(64, rest) bytes whatever wValue says, cut to
                // wLength by the transfer. At the end it answers nothing.
                if self.state == IDLE {
                    let image = self.update.as_ref().map(|i| i.data.clone()).unwrap_or_default();
                    let size = crate::firmware::container::image_size(&image).unwrap_or(0).min(image.len());
                    self.upload = (image, 0, size);
                } else if self.state != UPLOAD_IDLE {
                    // Error state and an empty answer: to an IN request
                    // with data expected, that is the hang of protocol §3.
                    self.state = ERROR;
                    return Ok(Vec::new());
                }
                // wLength is not read: a block longer than asked overflows
                // the host's buffer and is lost (protocol §16).
                let (image, pos, size) = &mut self.upload;
                let n = (*size - *pos).min(64);
                let out = image[*pos..*pos + n].to_vec();
                *pos += n;
                self.state = UPLOAD_IDLE;
                Ok(out)
            }
            _ => Err(DfuError::Stall),
        }
    }

    pub fn control_out(&mut self, setup: Setup, data: &[u8]) -> Result<Effect, DfuError> {
        match setup.request {
            DETACH => {
                if self.state == APP_IDLE {
                    self.state = APP_DETACH;
                }
                Ok(Effect::None)
            }
            DNLOAD => {
                match self.state {
                    IDLE if !data.is_empty() => {
                        std::thread::sleep(self.erase);
                        self.writing = Some(data.to_vec());
                        self.blocks = 1;
                        self.state = DNLOAD_SYNC;
                    }
                    DNLOAD_IDLE if !data.is_empty() => {
                        let w = self.writing.as_mut().expect("writing in DNLOAD-IDLE");
                        if w.len() + data.len() > MAX_IMAGE {
                            self.state = ERROR;
                        } else {
                            w.extend_from_slice(data);
                            self.blocks += 1;
                            self.state = DNLOAD_SYNC;
                        }
                    }
                    DNLOAD_IDLE => {
                        let w = self.writing.take().unwrap_or_default();
                        let valid = image_tag_ok(&w);
                        let bcd = image_bcd(&w);
                        self.update = Some(Image { data: w, bcd, valid });
                        self.state = MANIFEST_SYNC;
                    }
                    _ => self.state = ERROR,
                }
                Ok(Effect::None)
            }
            CLRSTATUS => {
                self.state = if self.state == ERROR { IDLE } else { ERROR };
                Ok(Effect::None)
            }
            ABORT => {
                self.writing = None;
                self.state = IDLE;
                Ok(Effect::None)
            }
            REBOOT => Ok(Effect::Reboot),
            REVERT => {
                self.update = None;
                Ok(Effect::None)
            }
            ENTER => {
                self.boot_flag = true;
                Ok(Effect::Reboot)
            }
            LEAVE => {
                self.boot_flag = false;
                Ok(Effect::Reboot)
            }
            0xf4..=0xf6 => Ok(Effect::None),
            _ => Err(DfuError::Stall),
        }
    }
}
